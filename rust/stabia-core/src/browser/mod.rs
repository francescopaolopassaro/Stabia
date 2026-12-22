//! The `browser` tool: a real browser to test and debug web pages, after Kodinn CLI's.

pub mod bidi;
pub mod cdp;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use bidi::Firefox;
use cdp::{Browser, Driver};

/// The longest page text handed to the model.
const PAGE_CHARS: usize = 40_000;

pub const DESCRIPTION: &str = "A real browser (Chrome/Edge or Firefox, headless) to test and debug a web site or app. actions: \
open URL (console and network are recorded from here) · read [all] (visible controls, numbered ref_1, ref_2…) · find TEXT · \
click|dblclick|rightclick|hover ref_N (or X Y) · fill ref_N VALUE · type SELECTOR TEXT · press KEY · scroll up|down|top|bottom \
[PAGES] (or ref_N) · upload ref_N PATH · resize W H|reset · wait SELECTOR|MS · text · html [SELECTOR] · eval JS · console \
[clear] · network [failed] · screenshot [full] · url · tabs · tab N · newtab URL · closetab [N] · browsers · discover · \
launch [NAME] (the user's browser, visible, its own lasting profile) · attach http://127.0.0.1:PORT or ws://127.0.0.1:PORT · firefox|chrome (which to drive) · headed · close. \
Typical: open http://localhost:3000, read, fill ref_2 Ada, click ref_5, read.";

/// What the tool may do only after asking.
#[async_trait]
pub trait Guardrail: Send + Sync {
    async fn url(&self, url: &str) -> bool;
    /// Something that acts outside the page: starting a program, sending a file.
    async fn act(&self, what: &str) -> bool;
}

#[derive(Default)]
struct State {
    browser: Option<Driver>,
    /// Drive Firefox rather than a Chrome-family browser.
    firefox: bool,
    attach: Option<String>,
    headed: bool,
}

/// One browser, shared by a conversation and its sub-agents.
#[derive(Clone, Default)]
pub struct BrowserTool(Arc<tokio::sync::Mutex<State>>);

/// The JavaScript that numbers elements, shared by the page actions.
const REFS: &str = r#"const K=(window.__kref=window.__kref||{n:0,m:new Map()});
const refOf=e=>{if(!e.__kref){e.__kref='ref_'+(++K.n);K.m.set(e.__kref,new WeakRef(e));}return e.__kref;};
const byRef=r=>{const w=K.m.get(r);const e=w&&w.deref();return e&&e.isConnected?e:null;};
const shown=e=>{const r=e.getBoundingClientRect();if(r.width<=0||r.height<=0)return false;const s=getComputedStyle(e);return s.visibility!=='hidden'&&s.display!=='none';};
const inView=e=>{const r=e.getBoundingClientRect();return r.bottom>0&&r.right>0&&r.top<innerHeight&&r.left<innerWidth;};
const nameOf=e=>(e.getAttribute('aria-label')||e.innerText||e.placeholder||e.title||e.alt||e.value||'').replace(/\s+/g,' ').trim().slice(0,90);
const roleOf=e=>e.getAttribute('role')||({A:'link',BUTTON:'button',INPUT:(e.type==='checkbox'?'checkbox':e.type==='radio'?'radio':e.type==='submit'||e.type==='button'?'button':'textbox'),SELECT:'combobox',TEXTAREA:'textbox',H1:'heading',H2:'heading',H3:'heading',H4:'heading',H5:'heading',H6:'heading',LABEL:'label',SUMMARY:'button',IMG:'img'})[e.tagName]||e.tagName.toLowerCase();
"#;

fn quote(text: &str) -> String {
    Value::String(text.into()).to_string()
}

fn in_page(body: String) -> String {
    format!("(()=>{{{REFS}{body}}})()")
}

