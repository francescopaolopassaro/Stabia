//! What a user adds to the agent: hooks, skills and MCP servers, read from their own folder;
//! and the questions the agent can put to whoever is at the keyboard.
//!
//! Hooks and MCP servers run programs, so they are read only from the user's folder, never
//! from a project's.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::jobs::{RunResult, Tool};
use crate::jobs::{ExecContext, ExecutedJob};
use crate::mcp::{HttpTransport, McpClient, StdioTransport};

/// Whoever can answer the agent's questions.
#[async_trait]
pub trait Host: Send + Sync {
    /// `None` when the question was dismissed.
    async fn ask(&self, question: &str, options: &[String]) -> Option<String>;
}

pub use super::hooks::{Hook, Hooks};

#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub file: PathBuf,
}

/// The skills found in these folders, each `<name>/SKILL.md`. The first of a name wins.
pub fn find_skills(folders: &[PathBuf]) -> Vec<Skill> {
    let mut skills: Vec<Skill> = Vec::new();
    for folder in folders {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let file = entry.path().join("SKILL.md");
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let description = text
                .lines()
                .find_map(|l| l.strip_prefix("description:"))
                .or_else(|| text.lines().find(|l| !l.trim().is_empty() && !l.starts_with(['#', '-'])))
                .unwrap_or_default()
                .trim()
                .to_string();
            if skills.iter().all(|s| s.name != name) {
                skills.push(Skill { name, description, file });
            }
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// Hands the model the instructions of a skill.
pub struct SkillTool {
    skills: Vec<Skill>,
    description: String,
}

impl SkillTool {
    pub fn new(skills: Vec<Skill>) -> Self {
        let list: String = skills.iter().map(|s| format!("\n- {}: {}", s.name, s.description)).collect();
        let description = format!("Load the instructions of a skill before doing what it covers.{list}");
        Self { skills, description }
    }
}

fn finished(tool: &str, args: &Value, result: Result<String, String>) -> Result<RunResult> {
    let mut job = ExecutedJob::pending(tool, args.to_string());
    match result {
        Ok(output) => job.mark_success(output),
        Err(e) => job.mark_failed(e),
    }
    Ok(RunResult::Completed(job))
}

#[async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]})
    }

    async fn execute(&self, args: &Value, _: &ExecContext) -> Result<RunResult> {
        let name = args["name"].as_str().unwrap_or_default();
        let found = match self.skills.iter().find(|s| s.name == name) {
            Some(skill) => std::fs::read_to_string(&skill.file).map_err(|e| e.to_string()),
            None => Err(format!("no skill named '{name}'")),
        };
        finished("skill", args, found)
    }
}

#[derive(Deserialize)]
struct McpServer {
    /// A program that speaks MCP on its standard input and output.
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    /// The folder the program runs in.
    #[serde(default)]
    cwd: Option<String>,
    /// Kept in the file and not started.
    #[serde(default)]
    disabled: bool,
    /// Or the address of a server over HTTP.
    #[serde(default)]
    url: Option<String>,
    /// Sent with every request; `${NAME}` is taken from the environment, so no token is written.
    #[serde(default)]
    headers: HashMap<String, String>,
}

/// `${NAME}` replaced by the environment variable.
fn expand(text: &str) -> String {
    let text = crate::helpers::substitute(text);
    let text = text.as_str();
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let Some(end) = rest[start..].find('}').map(|e| start + e) else { break };
        out.push_str(&rest[..start]);
        out.push_str(&std::env::var(&rest[start + 2..end]).unwrap_or_default());
        rest = &rest[end + 1..];
    }
    out + rest
}

