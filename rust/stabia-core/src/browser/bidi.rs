//! Firefox driven over WebDriver BiDi, after Kodinn's `BidiBrowser`: the same actions the
//! DevTools browser offers.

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

/// The Firefox of this machine; `STABIA_FIREFOX` wins.
pub fn firefox() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("STABIA_FIREFOX").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(path);
    }
    let mut wanted = Vec::new();
    if cfg!(windows) {
        for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(std::env::var_os) {
            for folder in ["Mozilla Firefox", "Firefox Developer Edition"] {
                wanted.push(PathBuf::from(&root).join(folder).join("firefox.exe"));
            }
        }
    } else if cfg!(target_os = "macos") {
        wanted.push(PathBuf::from("/Applications/Firefox.app/Contents/MacOS/firefox"));
        wanted.push(PathBuf::from("/Applications/Firefox Developer Edition.app/Contents/MacOS/firefox"));
    } else {
        for folder in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
            wanted.push(folder.join("firefox"));
            wanted.push(folder.join("firefox-esr"));
        }
    }
    wanted.into_iter().find(|p| p.is_file())
}

#[derive(Default)]
struct Seen {
    console: VecDeque<String>,
    /// By request id: order, line, outcome.
    requests: HashMap<String, (u64, String, Option<Result<u64, String>>)>,
    order: u64,
}

impl Seen {
    fn event(&mut self, method: &str, p: &Value) {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        match method {
            "log.entryAdded" => {
                self.console.push_back(format!("[{}] {}", text(&p["level"]), text(&p["text"])).chars().take(600).collect());
                while self.console.len() > CONSOLE_KEPT {
                    self.console.pop_front();
                }
            }
            "network.beforeRequestSent" => {
                self.order += 1;
                let line = format!("{}  {}", text(&p["request"]["method"]), text(&p["request"]["url"]));
                self.requests.insert(text(&p["request"]["request"]), (self.order, line, None));
                if self.requests.len() > REQUESTS_KEPT {
                    let cut = self.order.saturating_sub(REQUESTS_KEPT as u64 / 2);
                    self.requests.retain(|_, r| r.0 > cut);
                }
            }
            "network.responseCompleted" | "network.fetchError" => {
                if let Some(request) = self.requests.get_mut(&text(&p["request"]["request"])) {
                    request.2 = Some(match method {
                        "network.fetchError" => Err(text(&p["errorText"])),
                        _ => Ok(p["response"]["status"].as_u64().unwrap_or(0)),
                    });
                }
            }
            _ => {}
        }
    }
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

pub struct Firefox {
    pub endpoint: String,
    out: mpsc::UnboundedSender<Message>,
    pending: Pending,
    seen: Arc<Mutex<Seen>>,
    next: u64,
    /// The tab driven.
    context: String,
    owned: Option<(tokio::process::Child, PathBuf)>,
}

fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    listener.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}

fn command(program: &Path, port: u16, profile: &Path, headless: bool) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command
        .arg(format!("--remote-debugging-port={port}"))
        .arg("--no-remote")
        .arg("--profile")
        .arg(profile);
    if headless {
        command.arg("--headless");
    }
    command.arg("about:blank").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

async fn listening(endpoint: &str) -> Result<(), String> {
    let address = endpoint.trim_start_matches("ws://").to_string();
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(&address).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Err("Firefox did not open its BiDi port (is another Firefox using that profile?)".into())
}

/// Starts the user's Firefox, visible, with its own lasting profile.
pub async fn launch_real(profiles: &Path) -> Result<String, String> {
    let program = firefox().ok_or("Firefox is not installed here (or set STABIA_FIREFOX)")?;
    let profile = profiles.join("firefox");
    std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    let endpoint = format!("ws://127.0.0.1:{}", 9333);
    command(&program, 9333, &profile, false).spawn().map_err(|e| format!("firefox: {e}"))?;
    listening(&endpoint).await?;
    Ok(endpoint)
}

