//! A Chrome-family browser driven over the DevTools protocol, after Kodinn's `CdpAppDebugger`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

const CONSOLE_KEPT: usize = 300;
const REQUESTS_KEPT: usize = 500;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The Chrome-family browsers installed here: name and program.
pub fn installed() -> Vec<(&'static str, PathBuf)> {
    let mut wanted: Vec<(&'static str, PathBuf)> = Vec::new();
    if cfg!(windows) {
        for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(std::env::var_os) {
            let root = PathBuf::from(root);
            for (name, path) in [
                ("chrome", "Google/Chrome/Application/chrome.exe"),
                ("edge", "Microsoft/Edge/Application/msedge.exe"),
                ("brave", "BraveSoftware/Brave-Browser/Application/brave.exe"),
                ("vivaldi", "Vivaldi/Application/vivaldi.exe"),
                ("opera", "Programs/Opera/opera.exe"),
                ("chromium", "Chromium/Application/chrome.exe"),
            ] {
                wanted.push((name, root.join(path)));
            }
        }
    } else if cfg!(target_os = "macos") {
        for (name, app) in [("chrome", "Google Chrome"), ("edge", "Microsoft Edge"), ("brave", "Brave Browser"), ("chromium", "Chromium")] {
            wanted.push((name, PathBuf::from(format!("/Applications/{app}.app/Contents/MacOS/{app}"))));
        }
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for folder in std::env::split_paths(&path) {
            for (name, program) in [
                ("chrome", "google-chrome"),
                ("chromium", "chromium"),
                ("chromium", "chromium-browser"),
                ("edge", "microsoft-edge"),
                ("brave", "brave-browser"),
            ] {
                wanted.push((name, folder.join(program)));
            }
        }
    }
    wanted.retain(|(_, path)| path.is_file());
    wanted
}

/// What this machine needs besides: Chrome will not start as root with its sandbox (containers,
/// CI), and `STABIA_BROWSER_ARGS` adds anything else.
fn extra_arguments() -> Vec<String> {
    let mut extra: Vec<String> = std::env::var("STABIA_BROWSER_ARGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let root = cfg!(target_os = "linux")
        && std::fs::read_to_string("/proc/self/status")
            .is_ok_and(|s| s.lines().any(|l| l.strip_prefix("Uid:").is_some_and(|u| u.split_whitespace().nth(1) == Some("0"))));
    if root {
        extra.extend(["--no-sandbox".to_string(), "--disable-dev-shm-usage".to_string()]);
    }
    extra
}

/// The endpoints already listening for DevTools on the usual ports.
pub async fn discover() -> Vec<String> {
    let mut live = Vec::new();
    for port in [9222, 9223, 9224] {
        let endpoint = format!("http://127.0.0.1:{port}");
        if let Ok(version) = get(&format!("{endpoint}/json/version")).await {
            live.push(format!("{} at {endpoint}", version["Browser"].as_str().unwrap_or("?")));
        }
    }
    live
}

async fn get(url: &str) -> Result<Value, String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(3)).no_proxy().build().map_err(|e| e.to_string())?;
    let response = client.get(url).send().await.map_err(|e| e.to_string())?;
    response.json().await.map_err(|e| e.to_string())
}

async fn put(url: &str) -> Result<Value, String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(10)).no_proxy().build().map_err(|e| e.to_string())?;
    let response = client.put(url).send().await.map_err(|e| e.to_string())?;
    response.json().await.map_err(|e| e.to_string())
}

#[derive(Default)]
struct Seen {
    console: VecDeque<String>,
    /// By request id: order, method, type, address, outcome.
    requests: HashMap<String, (u64, String, String)>,
    outcomes: HashMap<String, Result<u64, String>>,
    order: u64,
    loads: u64,
}

impl Seen {
    fn keep(&mut self, line: String) {
        self.console.push_back(line.chars().take(600).collect());
        while self.console.len() > CONSOLE_KEPT {
            self.console.pop_front();
        }
    }