fn client(settings: McpServer, token: Option<String>) -> Result<McpClient, String> {
    let Some(address) = settings.url else {
        if settings.command.is_empty() {
            return Err("it has neither a command nor a url".into());
        }
        let mut transport = StdioTransport::new(settings.command).with_environment(settings.env.into_iter().map(|(k, v)| (k, expand(&v))).collect());
        if let Some(folder) = settings.cwd {
            transport = transport.with_working_directory(folder);
        }
        return Ok(McpClient::new(Box::new(transport)));
    };
    let url = url::Url::parse(&address).map_err(|e| format!("bad url: {e}"))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() != "https" && !(url.scheme() == "http" && local) {
        return Err("an address outside this machine must be https".into());
    }
    let mut transport = HttpTransport::new(url);
    if let Some(token) = token {
        transport.with_access_token(move || Some(token.clone()));
    }
    transport.with_headers(settings.headers.into_iter().map(|(k, v)| (k, expand(&v))));
    Ok(McpClient::new(Box::new(transport)))
}

/// `mcp.json` of the user's folder.
#[derive(Deserialize, Default)]
struct McpFile {
    #[serde(default)]
    servers: HashMap<String, McpServer>,
}

struct McpTool {
    name: String,
    remote: String,
    description: String,
    schema: Value,
    client: Arc<McpClient>,
}

#[async_trait]
impl Tool for McpTool {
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
        let result = self.client.call_tool(&self.remote, args.clone()).await;
        finished(&self.name, args, result)
    }
}

/// Starts the servers of `file` and returns their tools, and what went wrong.
/// Connects to one server of the file and says what it offers, as `(name, description)`.
pub async fn inspect_mcp(file: &Path, name: &str) -> Result<Vec<(String, String)>, String> {
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let mut all: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("mcp.json: {e}"))?;
    let one = all["servers"][name].take();
    if one.is_null() {
        return Err(format!("No MCP server '{name}'."));
    }
    let settings: McpServer = serde_json::from_value(one).map_err(|e| e.to_string())?;
    let token = match (&settings.url, file.parent()) {
        (Some(address), Some(home)) => crate::mcp::oauth::token(home, name, address).await,
        _ => None,
    };
    let mut client = client(settings, token)?.with_timeout(Duration::from_secs(60));
    if !client.connect().await {
        return Err("it did not start (a server over HTTP may need /mcp login)".into());
    }
    let found = client.list_tools().await.map_err(|e| e.to_string())?;
    Ok(found
        .into_iter()
        .map(|info| {
            let info = serde_json::to_value(&info).unwrap_or_default();
            let text = |key: &str| info[key].as_str().unwrap_or_default().to_string();
            (text("name"), text("description"))
        })
        .collect())
}

/// The resources of the servers that offer some: listed and read through two tools.
struct McpResources {
    name: &'static str,
    servers: Vec<(String, Arc<McpClient>)>,
}

#[async_trait]
impl Tool for McpResources {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        match self.name {
            "mcp_resources_list" => "List the resources the MCP servers offer.",
            _ => "Read an MCP resource: server and uri as mcp_resources_list shows them.",
        }
    }

    fn parameters_schema(&self) -> Value {
        match self.name {
            "mcp_resources_list" => json!({"type": "object", "properties": {}}),
            _ => json!({"type": "object", "properties": {"server": {"type": "string"}, "uri": {"type": "string"}}, "required": ["server", "uri"]}),
        }
    }

    async fn execute(&self, args: &Value, _: &ExecContext) -> Result<RunResult> {
        let result = if self.name == "mcp_resources_list" {
            let mut lines = Vec::new();
            for (server, client) in &self.servers {
                if let Ok(Some(listed)) = client.list_resources().await {
                    for r in listed["resources"].as_array().into_iter().flatten() {
                        let text = |key: &str| r[key].as_str().unwrap_or_default().to_string();
                        lines.push(format!("{server} · {} · {}", text("uri"), text("name")));
                    }
                }
            }
            Ok(if lines.is_empty() { "no resources".into() } else { lines.join("\n") })
        } else {
            match self.servers.iter().find(|s| Some(s.0.as_str()) == args["server"].as_str()) {
                Some((_, client)) => client.read_resource(args["uri"].as_str().unwrap_or_default()).await.map(|read| {
                    read.iter()
                        .flat_map(|r| r["contents"].as_array().cloned().unwrap_or_default())
                        .map(|c| c["text"].as_str().map_or_else(|| "(binary)".to_string(), str::to_string))
                        .collect::<Vec<_>>()
                        .join("\n")
                }),
                None => Err("no such server".to_string()),
            }
        };
        finished(self.name, args, result)
    }
}