impl Firefox {
    /// A headless (or visible) Firefox of Stabia's own, or the one listening at `attach`.
    pub async fn open(attach: Option<&str>, headed: bool) -> Result<Self, String> {
        let (endpoint, owned) = match attach {
            Some(endpoint) => (endpoint.trim_end_matches('/').to_string(), None),
            None => {
                let program = firefox().ok_or("Firefox is not installed here (or set STABIA_FIREFOX)")?;
                let profile = std::env::temp_dir().join(format!("stabia-firefox-{}", uuid::Uuid::new_v4().simple()));
                std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
                let port = free_port()?;
                let child = tokio::process::Command::from(command(&program, port, &profile, !headed))
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| format!("firefox did not start: {e}"))?;
                (format!("ws://127.0.0.1:{port}"), Some((child, profile)))
            }
        };
        listening(&endpoint).await?;
        // The port opens a moment before a session is accepted.
        let mut tries = 0;
        let socket = loop {
            match tokio_tungstenite::connect_async(format!("{endpoint}/session")).await {
                Ok((socket, _)) => break socket,
                Err(_) if tries < 60 => tries += 1,
                Err(e) => return Err(e.to_string()),
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        };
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
                let Message::Text(text) = message else { continue };
                let Ok(message) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                match message["id"].as_u64() {
                    Some(id) => {
                        if let Some(reply) = lock(&waiting).remove(&id) {
                            let _ = reply.send(message);
                        }
                    }
                    None => lock(&events).event(message["method"].as_str().unwrap_or_default(), &message["params"]),
                }
            }
            lock(&waiting).clear();
        });
        let mut firefox = Self { endpoint, out, pending, seen, next: 0, context: String::new(), owned };
        firefox.send("session.new", json!({"capabilities": {}})).await?;
        firefox
            .send("session.subscribe", json!({"events": ["log.entryAdded", "network.beforeRequestSent", "network.responseCompleted", "network.fetchError"]}))
            .await?;
        firefox.context = match firefox.tabs().await?.into_iter().next() {
            Some(tab) => tab.0,
            None => firefox.create().await?,
        };
        Ok(firefox)
    }

    pub async fn send(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let (reply, answer) = oneshot::channel();
        lock(&self.pending).insert(self.next, reply);
        let message = json!({"id": self.next, "method": method, "params": params}).to_string();
        self.out.send(Message::Text(message.into())).map_err(|_| "the browser connection closed")?;
        let answer = tokio::time::timeout(Duration::from_secs(30), answer)
            .await
            .map_err(|_| format!("{method}: no answer in 30 s"))?
            .map_err(|_| "the browser connection closed")?;
        if answer["type"] == "error" {
            return Err(answer["message"].as_str().unwrap_or("BiDi error").to_string());
        }
        Ok(answer["result"].clone())
    }

    async fn evaluate(&mut self, script: &str) -> Result<Value, String> {
        let target = json!({"context": self.context});
        self.send("script.evaluate", json!({"expression": script, "target": target, "awaitPromise": true, "userActivation": true}))
            .await
    }

    pub async fn eval(&mut self, script: &str) -> Result<String, String> {
        // Objects come back as their JSON, as from the other browsers.
        let wrapped = format!(
            "(async()=>{{const v=await (0,eval)({});return typeof v==='string'?v:v===undefined?'undefined':(JSON.stringify(v,null,2)??String(v));}})()",
            Value::String(script.into())
        );
        let result = self.evaluate(&wrapped).await?;
        if result["type"] == "exception" {
            return Ok(format!("error: {}", result["exceptionDetails"]["text"].as_str().unwrap_or_default()));
        }
        Ok(result["result"]["value"].as_str().unwrap_or("undefined").to_string())
    }

    pub async fn navigate(&mut self, url: &str) -> Result<String, String> {
        {
            let mut seen = lock(&self.seen);
            seen.console.clear();
            seen.requests.clear();
        }
        let context = self.context.clone();
        if let Err(e) = self.send("browsingContext.navigate", json!({"context": context, "url": url, "wait": "complete"})).await {
            return Ok(format!("navigation failed: {e}"));
        }
        let title = self.eval("document.title").await?;
        Ok(format!("opened {url}\ntitle: {title}"))
    }

    pub fn console(&self, clear: bool) -> String {
        let mut seen = lock(&self.seen);
        let text = seen.console.iter().cloned().collect::<Vec<_>>().join("\n");
        if clear {
            seen.console.clear();
        }
        if text.is_empty() { "No console messages or errors.".into() } else { text }
    }

    pub fn network(&self, failed_only: bool) -> String {
        let seen = lock(&self.seen);
        let rows: BTreeMap<u64, String> = seen
            .requests
            .values()
            .filter(|r| !failed_only || matches!(r.2, Some(Err(_))) || matches!(r.2, Some(Ok(code)) if code >= 400))
            .map(|(order, line, outcome)| {
                let shown = match outcome {
                    Some(Ok(code)) => code.to_string(),
                    Some(Err(why)) => format!("FAILED {why}"),
                    None => "…".into(),
                };
                (*order, format!("{shown}  {line}"))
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
        let context = self.context.clone();
        let origin = if full { "document" } else { "viewport" };
        let result = self.send("browsingContext.captureScreenshot", json!({"context": context, "origin": origin})).await?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(result["data"].as_str().unwrap_or_default())
            .map_err(|e| e.to_string())?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let file = folder.join(format!("screenshot-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S%.3f")));
        std::fs::write(&file, data).map_err(|e| e.to_string())?;
        Ok(file)
    }

    async fn input(&mut self, source: Value) -> Result<(), String> {
        let context = self.context.clone();
        self.send("input.performActions", json!({"context": context, "actions": [source]})).await.map(drop)
    }

    pub async fn mouse(&mut self, x: i64, y: i64, button: &str, clicks: u32, move_only: bool) -> Result<(), String> {
        let button = if button == "right" { 2 } else { 0 };
        let mut actions = vec![json!({"type": "pointerMove", "x": x, "y": y})];
        if !move_only {
            for _ in 0..clicks {
                actions.push(json!({"type": "pointerDown", "button": button}));
                actions.push(json!({"type": "pointerUp", "button": button}));
            }
        }
        self.input(json!({"type": "pointer", "id": "mouse", "actions": actions})).await
    }

    pub async fn press(&mut self, key: &str) -> Result<(), String> {
        // WebDriver's code points for the keys that type nothing.
        const KEYS: &[(&str, char)] = &[
            ("Backspace", '\u{E003}'), ("Tab", '\u{E004}'), ("Enter", '\u{E007}'), ("Escape", '\u{E00C}'), ("Esc", '\u{E00C}'),
            ("Space", ' '), ("PageUp", '\u{E00E}'), ("PageDown", '\u{E00F}'), ("End", '\u{E010}'), ("Home", '\u{E011}'),
            ("ArrowLeft", '\u{E012}'), ("ArrowUp", '\u{E013}'), ("ArrowRight", '\u{E014}'), ("ArrowDown", '\u{E015}'), ("Delete", '\u{E017}'),
        ];
        let value = match KEYS.iter().find(|k| k.0.eq_ignore_ascii_case(key)) {
            Some(found) => found.1,
            None => {
                let mut chars = key.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => c,
                    _ => return Err(format!("unknown key '{key}'")),
                }
            }
        };
        let actions = json!([{"type": "keyDown", "value": value.to_string()}, {"type": "keyUp", "value": value.to_string()}]);
        self.input(json!({"type": "key", "id": "keyboard", "actions": actions})).await
    }

    pub async fn set_files(&mut self, expression: &str, paths: &[String]) -> Result<bool, String> {
        let result = self.evaluate(expression).await?;
        let Some(shared) = result["result"]["sharedId"].as_str().map(str::to_string) else {
            return Ok(false);
        };
        let context = self.context.clone();
        self.send("input.setFiles", json!({"context": context, "element": {"sharedId": shared}, "files": paths})).await?;
        Ok(true)
    }

    /// `None` puts the window back.
    pub async fn resize(&mut self, size: Option<(u32, u32)>) -> Result<(), String> {
        let context = self.context.clone();
        let viewport = size.map_or(Value::Null, |(width, height)| json!({"width": width, "height": height}));
        self.send("browsingContext.setViewport", json!({"context": context, "viewport": viewport})).await.map(drop)
    }

    /// The open tabs: id, title, address, whether it is the one driven.
    pub async fn tabs(&mut self) -> Result<Vec<(String, String, String, bool)>, String> {
        let tree = self.send("browsingContext.getTree", json!({"maxDepth": 0})).await?;
        let mut found = Vec::new();
        for context in tree["contexts"].as_array().cloned().unwrap_or_default() {
            let id = context["context"].as_str().unwrap_or_default().to_string();
            let url = context["url"].as_str().unwrap_or_default().to_string();
            let title = self
                .send("script.evaluate", json!({"expression": "document.title", "target": {"context": id}, "awaitPromise": false}))
                .await
                .map(|r| r["result"]["value"].as_str().unwrap_or_default().to_string())
                .unwrap_or_default();
            let driven = id == self.context;
            found.push((id, title, url, driven));
        }
        Ok(found)
    }

    pub async fn switch(&mut self, id: &str) -> Result<(), String> {
        self.send("browsingContext.activate", json!({"context": id})).await?;
        self.context = id.to_string();
        Ok(())
    }

    async fn create(&mut self) -> Result<String, String> {
        let made = self.send("browsingContext.create", json!({"type": "tab"})).await?;
        made["context"].as_str().map(str::to_string).ok_or_else(|| "Firefox did not open the tab".into())
    }

    pub async fn new_tab(&mut self, url: &str) -> Result<(), String> {
        let id = self.create().await?;
        self.switch(&id).await?;
        if url != "about:blank" {
            self.navigate(url).await?;
        }
        Ok(())
    }

    pub async fn close_tab(&mut self, id: &str) -> Result<(), String> {
        let current = id == self.context;
        self.send("browsingContext.close", json!({"context": id})).await?;
        if current {
            if let Some(other) = self.tabs().await?.into_iter().next() {
                self.switch(&other.0).await?;
            }
        }
        Ok(())
    }

    /// Ends a Firefox of Stabia's own; an attached one is left running.
    pub async fn close(mut self) {
        match self.owned.take() {
            Some((mut child, profile)) => {
                let _ = self.send("browser.close", json!({})).await;
                if tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
                    let _ = child.kill().await;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                let _ = std::fs::remove_dir_all(profile);
            }
            None => drop(self.send("session.end", json!({})).await),
        }
    }
}
