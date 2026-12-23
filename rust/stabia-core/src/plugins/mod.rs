//! Native plugins: a shared library and its `NAME.plugin.json`, in `~/.stabia/plugins/NAME/`.
//! Each runs in a process of its own, only after the user approved that very file.

mod host;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, OnceCell};

pub use host::serve;

use crate::jobs::{ExecContext, ExecutedJob, RunResult, Tool};
use crate::permissions::{PermissionKind, PermissionRequest};

/// What the host process is called with: `stabia plugin-host LIBRARY`.
pub const HOST_ARGUMENT: &str = "plugin-host";
const STARTING: Duration = Duration::from_secs(20);
/// A gate that takes longer than this asks.
const GATE: Duration = Duration::from_millis(500);
const CALL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub name: String,
    pub library: PathBuf,
    /// The library as it is now.
    pub hash: String,
    pub approved: bool,
    /// What the user set for it in `plugins-settings.json`, given to it at start.
    pub settings: Value,
}

fn approvals(home: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(home.join("plugins-approved.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// The native plugins of the user's folder and of `extra` ones.
pub fn find(home: &Path, extra: &[PathBuf]) -> Vec<Found> {
    let mut folders: Vec<PathBuf> =
        std::fs::read_dir(home.join("plugins")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    folders.sort();
    folders.extend(extra.iter().cloned());
    let approved = approvals(home);
    let settings: Value = std::fs::read_to_string(home.join("plugins-settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut found = Vec::new();
    for folder in folders {
        for file in std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()) {
            let Some(name) = file.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".plugin.json")) else { continue };
            let library = file.with_file_name(format!("{name}{}", std::env::consts::DLL_SUFFIX));
            // What cargo and C compilers name a library on Unix.
            let library = if library.is_file() { library } else { file.with_file_name(format!("{}{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX)) };
            let Ok(bytes) = std::fs::read(&library) else { continue };
            let hash: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
            let approved = approved.get(&library.display().to_string()) == Some(&hash);
            let own = settings[name].as_object().cloned().unwrap_or_default();
            found.push(Found { name: name.to_string(), library, hash, approved, settings: own.into() });
        }
    }
    found
}

/// Lets the plugin of that name run as its library is now; `false` takes it back.
pub fn approve(home: &Path, name: &str, allow: bool) -> std::result::Result<String, String> {
    let found = find(home, &[]).into_iter().find(|p| p.name == name).ok_or_else(|| format!("no native plugin '{name}'"))?;
    let mut all = approvals(home);
    let library = found.library.display().to_string();
    if allow {
        all.insert(library.clone(), found.hash);
    } else {
        all.remove(&library);
    }
    let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(home).and_then(|()| std::fs::write(home.join("plugins-approved.json"), text)).map_err(|e| e.to_string())?;
    Ok(library)
}

/// What a plugin says on its own.
#[derive(Debug, Clone)]
pub enum Said {
    Line { plugin: String, text: String },
    /// Work it asks the agent to do.
    Submit { plugin: String, goal: String },
}

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

struct Process {
    name: String,
    send: mpsc::UnboundedSender<String>,
    waiting: Waiting,
    next: AtomicU64,
}

impl Process {
    async fn ask(&self, mut request: Value, limit: Duration) -> std::result::Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        request["id"] = id.into();
        let (reply, answer) = oneshot::channel();
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).insert(id, reply);
        self.send.send(request.to_string()).map_err(|_| format!("plugin '{}' is gone", self.name))?;
        let answer = tokio::time::timeout(limit, answer).await;
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        let answer = answer.map_err(|_| format!("plugin '{}' did not answer in time", self.name))?;
        let answer = answer.map_err(|_| format!("plugin '{}' stopped", self.name))?;
        if answer["ok"] == true {
            Ok(answer)
        } else {
            let why = answer["error"].as_str().filter(|e| !e.is_empty()).unwrap_or("it gave no reason");
            Err(format!("plugin '{}': {why}", self.name))
        }
    }
}

struct Loaded {
    process: Arc<Process>,
    tools: Vec<Value>,
    commands: Vec<(String, String)>,
    instructions: String,
}

async fn launch(host: &Path, found: &Found, root: &Path, said: mpsc::UnboundedSender<Said>) -> std::result::Result<Loaded, String> {
    let name = found.name.clone();
    let mut command = tokio::process::Command::new(host);
    command.arg(HOST_ARGUMENT).arg(&found.library).current_dir(root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    // A plugin is not handed the user's credentials.
    for (key, _) in std::env::vars() {
        let upper = key.to_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w)) {
            command.env_remove(key);
        }
    }
    let mut child = command.spawn().map_err(|e| format!("plugin '{name}': {e}"))?;
    let (mut input, output) = child.stdin.take().zip(child.stdout.take()).ok_or("no pipes to the plugin")?;
    let mut lines = BufReader::new(output).lines();
    let first = tokio::time::timeout(STARTING, lines.next_line()).await.ok().and_then(|l| l.ok().flatten());
    let first: Value = first.and_then(|l| serde_json::from_str(&l).ok()).ok_or_else(|| format!("plugin '{name}' did not start"))?;
    if first["ready"] != true {
        return Err(format!("plugin '{name}': {}", first["error"].as_str().unwrap_or("it did not start")));
    }
    let waiting: Waiting = Arc::default();
    let (send, mut outgoing) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(line) = outgoing.recv().await {
            if input.write_all(format!("{line}\n").as_bytes()).await.is_err() || input.flush().await.is_err() {
                break;
            }
        }
    });
    let (replies, who) = (Arc::clone(&waiting), name.clone());
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(value) = serde_json::from_str::<Value>(&line) else { continue };
            let text = value["text"].as_str().unwrap_or_default().to_string();
            match value["event"].as_str() {
                Some("submit") => drop(said.send(Said::Submit { plugin: who.clone(), goal: text })),
                Some(_) if !text.is_empty() => drop(said.send(Said::Line { plugin: who.clone(), text })),
                Some(_) => {}
                None => {
                    let reply = value["id"].as_u64().and_then(|id| replies.lock().unwrap_or_else(|e| e.into_inner()).remove(&id));
                    if let Some(reply) = reply {
                        let _ = reply.send(value);
                    }
                }
            }
        }
        // Whoever still waits is told the process is over.
        replies.lock().unwrap_or_else(|e| e.into_inner()).clear();
        drop(child);
    });
    let process = Arc::new(Process { name: name.clone(), send, waiting, next: AtomicU64::new(0) });
    let context = json!({"workingDirectory": root, "settings": found.settings, "hostContract": 4});
    process.ask(json!({"kind": "start", "arguments": context}), STARTING).await?;
    let manifest = &first["manifest"];
    let list = |key: &str| manifest[key].as_array().cloned().unwrap_or_default();
    let commands = list("commands")
        .iter()
        .filter_map(|c| Some((c["name"].as_str()?.to_string(), c["summary"].as_str().unwrap_or_default().to_string())))
        .collect();
    Ok(Loaded {
        process,
        tools: list("tools"),
        commands,
        instructions: manifest["instructions"].as_str().unwrap_or_default().to_string(),
    })
}