    fn event(&mut self, method: &str, p: &Value) {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        match method {
            "Runtime.consoleAPICalled" => {
                let words: Vec<String> = p["args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| match (&a["value"], &a["description"]) {
                        (Value::String(s), _) => s.clone(),
                        (Value::Null, d) => text(d),
                        (v, _) => v.to_string(),
                    })
                    .collect();
                self.keep(format!("[{}] {}", text(&p["type"]), words.join(" ")));
            }
            "Runtime.exceptionThrown" => {
                let d = &p["exceptionDetails"];
                let what = d["exception"]["description"].as_str().or(d["text"].as_str()).unwrap_or_default();
                self.keep(format!("[exception] {what} at {}:{}", text(&d["url"]), d["lineNumber"]));
            }
            "Log.entryAdded" => {
                let e = &p["entry"];
                self.keep(format!("[{}] {} {}", text(&e["level"]), text(&e["text"]), text(&e["url"])));
            }
            "Network.requestWillBeSent" => {
                self.order += 1;
                let line = format!("{} {}  {}", text(&p["request"]["method"]), text(&p["type"]), text(&p["request"]["url"]));
                self.requests.insert(text(&p["requestId"]), (self.order, line, String::new()));
                if self.requests.len() > REQUESTS_KEPT {
                    let cut = self.order.saturating_sub(REQUESTS_KEPT as u64 / 2);
                    self.requests.retain(|_, r| r.0 > cut);
                    let kept = &self.requests;
                    self.outcomes.retain(|id, _| kept.contains_key(id));
                }
            }
            "Network.responseReceived" => {
                self.outcomes.insert(text(&p["requestId"]), Ok(p["response"]["status"].as_u64().unwrap_or(0)));
            }
            "Network.loadingFailed" => {
                self.outcomes.insert(text(&p["requestId"]), Err(text(&p["errorText"])));
            }
            "Page.loadEventFired" => self.loads += 1,
            _ => {}
        }
    }
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

struct Link {
    out: mpsc::UnboundedSender<Message>,
    pending: Pending,
    seen: Arc<Mutex<Seen>>,
    target: String,
}

pub struct Browser {
    pub endpoint: String,
    link: Link,
    next: u64,
    /// The browser Stabia started for itself, and its throwaway profile.
    owned: Option<(tokio::process::Child, PathBuf)>,
}

async fn connect(endpoint: &str, wanted: Option<&str>) -> Result<Link, String> {
    let list = get(&format!("{endpoint}/json/list")).await.map_err(|e| format!("{endpoint} does not answer: {e}"))?;
    let page = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["type"] == "page")
        .find(|p| wanted.is_none_or(|id| p["id"] == id))
        .cloned();
    let page = match page {
        Some(page) => page,
        None if wanted.is_some() => return Err("that tab is gone: list the tabs again".into()),
        None => put(&format!("{endpoint}/json/new?about:blank")).await?,
    };
    let address = page["webSocketDebuggerUrl"].as_str().ok_or("the browser offers no page to drive")?;
    let (socket, _) = tokio_tungstenite::connect_async(address).await.map_err(|e| e.to_string())?;
    let (mut write, mut read) = socket.split();
    let (out, mut outgoing) = mpsc::unbounded_channel::<Message>();
    let pending: Pending = Arc::default();
    let seen: Arc<Mutex<Seen>> = Arc::default();
    tokio::spawn(async move {
        while let Some(message) = outgoing.recv().await {
            if write.send(message).await.is_err() {
                break;
            }
        }
        let _ = write.close().await;
    });
    let (waiting, events) = (Arc::clone(&pending), Arc::clone(&seen));
    tokio::spawn(async move {
        while let Some(Ok(message)) = read.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            let Ok(message) = serde_json::from_str::<Value>(text.as_str()) else {
                continue;
            };
            match message["id"].as_u64() {
                Some(id) => {
                    if let Some(reply) = lock(&waiting).remove(&id) {
                        let _ = reply.send(message);
                    }
                }
                None => lock(&events).event(message["method"].as_str().unwrap_or_default(), &message["params"]),
            }
        }
        // Whoever still waits learns the connection is gone.
        lock(&waiting).clear();
    });
    Ok(Link { out, pending, seen, target: page["id"].as_str().unwrap_or_default().to_string() })
}