fn is_ref(text: &str) -> bool {
    text.strip_prefix("ref_").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn clip(text: String) -> String {
    match text.char_indices().nth(PAGE_CHARS) {
        Some((end, _)) => format!("{}\n[cut at {PAGE_CHARS} characters]", &text[..end]),
        None => text,
    }
}

/// The action and its argument, whichever of the usual names a model used.
fn request(args: &Value) -> (String, String) {
    let get = |keys: &[&str]| {
        keys.iter().find_map(|k| args[*k].as_str()).map(str::trim).unwrap_or_default().to_string()
    };
    let action = get(&["action"]).to_lowercase();
    let action = match action.as_str() {
        "navigate" | "goto" | "visit" | "go" | "load" => "open",
        "javascript" | "js" | "evaluate" | "execute" => "eval",
        "snapshot" => "screenshot",
        "get_text" | "content" => "text",
        other => other,
    }
    .to_string();
    let mut rest = get(&["args", "url", "script", "query", "key"]);
    if rest.is_empty() {
        let (selector, text) = (get(&["selector", "ref"]), get(&["text", "value"]));
        rest = [selector, text].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    }
    (action, rest)
}

fn address(text: &str) -> String {
    if text.contains("://") || text.starts_with("about:") || text.starts_with("data:") {
        text.into()
    } else {
        format!("https://{text}")
    }
}

async fn start(firefox: bool, attach: Option<&str>, headed: bool) -> Result<Driver, String> {
    Ok(if firefox {
        Driver::Firefox(Firefox::open(attach, headed).await?)
    } else {
        Driver::Chrome(Browser::open(attach, headed).await?)
    })
}

impl BrowserTool {
    pub async fn close(&self) {
        let mut state = self.0.lock().await;
        state.attach = None;
        if let Some(browser) = state.browser.take() {
            browser.close().await;
        }
    }

    /// Runs one call. `root` is the project, `home` Stabia's own folder.
    pub async fn call(&self, args: &Value, root: &Path, home: &Path, guard: &dyn Guardrail) -> (bool, String) {
        match self.run(args, root, home, guard).await {
            Ok(said) => (true, said),
            Err(why) => (false, format!("browser error: {why}")),
        }
    }

    async fn run(&self, args: &Value, root: &Path, home: &Path, guard: &dyn Guardrail) -> Result<String, String> {
        let (action, rest) = request(args);
        let words: Vec<&str> = rest.split_whitespace().collect();
        let refused = |what: &str| Err(format!("{what} was refused: do not retry it, ask the user"));
        let mut state = self.0.lock().await;
        match action.as_str() {
            "close" => {
                drop(state);
                self.close().await;
                return Ok("Browser closed.".into());
            }
            "firefox" | "chrome" => {
                state.firefox = action == "firefox";
                state.attach = None;
                if let Some(browser) = state.browser.take() {
                    browser.close().await;
                }
                return Ok(format!("The next open uses {action}."));
            }
            "headed" => {
                state.headed = true;
                if let Some(browser) = state.browser.take() {
                    browser.close().await;
                }
                return Ok("The next open uses a visible window.".into());
            }
            "browsers" => {
                let mut found: Vec<String> = cdp::installed().iter().map(|b| format!("{} ({})", b.0, b.1.display())).collect();
                found.extend(bidi::firefox().map(|p| format!("firefox ({})", p.display())));
                return Ok(if found.is_empty() { "No browser found.".into() } else { found.join("\n") });
            }
            "discover" => {
                let live = cdp::discover().await;
                return Ok(if live.is_empty() { "Nothing is listening for DevTools.".into() } else { live.join("\n") });
            }
            "attach" => {
                let firefox = rest.starts_with("ws://");
                if !firefox && !rest.starts_with("http://") {
                    return Err("usage: attach http://127.0.0.1:PORT (Chrome, Edge) or ws://127.0.0.1:PORT (Firefox)".into());
                }
                if !guard.url(&rest).await {
                    return refused(&rest);
                }
                state.browser = Some(start(firefox, Some(&rest), false).await?);
                state.firefox = firefox;
                state.attach = Some(rest.clone());
                return Ok(format!("Attached to {rest}."));
            }
            "launch" => {
                let name = words.first().copied();
                let what = format!("start the browser {} with a debug port", name.unwrap_or("(default)"));
                if !guard.act(&what).await {
                    return refused("starting the browser");
                }
                let firefox = name.is_some_and(|n| n.eq_ignore_ascii_case("firefox"));
                let profiles = home.join("browser-profiles");
                let endpoint = if firefox { bidi::launch_real(&profiles).await? } else { cdp::launch_real(name, &profiles).await? };
                state.browser = Some(start(firefox, Some(&endpoint), false).await?);
                state.firefox = firefox;
                state.attach = Some(endpoint.clone());
                return Ok(format!("Browser started and attached at {endpoint}. A sign-in made in it stays in its profile."));
            }
            "open" | "newtab" if !rest.is_empty() || action == "newtab" => {
                let url = if rest.is_empty() { "about:blank".into() } else { address(&rest) };
                // A local file is a file read, not a page to fetch.
                if url.starts_with("file:") {
                    return Err("file:// pages are not opened: serve the folder, or read the file".into());
                }
                if !url.starts_with("about:") && !url.starts_with("data:") && !guard.url(&url).await {
                    return refused(&url);
                }
            }
            "open" => return Err("usage: open URL".into()),
            _ => {}
        }
        if state.browser.is_none() {
            // With no Chrome-family browser here, Firefox is the one.
            let chosen = std::env::var_os("STABIA_BROWSER").is_some() || !cdp::installed().is_empty();
            let firefox = state.firefox || (state.attach.is_none() && !chosen && bidi::firefox().is_some());
            state.browser = Some(start(firefox, state.attach.as_deref(), state.headed).await?);
        }
        let browser = state.browser.as_mut().ok_or("no browser")?;
        match action.as_str() {
            "open" => browser.navigate(&address(&rest)).await,
            "newtab" => {
                let url = if rest.is_empty() { "about:blank".into() } else { address(&rest) };
                browser.new_tab(&url).await?;
                Ok(format!("opened a new tab: {url}"))
            }
            "tabs" => {
                let lines: Vec<String> = browser
                    .tabs()
                    .await?
                    .iter()
                    .enumerate()
                    .map(|(i, t)| format!("{} {}. {} - {}", if t.3 { "*" } else { " " }, i + 1, t.1, t.2))
                    .collect();
                Ok(lines.join("\n"))
            }
            "tab" | "closetab" => {
                let tabs = browser.tabs().await?;
                let chosen = match words.first() {
                    Some(n) => n.parse::<usize>().ok().and_then(|n| tabs.get(n.checked_sub(1)?)),
                    None => tabs.iter().find(|t| t.3),
                };
                let tab = chosen.ok_or("no such tab: tabs lists them")?.clone();
                if action == "tab" {
                    browser.switch(&tab.0).await?;
                    Ok(format!("driving {} - {}", tab.1, tab.2))
                } else {
                    browser.close_tab(&tab.0).await?;
                    Ok(format!("closed {}", tab.1))
                }
            }
            "url" => browser.eval("location.href").await,
            "text" => browser.eval("document.body ? document.body.innerText : ''").await.map(clip),
            "html" => {
                let script = if rest.is_empty() {
                    "document.documentElement.outerHTML".to_string()
                } else {
                    format!("(document.querySelector({})||{{outerHTML:'no element matches'}}).outerHTML", quote(&rest))
                };
                browser.eval(&script).await.map(clip)
            }
            "eval" if rest.is_empty() => Err("usage: eval JAVASCRIPT".into()),
            "eval" => browser.eval(&rest).await.map(clip),
            "console" => Ok(browser.console(rest == "clear")),
            "network" => Ok(browser.network(rest.contains("fail"))),
            "screenshot" => {
                let folder = root.join(".stabia").join("screenshots");
                let file = browser.screenshot(&folder, rest.contains("full")).await?;
                Ok(format!("saved {}", file.display()))
            }
            "press" => {
                browser.press(&rest).await?;
                Ok(format!("pressed {rest}"))
            }
            "wait" => {
                if let Ok(ms) = rest.parse::<u64>() {
                    tokio::time::sleep(Duration::from_millis(ms.min(30_000))).await;
                    return Ok(format!("waited {ms} ms"));
                }
                let script = format!("!!document.querySelector({})", quote(&rest));
                for _ in 0..100 {
                    if browser.eval(&script).await? == "true" {
                        return Ok(format!("found {rest}"));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Ok(format!("{rest} did not appear in 10 s."))
            }
            _ => page_action(browser, &action, &rest, &words, root, guard).await,
        }
    }
}

/// The actions on elements by number, after `CdpPageActions`.
async fn page_action(
    browser: &mut Driver,
    action: &str,
    rest: &str,
    words: &[&str],
    root: &Path,
    guard: &dyn Guardrail,
) -> Result<String, String> {
    let gone = |r: &str| format!("{r} is not on the page any more: read or find again.");
    match action {
        "read" => {
            let all = words.contains(&"all");
            let scope = words.iter().find(|w| is_ref(w));
            let from = scope.map_or("document".to_string(), |r| format!("byRef({})", quote(r)));
            let filter = if all { "" } else { "if(!inView(e))continue;" };
            let tree = browser
                .eval(&in_page(format!(
                    "const root={from};if(!root)return 'stale';\
                     const sel='a,button,input,select,textarea,summary,label,img,h1,h2,h3,h4,h5,h6,[role],[tabindex],[onclick],[contenteditable=true]';\
                     const out=[];for(const e of root.querySelectorAll(sel)){{if(!shown(e))continue;{filter}\
                     const x=[];if(e.href)x.push('href='+e.href.slice(0,120));if(e.type&&e.tagName==='INPUT')x.push('type='+e.type);\
                     if(['INPUT','TEXTAREA','SELECT'].includes(e.tagName)){{if(e.type==='checkbox'||e.type==='radio')x.push(e.checked?'checked':'unchecked');else if(e.value&&e.type!=='password')x.push('value='+JSON.stringify(e.value.slice(0,60)));}}\
                     if(e.disabled)x.push('disabled');\
                     out.push(refOf(e)+' '+roleOf(e)+' '+JSON.stringify(e.type==='password'?(e.getAttribute('aria-label')||e.placeholder||'password'):nameOf(e))+(x.length?' ['+x.join(', ')+']':''));\
                     if(out.length>=400){{out.push('[cut at 400 elements: read a ref, or find]');break;}}}}\
                     return out.join('\\n')||'nothing in view; try: read all';"
                )))
                .await?;
            Ok(if tree == "stale" { gone(scope.copied().unwrap_or_default()) } else { tree })
        }
        "find" if rest.is_empty() => Err("usage: find TEXT".into()),
        "find" => {
            let wanted = quote(&rest.to_lowercase());
            browser
                .eval(&in_page(format!(
                    "const q={wanted};const out=[];\
                     for(const e of document.querySelectorAll('a,button,input,select,textarea,summary,label,img,h1,h2,h3,h4,h5,h6,[role],[tabindex],[onclick],p,li,td,th,span,div')){{\
                     if(!shown(e))continue;if(e.children.length>3&&!['A','BUTTON','LABEL','SUMMARY'].includes(e.tagName))continue;\
                     if(!nameOf(e).toLowerCase().includes(q))continue;out.push(refOf(e)+' '+roleOf(e)+' '+JSON.stringify(nameOf(e)));if(out.length>=40)break;}}\
                     return out.join('\\n')||'no visible element matches';"
                )))
                .await
        }
        "click" | "dblclick" | "rightclick" | "hover" => {
            let (x, y) = match words {
                [x, y] if x.parse::<i64>().is_ok() && y.parse::<i64>().is_ok() => {
                    (x.parse().unwrap_or(0), y.parse().unwrap_or(0))
                }
                [r] if is_ref(r) => {
                    let centre = browser
                        .eval(&in_page(format!(
                            "const e=byRef({});if(!e)return 'stale';e.scrollIntoView({{block:'center',inline:'center'}});\
                             const r=e.getBoundingClientRect();return Math.round(r.left+r.width/2)+','+Math.round(r.top+r.height/2);",
                            quote(r)
                        )))
                        .await?;
                    let Some((x, y)) = centre.split_once(',').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))) else {
                        return Ok(gone(r));
                    };
                    (x, y)
                }
                // Anything else is a CSS selector.
                _ if action == "click" => {
                    return browser
                        .eval(&format!(
                            "(()=>{{const e=document.querySelector({});if(!e)return 'no element matches';e.scrollIntoView({{block:'center'}});e.click();return 'clicked '+e.tagName.toLowerCase();}})()",
                            quote(rest)
                        ))
                        .await
                }
                _ => return Err(format!("usage: {action} ref_N | X Y")),
            };
            let button = if action == "rightclick" { "right" } else { "left" };
            let clicks = if action == "dblclick" { 2 } else { 1 };
            browser.mouse(x, y, button, clicks, action == "hover").await?;
            // What the page does with it (console, requests) is reported a moment later.
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(format!("{action} at {x},{y}"))
        }
        "fill" | "type" => {
            let Some((target, value)) = rest.split_once(char::is_whitespace) else {
                return Err("usage: fill ref_N VALUE (or a CSS selector)".into());
            };
            let element = if is_ref(target) { format!("byRef({})", quote(target)) } else { format!("document.querySelector({})", quote(target)) };
            let value = quote(value.trim());
            browser
                .eval(&in_page(format!(
                    "const e={element};if(!e)return 'no element matches {}: read or find to get a ref_N';const v={value};e.scrollIntoView({{block:'center'}});e.focus();\
                     if(e.tagName==='SELECT'){{const o=[...e.options].find(o=>o.value===v||o.text.trim().toLowerCase()===v.toLowerCase());if(!o)return 'no such option; options: '+[...e.options].map(o=>o.text.trim()).join(' | ');e.value=o.value;}}\
                     else if(e.type==='checkbox'||e.type==='radio'){{e.checked=/^(true|1|yes|on|checked)$/i.test(v);}}\
                     else{{const p=Object.getOwnPropertyDescriptor(Object.getPrototypeOf(e),'value');if(p&&p.set)p.set.call(e,v);else if(e.isContentEditable)e.textContent=v;else e.value=v;}}\
                     e.dispatchEvent(new Event('input',{{bubbles:true}}));e.dispatchEvent(new Event('change',{{bubbles:true}}));return 'filled '+roleOf(e);",
                    target.replace(['\'', '\\'], "")
                )))
                .await
        }
        "scroll" => {
            if let [r] = words {
                if is_ref(r) {
                    return browser
                        .eval(&in_page(format!(
                            "const e=byRef({});if(!e)return 'stale: read again';e.scrollIntoView({{block:'center'}});return 'scrolled';",
                            quote(r)
                        )))
                        .await;
                }
            }
            let pages: f64 = words.get(1).and_then(|p| p.parse().ok()).unwrap_or(1.0_f64).clamp(0.1, 20.0);
            let (dx, dy) = match words.first().copied().unwrap_or("down") {
                "up" => (0.0, -1.0),
                "down" => (0.0, 1.0),
                "left" => (-1.0, 0.0),
                "right" => (1.0, 0.0),
                "top" => (0.0, -1e6),
                "bottom" => (0.0, 1e6),
                _ => return Err("usage: scroll up|down|left|right|top|bottom [PAGES] | scroll ref_N".into()),
            };
            browser
                .eval(&format!(
                    "(()=>{{window.scrollBy({{left:{dx}*innerWidth*{pages}*0.9,top:{dy}*innerHeight*{pages}*0.9,behavior:'instant'}});return 'scrolled to y='+Math.round(scrollY)+' of '+document.documentElement.scrollHeight;}})()"
                ))
                .await
        }
        "upload" => {
            let [target, files @ ..] = words else {
                return Err("usage: upload ref_N PATH".into());
            };
            if files.is_empty() || !is_ref(target) {
                return Err("usage: upload ref_N PATH".into());
            }
            let mut paths: Vec<PathBuf> = Vec::new();
            for file in files {
                let path = root.join(file.trim_matches('"'));
                if !path.is_file() {
                    return Err(format!("no such file: {}", path.display()));
                }
                paths.push(path);
            }
            let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            if !guard.act(&format!("UPLOAD to the open web page: {}", paths.join(", "))).await {
                return Err("the upload was refused: do not retry it, ask the user".into());
            }
            let element = in_page(format!("const e=byRef({});return e&&e.tagName==='INPUT'&&e.type==='file'?e:null;", quote(target)));
            if browser.set_files(&element, &paths).await? {
                Ok(format!("attached {} file(s)", paths.len()))
            } else {
                Ok(format!("{target} is not a file input on the page"))
            }
        }
        "resize" => {
            if rest == "reset" {
                browser.resize(None).await?;
                return Ok("window size restored".into());
            }
            let size: Vec<u32> = rest.split([' ', 'x', ',']).filter_map(|p| p.parse().ok()).collect();
            let [width, height] = size.as_slice() else {
                return Err("usage: resize WIDTH HEIGHT | reset".into());
            };
            if !(200..=4000).contains(width) || !(200..=4000).contains(height) {
                return Err("sizes go from 200 to 4000".into());
            }
            browser.resize(Some((*width, *height))).await?;
            Ok(format!("viewport {width}x{height}"))
        }
        _ => Err(format!("unknown action '{action}'")),
    }
}