pub(crate) async fn mcp_tools(file: &Path) -> (Vec<Box<dyn Tool>>, Vec<String>) {
    let mut tools: Vec<Box<dyn Tool>> = Vec::new();
    let mut problems = Vec::new();
    let mut resources: Vec<(String, Arc<McpClient>)> = Vec::new();
    let config: McpFile = match std::fs::read_to_string(file) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(config) => config,
            Err(e) => return (tools, vec![format!("mcp.json: {e}")]),
        },
        Err(_) => return (tools, problems),
    };
    let home = file.parent();
    connect(config.servers, home, &mut tools, &mut problems, &mut resources).await;
    if !resources.is_empty() {
        for name in ["mcp_resources_list", "mcp_resource_read"] {
            tools.push(Box::new(McpResources { name, servers: resources.clone() }));
        }
    }
    (tools, problems)
}

/// Starts each enabled server and takes its tools. `home` holds the tokens of `/mcp login`.
async fn connect(
    servers: HashMap<String, McpServer>,
    home: Option<&Path>,
    tools: &mut Vec<Box<dyn Tool>>,
    problems: &mut Vec<String>,
    resources: &mut Vec<(String, Arc<McpClient>)>,
) {
    for (server, settings) in servers.into_iter().filter(|(_, s)| !s.disabled) {
        // Signed in with `/mcp login`: the token is kept beside this file.
        let token = match (&settings.url, home) {
            (Some(address), Some(home)) => crate::mcp::oauth::token(home, &server, address).await,
            _ => None,
        };
        let mut client = match client(settings, token) {
            Ok(client) => client.with_timeout(Duration::from_secs(60)),
            Err(e) => {
                problems.push(format!("MCP server '{server}': {e}"));
                continue;
            }
        };
        if !client.connect().await {
            problems.push(format!("MCP server '{server}' did not start"));
            continue;
        }
        let client = Arc::new(client);
        if client.list_resources().await.is_ok_and(|r| r.is_some()) {
            resources.push((server.clone(), Arc::clone(&client)));
        }
        match client.list_tools().await {
            Ok(found) => tools.extend(found.into_iter().map(|info| {
                let info = serde_json::to_value(&info).unwrap_or_default();
                let remote = info["name"].as_str().unwrap_or_default().to_string();
                let schema = info.get("inputSchema").or_else(|| info.get("input_schema")).cloned();
                Box::new(McpTool {
                    name: format!("mcp__{server}__{remote}"),
                    description: info["description"].as_str().unwrap_or_default().to_string(),
                    schema: schema.unwrap_or_else(|| json!({"type": "object"})),
                    remote,
                    client: Arc::clone(&client),
                }) as Box<dyn Tool>
            })),
            Err(e) => problems.push(format!("MCP server '{server}': {e}")),
        }
    }
}

/// The tools of the MCP servers Agent 365 governs for this agent.
pub(crate) async fn a365_tools(settings: &crate::a365::Settings) -> (Vec<Box<dyn Tool>>, Vec<String>) {
    let (found, mut problems) = crate::a365::tooling::discover(settings).await;
    let servers = found
        .into_iter()
        .filter_map(|s| {
            let server = serde_json::from_value(serde_json::json!({"url": s.url, "headers": s.headers})).ok()?;
            Some((s.name, server))
        })
        .collect();
    let (mut tools, mut resources) = (Vec::new(), Vec::new());
    connect(servers, None, &mut tools, &mut problems, &mut resources).await;
    (tools, problems)
}