/// The running native plugins of one session, started when first needed.
pub struct NativePlugins {
    host: PathBuf,
    root: PathBuf,
    found: Vec<Found>,
    running: OnceCell<(Vec<Loaded>, Vec<String>)>,
    said: mpsc::UnboundedSender<Said>,
}

impl NativePlugins {
    /// `host` is the program that understands [`HOST_ARGUMENT`]. Only approved plugins run.
    pub fn new(host: PathBuf, root: PathBuf, found: Vec<Found>, said: mpsc::UnboundedSender<Said>) -> Self {
        Self { host, root, found, running: OnceCell::new(), said }
    }

    async fn running(&self) -> &(Vec<Loaded>, Vec<String>) {
        self.running
            .get_or_init(|| async {
                let (mut loaded, mut problems) = (Vec::new(), Vec::new());
                for found in &self.found {
                    if !found.approved {
                        problems.push(format!("native plugin '{}' is not run until you approve it: /plugins approve {}", found.name, found.name));
                        continue;
                    }
                    match launch(&self.host, found, &self.root, self.said.clone()).await {
                        Ok(plugin) => loaded.push(plugin),
                        Err(e) => problems.push(e),
                    }
                }
                (loaded, problems)
            })
            .await
    }

    /// The plugins' tools, and what went wrong starting them.
    pub(crate) async fn tools(&self) -> (Vec<Box<dyn Tool>>, Vec<String>) {
        let (loaded, problems) = self.running().await;
        let tools = loaded
            .iter()
            .flat_map(|plugin| {
                plugin.tools.iter().filter_map(|tool| {
                    let mut description = tool["description"].as_str().unwrap_or_default().to_string();
                    if !plugin.instructions.is_empty() {
                        description = format!("{description}\n{}", plugin.instructions);
                    }
                    Some(Box::new(PluginTool {
                        name: tool["name"].as_str()?.to_string(),
                        description,
                        schema: tool["inputSchema"].clone(),
                        process: Arc::clone(&plugin.process),
                    }) as Box<dyn Tool>)
                })
            })
            .collect();
        (tools, problems.clone())
    }