/// Starts the user's own browser with a debug port and its own lasting profile.
pub async fn launch_real(name: Option<&str>, profiles: &Path) -> Result<String, String> {
    let all = installed();
    let (found, program) = all
        .iter()
        .find(|b| name.is_none_or(|n| b.0.eq_ignore_ascii_case(n)))
        .ok_or("that browser is not installed here (Chrome, Edge, Brave, Vivaldi, Opera, Chromium)")?;
    let profile = profiles.join(found);
    std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    std::process::Command::new(program)
        .arg("--remote-debugging-port=9222")
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(["--no-first-run", "--no-default-browser-check", "about:blank"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{found}: {e}"))?;
    let endpoint = "http://127.0.0.1:9222".to_string();
    for _ in 0..80 {
        if get(&format!("{endpoint}/json/version")).await.is_ok() {
            return Ok(endpoint);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Err(format!("{found} did not open DevTools: is another instance using that profile?"))
}

impl Browser {
    /// A browser of Stabia's own, or the one listening at `attach`.
    pub async fn open(attach: Option<&str>, headed: bool) -> Result<Self, String> {
        let (endpoint, owned) = match attach {
            Some(endpoint) => (endpoint.trim_end_matches('/').to_string(), None),
            None => {
                let program = std::env::var_os("STABIA_BROWSER")
                    .map(PathBuf::from)
                    .filter(|p| p.is_file())
                    .or_else(|| installed().into_iter().next().map(|b| b.1))
                    .ok_or("no Chrome, Edge or Chromium found: set STABIA_BROWSER, or attach to a running one")?;
                let profile = std::env::temp_dir().join(format!("stabia-browser-{}", uuid::Uuid::new_v4().simple()));
                std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
                let child = tokio::process::Command::new(program)
                    .args(["--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--window-size=1280,900"])
                    .arg(format!("--user-data-dir={}", profile.display()))
                    .arg(if headed { "--new-window" } else { "--headless=new" })
                    .args(extra_arguments())
                    .arg("about:blank")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| format!("the browser did not start: {e}"))?;
                let port_file = profile.join("DevToolsActivePort");
                let mut port = None;
                for _ in 0..200 {
                    port = std::fs::read_to_string(&port_file).ok().and_then(|t| t.lines().next()?.parse::<u16>().ok());
                    if port.is_some() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let port = port.ok_or("the browser did not open its DevTools port")?;
                let endpoint = format!("http://127.0.0.1:{port}");
                // On a busy machine a browser just started can be slow to answer on the port it announced.
                let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
                while get(&format!("{endpoint}/json/list")).await.is_err() && tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                (endpoint, Some((child, profile)))
            }
        };
        let link = connect(&endpoint, None).await?;
        let mut browser = Self { endpoint, link, next: 0, owned };
        browser.enable().await?;
        Ok(browser)
    }

    async fn enable(&mut self) -> Result<(), String> {
        for domain in ["Page", "Runtime", "Network", "Log"] {
            self.send(&format!("{domain}.enable"), json!({})).await?;
        }
        Ok(())
    }

    pub async fn send(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let (reply, answer) = oneshot::channel();
        lock(&self.link.pending).insert(self.next, reply);
        let message = json!({"id": self.next, "method": method, "params": params}).to_string();
        self.link.out.send(Message::Text(message.into())).map_err(|_| "the browser connection closed")?;
        let answer = tokio::time::timeout(Duration::from_secs(30), answer)
            .await
            .map_err(|_| format!("{method}: no answer in 30 s"))?
            .map_err(|_| "the browser connection closed")?;
        match answer.get("error") {
            Some(error) => Err(error["message"].as_str().unwrap_or("DevTools error").to_string()),
            None => Ok(answer["result"].clone()),
        }
    }

    /// Runs JavaScript in the page and returns its value as text.
    pub async fn eval(&mut self, script: &str) -> Result<String, String> {
        let result = self
            .send("Runtime.evaluate", json!({"expression": script, "returnByValue": true, "awaitPromise": true, "userGesture": true}))
            .await?;
        if let Some(problem) = result.get("exceptionDetails") {
            let what = problem["exception"]["description"].as_str().or(problem["text"].as_str()).unwrap_or_default();
            return Ok(format!("error: {what}"));
        }
        Ok(match &result["result"]["value"] {
            Value::String(s) => s.clone(),
            Value::Null => result["result"]["description"].as_str().unwrap_or("undefined").to_string(),
            other => serde_json::to_string_pretty(other).unwrap_or_default(),
        })
    }

    pub async fn navigate(&mut self, url: &str) -> Result<String, String> {
        let loads = {
            let mut seen = lock(&self.link.seen);
            seen.console.clear();
            seen.requests.clear();
            seen.outcomes.clear();
            seen.loads
        };
        let result = self.send("Page.navigate", json!({"url": url})).await?;
        if let Some(error) = result["errorText"].as_str().filter(|e| !e.is_empty()) {
            return Ok(format!("navigation failed: {error}"));
        }
        for _ in 0..300 {
            if lock(&self.link.seen).loads > loads {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let title = self.eval("document.title").await?;
        Ok(format!("opened {url}\ntitle: {title}"))
    }

    pub fn console(&self, clear: bool) -> String {
        let mut seen = lock(&self.link.seen);
        let text = seen.console.iter().cloned().collect::<Vec<_>>().join("\n");
        if clear {
            seen.console.clear();
        }
        if text.is_empty() { "No console messages or errors.".into() } else { text }
    }

    pub fn network(&self, failed_only: bool) -> String {
        let seen = lock(&self.link.seen);
        let rows: BTreeMap<u64, String> = seen
            .requests
            .iter()
            .filter_map(|(id, (order, line, _))| {
                let outcome = seen.outcomes.get(id);
                let failed = matches!(outcome, Some(Err(_))) || matches!(outcome, Some(Ok(code)) if *code >= 400);
                if failed_only && !failed {
                    return None;
                }
                let shown = match outcome {
                    Some(Ok(code)) => code.to_string(),
                    Some(Err(why)) => format!("FAILED {why}"),
                    None => "…".into(),
                };
                Some((*order, format!("{shown}  {line}")))
            })
            .collect();
        let skip = rows.len().saturating_sub(150);
        let text = rows.into_values().skip(skip).collect::<Vec<_>>().join("\n");
        match text.is_empty() {
            false => text,
            true if failed_only => "No failed requests.".into(),
            true => "No requests recorded.".into(),
        }
    }

    pub async fn screenshot(&mut self, folder: &Path, full: bool) -> Result<PathBuf, String> {
        let result = self.send("Page.captureScreenshot", json!({"format": "png", "captureBeyondViewport": full})).await?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(result["data"].as_str().unwrap_or_default())
            .map_err(|e| e.to_string())?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let file = folder.join(format!("screenshot-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S%.3f")));
        std::fs::write(&file, data).map_err(|e| e.to_string())?;
        Ok(file)
    }

    pub async fn mouse(&mut self, x: i64, y: i64, button: &str, clicks: u32, move_only: bool) -> Result<(), String> {
        self.send("Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": x, "y": y})).await?;
        if move_only {
            return Ok(());
        }
        for count in 1..=clicks {
            for kind in ["mousePressed", "mouseReleased"] {
                let event = json!({"type": kind, "x": x, "y": y, "button": button, "clickCount": count});
                self.send("Input.dispatchMouseEvent", event).await?;
            }
        }
        Ok(())
    }

    pub async fn press(&mut self, key: &str) -> Result<(), String> {
        const CODES: &[(&str, u32)] = &[
            ("Backspace", 8), ("Tab", 9), ("Enter", 13), ("Escape", 27), ("PageUp", 33), ("PageDown", 34), ("End", 35),
            ("Home", 36), ("ArrowLeft", 37), ("ArrowUp", 38), ("ArrowRight", 39), ("ArrowDown", 40), ("Delete", 46),
        ];
        let name = match key.to_ascii_lowercase().as_str() {
            "esc" => "Escape".to_string(),
            "space" => " ".to_string(),
            lower => CODES.iter().find(|c| c.0.eq_ignore_ascii_case(lower)).map_or(key.to_string(), |c| c.0.to_string()),
        };
        let single = name.chars().count() == 1;
        let code = match name.chars().next() {
            _ if name == " " => "Space".to_string(),
            Some(c) if single && c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
            Some(c) if single && c.is_ascii_digit() => format!("Digit{c}"),
            _ => name.clone(),
        };
        let virtual_key = CODES.iter().find(|c| c.0 == name).map(|c| c.1).unwrap_or_else(|| {
            name.chars().next().filter(|c| single && c.is_ascii_alphanumeric()).map_or(0, |c| c.to_ascii_uppercase() as u32)
        });
        // A printable key types; Tab, Escape and the arrows do not.
        let text = if name == "Enter" { Some("\r".to_string()) } else { single.then(|| name.clone()) };
        for kind in ["keyDown", "keyUp"] {
            let mut event = json!({"type": kind, "key": name, "code": code, "windowsVirtualKeyCode": virtual_key});
            if kind == "keyDown" {
                if let Some(text) = &text {
                    event["text"] = json!(text);
                }
            }
            self.send("Input.dispatchKeyEvent", event).await?;
        }
        Ok(())
    }

    /// Gives the file input that `expression` yields these files.
    pub async fn set_files(&mut self, expression: &str, paths: &[String]) -> Result<bool, String> {
        let found = self.send("Runtime.evaluate", json!({"expression": expression, "returnByValue": false})).await?;
        let Some(object) = found["result"]["objectId"].as_str() else {
            return Ok(false);
        };
        let object = object.to_string();
        self.send("DOM.setFileInputFiles", json!({"objectId": object, "files": paths})).await?;
        Ok(true)
    }

    /// The open tabs: id, title, address, whether it is the one driven.
    pub async fn tabs(&self) -> Result<Vec<(String, String, String, bool)>, String> {
        let list = get(&format!("{}/json/list", self.endpoint)).await?;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["type"] == "page")
            .map(|p| (text(&p["id"]), text(&p["title"]), text(&p["url"]), p["id"] == self.link.target.as_str()))
            .collect())
    }

    pub async fn switch(&mut self, id: &str) -> Result<(), String> {
        self.link = connect(&self.endpoint, Some(id)).await?;
        self.enable().await?;
        let _ = self.send("Page.bringToFront", json!({})).await;
        Ok(())
    }

    pub async fn new_tab(&mut self, url: &str) -> Result<(), String> {
        let mut address = reqwest::Url::parse(&format!("{}/json/new", self.endpoint)).map_err(|e| e.to_string())?;
        address.set_query(Some(url));
        let created = put(address.as_str()).await?;
        let id = created["id"].as_str().ok_or("the browser did not open the tab")?.to_string();
        self.switch(&id).await
    }

    pub async fn close_tab(&mut self, id: &str) -> Result<(), String> {
        let current = id == self.link.target;
        let client = reqwest::Client::builder().no_proxy().build().map_err(|e| e.to_string())?;
        client.get(format!("{}/json/close/{id}", self.endpoint)).send().await.map_err(|e| e.to_string())?;
        if current {
            if let Some(other) = self.tabs().await?.into_iter().find(|t| t.0 != id) {
                self.switch(&other.0).await?;
            }
        }
        Ok(())
    }

    /// Ends a browser of Stabia's own; an attached one is left running.
    pub async fn close(mut self) {
        if let Some((mut child, profile)) = self.owned.take() {
            let _ = self.send("Browser.close", json!({})).await;
            if tokio::time::timeout(Duration::from_secs(3), child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            let _ = std::fs::remove_dir_all(profile);
        }
    }
}

/// Whichever browser is driven: the DevTools ones, or Firefox.
pub enum Driver {
    Chrome(Browser),
    Firefox(super::bidi::Firefox),
}

macro_rules! either {
    ($driver:expr, $browser:ident => $call:expr) => {
        match $driver {
            Driver::Chrome($browser) => $call,
            Driver::Firefox($browser) => $call,
        }
    };
}

impl Driver {
    pub async fn eval(&mut self, script: &str) -> Result<String, String> {
        either!(self, b => b.eval(script).await)
    }
    pub async fn navigate(&mut self, url: &str) -> Result<String, String> {
        either!(self, b => b.navigate(url).await)
    }
    pub fn console(&self, clear: bool) -> String {
        either!(self, b => b.console(clear))
    }
    pub fn network(&self, failed_only: bool) -> String {
        either!(self, b => b.network(failed_only))
    }
    pub async fn screenshot(&mut self, folder: &Path, full: bool) -> Result<PathBuf, String> {
        either!(self, b => b.screenshot(folder, full).await)
    }
    pub async fn mouse(&mut self, x: i64, y: i64, button: &str, clicks: u32, move_only: bool) -> Result<(), String> {
        either!(self, b => b.mouse(x, y, button, clicks, move_only).await)
    }
    pub async fn press(&mut self, key: &str) -> Result<(), String> {
        either!(self, b => b.press(key).await)
    }
    pub async fn set_files(&mut self, expression: &str, paths: &[String]) -> Result<bool, String> {
        either!(self, b => b.set_files(expression, paths).await)
    }
    pub async fn tabs(&mut self) -> Result<Vec<(String, String, String, bool)>, String> {
        either!(self, b => b.tabs().await)
    }
    pub async fn switch(&mut self, id: &str) -> Result<(), String> {
        either!(self, b => b.switch(id).await)
    }
    pub async fn new_tab(&mut self, url: &str) -> Result<(), String> {
        either!(self, b => b.new_tab(url).await)
    }
    pub async fn close_tab(&mut self, id: &str) -> Result<(), String> {
        either!(self, b => b.close_tab(id).await)
    }
    pub async fn close(self) {
        either!(self, b => b.close().await)
    }

    /// `None` puts the window back.
    pub async fn resize(&mut self, size: Option<(u32, u32)>) -> Result<(), String> {
        match self {
            Driver::Firefox(b) => b.resize(size).await,
            Driver::Chrome(b) => match size {
                None => b.send("Emulation.clearDeviceMetricsOverride", json!({})).await.map(drop),
                Some((width, height)) => {
                    let metrics = json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false});
                    b.send("Emulation.setDeviceMetricsOverride", metrics).await.map(drop)
                }
            },
        }
    }
}