    /// What a call to a plugin's tool must be allowed; `None` when the tool is not a plugin's.
    pub(crate) async fn requests(&self, tool: &str, args: &Value) -> Option<Vec<PermissionRequest>> {
        let (loaded, _) = self.running.get()?;
        let (plugin, declared) = loaded.iter().find_map(|p| p.tools.iter().find(|t| t["name"] == tool).map(|t| (p, t)))?;
        let ask = |display: String, standing: bool| {
            vec![PermissionRequest::new(PermissionKind::Tool, display, standing.then(|| tool.to_string()))]
        };
        let standing = declared["alwaysAskable"] != false;
        Some(match &declared["gated"] {
            Value::Bool(false) => Vec::new(),
            Value::Bool(true) => ask(format!("{}: {tool}", plugin.process.name), standing),
            _ => match plugin.process.ask(json!({"kind": "gate", "toolName": tool, "arguments": args}), GATE).await {
                Ok(reply) if reply["gate"].is_null() => Vec::new(),
                Ok(reply) => {
                    let display = reply["gate"]["display"].as_str().unwrap_or(tool).to_string();
                    ask(format!("{}: {display}", plugin.process.name), standing && reply["gate"]["alwaysAskable"] != false)
                }
                Err(_) => ask(format!("{}: {tool}", plugin.process.name), false),
            },
        })
    }

    /// The commands the plugins add, without their slash.
    pub async fn commands(&self) -> Vec<(String, String)> {
        self.running().await.0.iter().flat_map(|p| p.commands.clone()).collect()
    }

    /// Runs a plugin's command; `None` when no plugin has it.
    pub async fn command(&self, name: &str, typed: &str) -> Option<std::result::Result<String, String>> {
        let plugin = self.running().await.0.iter().find(|p| p.commands.iter().any(|c| c.0 == name))?;
        let request = json!({"kind": "command", "toolName": name, "typed": typed});
        Some(plugin.process.ask(request, CALL).await.map(|reply| reply["command"]["message"].as_str().unwrap_or_default().to_string()))
    }
}

struct PluginTool {
    name: String,
    description: String,
    schema: Value,
    process: Arc<Process>,
}

#[async_trait]
impl Tool for PluginTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> Value {
        self.schema.clone()
    }

    async fn execute(&self, args: &Value, _: &ExecContext) -> Result<RunResult> {
        let request = json!({"kind": "invoke", "toolName": self.name, "arguments": args});
        let reply = self.process.ask(request, CALL).await.map_err(|e| anyhow!(e))?;
        let result = &reply["result"];
        let mut job = ExecutedJob::pending(&self.name, args.to_string());
        if result["success"] == true {
            job.mark_success(match &result["output"] {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            });
        } else {
            job.mark_failed(result["errorMessage"].as_str().unwrap_or("the tool failed").to_string());
        }
        Ok(RunResult::Completed(job))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `STABIA_BIN` (a built stabia) and `STABIA_PLUGIN` (the folder of the built example,
    /// its library beside its `.plugin.json`):
    /// `cargo test -p stabia-core plugin_end_to_end -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn plugin_end_to_end() {
        let env = |name: &str| PathBuf::from(std::env::var(name).unwrap());
        let (host, folder) = (env("STABIA_BIN"), env("STABIA_PLUGIN"));
        let base = std::env::temp_dir().join(format!("stabia-plugin-{}", std::process::id()));
        let (home, root) = (base.join("home"), base.join("root"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one two\nthree\n").unwrap();
        let found = find(&home, std::slice::from_ref(&folder));
        assert!(!found[0].approved);
        let (said, _saying) = mpsc::unbounded_channel();
        let unapproved = NativePlugins::new(host.clone(), root.clone(), found.clone(), said.clone());
        let (tools, problems) = unapproved.tools().await;
        assert!(tools.is_empty() && problems[0].contains("approve"), "{problems:?}");

        let allowed = found.into_iter().map(|f| Found { approved: true, ..f }).collect();
        let plugins = NativePlugins::new(host, root.clone(), allowed, said);
        let (tools, problems) = plugins.tools().await;
        assert!(problems.is_empty() && tools.len() == 1, "{problems:?}");
        assert!(plugins.requests("wordcount", &json!({"file": "a.txt"})).await.unwrap().is_empty());
        let asked = plugins.requests("wordcount", &json!({"file": "../a.txt"})).await.unwrap();
        assert_eq!(asked.len(), 1);
        assert!(plugins.requests("file_read", &json!({})).await.is_none());
        let done = tools[0].execute(&json!({"file": "a.txt"}), &ExecContext::new(root.clone())).await.unwrap();
        let RunResult::Completed(job) = done;
        assert_eq!(job.output.as_deref(), Some("a.txt: 2 lines, 3 words"));
        assert_eq!(plugins.command("count", "a.txt").await.unwrap().unwrap(), "a.txt: 2 lines, 3 words");
        let _ = std::fs::remove_dir_all(base);
    }
}
