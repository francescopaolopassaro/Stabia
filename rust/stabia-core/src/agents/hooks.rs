//! Hooks: the user's (and an approved project's) own checks around what the agent does, with the
//! events, the five kinds and the exit codes of Claude Code and Kodinn.
//!
//! `hooks.json`, grouped or flat, with or without a `"hooks"` object around it:
//! ```text
//! {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "..."}]}]}
//! {"PreToolUse": [{"matcher": "shell_execute", "command": "..."}]}
//! ```

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;

use crate::jobs::builtin_tools::shell_program;

/// The events that happen here.
pub const EVENTS: [&str; 24] = [
    "SessionStart", "SessionEnd", "UserPromptSubmit", "UserPromptExpansion", "PreToolUse", "PermissionRequest",
    "PermissionDenied", "PostToolUse", "PostToolUseFailure", "PostToolBatch", "Notification", "MessageDisplay",
    "SubagentStart", "SubagentStop", "TaskCreated", "TaskCompleted", "Stop", "StopFailure", "InstructionsLoaded",
    "ConfigChange", "CwdChanged", "PreCompact", "PostCompact", "PreModelSwitch",
];
/// Heard as well as the above (it happens after the switch).
const ALSO: [&str; 1] = ["PostModelSwitch"];
/// The exit code with which a hook refuses.
const REFUSE: i32 = 2;
const MOST_OUTPUT: usize = 64 * 1024;

/// The names hooks written for Claude Code use for our tools.
const ALIASES: [(&str, &str); 10] = [
    ("shell_execute", "Bash"), ("file_read", "Read"), ("file_write", "Write"), ("file_replace", "Edit"),
    ("file_replace", "MultiEdit"), ("glob_search", "Glob"), ("grep_search", "Grep"), ("http_get", "WebFetch"),
    ("web_search", "WebSearch"), ("todo_write", "TodoWrite"),
];

#[derive(Debug, Clone, Default)]
pub struct Hook {
    pub event: String,
    /// Regular expression on the tool's name (or the source, the agent type…); everything when empty.
    pub matcher: String,
    /// `command`, `http`, `prompt`, `agent` or `mcp_tool`.
    pub kind: String,
    pub command: String,
    shell: String,
    url: String,
    prompt: String,
    model: String,
    server: String,
    tool: String,
    input: Value,
    headers: Vec<(String, String)>,
    allowed_env: Vec<String>,
    timeout: Option<u64>,
    /// `"onFailure": "block"`: a hook that cannot run refuses.
    blocks_on_failure: bool,
    continue_on_block: bool,
    /// From the project's files: no environment variable is given to it.
    pub project: bool,
}

impl Hook {
    /// What it runs, for a list.
    pub fn what(&self) -> String {
        match self.kind.as_str() {
            "command" => self.command.clone(),
            "http" => format!("http {}", self.url),
            "mcp_tool" => format!("mcp {}.{}", self.server, self.tool),
            kind => format!("{kind} {}", self.prompt.chars().take(60).collect::<String>()),
        }
    }

    fn matches(&self, name: &str) -> bool {
        if self.matcher.is_empty() || self.matcher == "*" {
            return true;
        }
        let Ok(pattern) = regex::Regex::new(&format!("^(?:{})$", self.matcher)) else { return false };
        pattern.is_match(name) || ALIASES.iter().any(|(ours, theirs)| *ours == name && pattern.is_match(theirs))
    }

    fn seconds(&self) -> u64 {
        self.timeout.unwrap_or(match (self.kind.as_str(), self.event.as_str()) {
            ("prompt", _) => 30,
            ("agent", _) => 60,
            (_, "UserPromptSubmit") => 30,
            (_, "PreModelSwitch" | "PostModelSwitch" | "ConfigChange" | "MessageDisplay") => 10,
            (_, "SessionEnd") => 2,
            _ => 600,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct Hooks {
    all: Vec<Hook>,
    /// Entries that could not be read.
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

/// What the hooks of one event said, together.
#[derive(Debug, Default)]
pub struct Verdict {
    pub decision: Option<Decision>,
    pub reason: String,
    /// The tool's arguments, rewritten.
    pub input: Option<Value>,
    /// For the model to read.
    pub context: Vec<String>,
    /// For the user to read.
    pub said: Vec<String>,
    /// `"continue": false`: the turn ends.
    pub halt: Option<String>,
}

impl Verdict {
    pub fn denies(&self) -> bool {
        self.decision == Some(Decision::Deny)
    }

    fn decide(&mut self, decision: Decision, reason: String) {
        if self.decision.is_none_or(|d| decision > d) {
            self.decision = Some(decision);
            self.reason = reason;
        }
    }

    pub(crate) fn merge(&mut self, other: Verdict) {
        if let Some(decision) = other.decision {
            self.decide(decision, other.reason);
        }
        self.input = other.input.or(self.input.take());
        self.context.extend(other.context);
        self.said.extend(other.said);
        self.halt = self.halt.take().or(other.halt);
    }
}

/// What a hook may need from the agent that fires it.
#[async_trait]
pub(crate) trait Services: Sync {
    /// The answer of a model (the session's when `model` is empty).
    async fn model_says(&self, model: &str, prompt: String) -> Result<String, String>;
    /// The same from an agent that can read the project.
    async fn agent_says(&self, model: &str, prompt: String) -> Result<String, String>;
    async fn mcp(&self, server: &str, tool: &str, arguments: Value) -> Result<String, String>;
}

const ANSWER_SHAPE: &str = "Answer with one JSON object and nothing else: {\"ok\": true} to allow, or \
    {\"ok\": false, \"reason\": \"why\"} to stop it.";

fn text(of: &Value, key: &str) -> String {
    of[key].as_str().unwrap_or_default().to_string()
}

fn read(event: &str, matcher: &str, entry: &Value) -> Result<Hook, String> {
    // The flat form has no type: a command.
    let kind = entry["type"].as_str().unwrap_or("command").to_string();
    let hook = Hook {
        event: event.to_string(),
        matcher: matcher.to_string(),
        command: text(entry, "command"),
        shell: text(entry, "shell"),
        url: text(entry, "url"),
        prompt: text(entry, "prompt"),
        model: text(entry, "model"),
        server: text(entry, "server"),
        tool: text(entry, "tool"),
        input: entry["input"].clone(),
        headers: entry["headers"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect(),
        allowed_env: entry["allowedEnvVars"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        timeout: entry["timeout"].as_u64().filter(|s| *s > 0),
        blocks_on_failure: entry["onFailure"] == "block",
        continue_on_block: entry["continueOnBlock"] == true,
        project: false,
        kind,
    };
    let missing = match hook.kind.as_str() {
        "command" if hook.command.trim().is_empty() => Some("a command hook needs a \"command\""),
        "http" if hook.url.is_empty() => Some("an http hook needs a \"url\""),
        "prompt" | "agent" if hook.prompt.is_empty() => Some("it needs a \"prompt\""),
        "mcp_tool" if hook.server.is_empty() || hook.tool.is_empty() => Some("it needs a \"server\" and a \"tool\""),
        "command" | "http" | "prompt" | "agent" | "mcp_tool" => None,
        _ => Some("unknown type"),
    };
    missing.map_or(Ok(hook), |why| Err(format!("{event}: {why}")))
}

impl Hooks {
    pub fn parse(file: &str) -> Result<Self, String> {
        let mut block: Value = serde_json::from_str(file).map_err(|e| e.to_string())?;
        if block["hooks"].is_object() {
            block = block["hooks"].take();
        }
        let events = block.as_object().ok_or("it must be an object of event names")?;
        let mut hooks = Self::default();
        for (event, list) in events {
            if !EVENTS.contains(&event.as_str()) && !ALSO.contains(&event.as_str()) {
                hooks.problems.push(format!("{event}: not an event that happens here"));
                continue;
            }
            for group in list.as_array().into_iter().flatten() {
                let matcher = group["matcher"].as_str().unwrap_or_default();
                if !matcher.is_empty() && matcher != "*" && regex::Regex::new(matcher).is_err() {
                    hooks.problems.push(format!("{event}: \"{matcher}\" is not a valid pattern"));
                    continue;
                }
                let inner = group["hooks"].as_array().map_or_else(|| vec![group], |l| l.iter().collect());
                for entry in inner {
                    match read(event, matcher, entry) {
                        Ok(hook) => hooks.all.push(hook),
                        Err(why) => hooks.problems.push(why),
                    }
                }
            }
        }
        Ok(hooks)
    }

    /// `name` in `folder`; nothing when there is no such file.
    pub fn load_file(folder: &Path, name: &str) -> Result<Self, String> {
        match std::fs::read_to_string(folder.join(name)) {
            Ok(text) => Self::parse(&text).map_err(|e| format!("{name}: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{name}: {e}")),
        }
    }

    pub fn load(home: &Path) -> Result<Self, String> {
        Self::load_file(home, "hooks.json")
    }

    /// The hooks of another file, run after these.
    pub fn extend(&mut self, more: Hooks) {
        self.all.extend(more.all);
        self.problems.extend(more.problems);
    }

    /// These came from the project, not from the user.
    pub fn of_the_project(mut self) -> Self {
        self.all.iter_mut().for_each(|h| h.project = true);
        self
    }

    pub fn all(&self) -> &[Hook] {
        &self.all
    }

    pub fn listens(&self, event: &str) -> bool {
        self.all.iter().any(|h| h.event == event)
    }

    /// Fires an event nobody waits for, from outside a turn: command and HTTP hooks only.
    pub fn notify(self, event: &'static str, matched: Option<String>, fields: Value, folder: std::path::PathBuf) {
        if !self.listens(event) {
            return;
        }
        let mut payload = json!({"cwd": folder, "hook_event_name": event, "event": event});
        if let (Some(payload), Some(fields)) = (payload.as_object_mut(), fields.as_object()) {
            payload.extend(fields.clone());
        }
        tokio::spawn(async move {
            for said in self.run(event, matched.as_deref(), &payload, &folder, None).await.said {
                tracing::warn!("{said}");
            }
        });
    }

    /// Runs the hooks of `event` that match, together, and puts what they said in one verdict.
    pub(crate) async fn run(
        &self,
        event: &str,
        matched: Option<&str>,
        payload: &Value,
        folder: &Path,
        services: Option<&dyn Services>,
    ) -> Verdict {
        let chosen = self.all.iter().filter(|h| h.event == event && matched.is_none_or(|m| h.matches(m)));
        let replies = futures::future::join_all(chosen.map(|hook| async move {
            let answered = tokio::time::timeout(Duration::from_secs(hook.seconds()), one(hook, payload, folder, services))
                .await
                .unwrap_or_else(|_| Err(format!("timed out after {} s", hook.seconds())));
            answered.unwrap_or_else(|why| {
                let mut verdict = Verdict::default();
                if hook.blocks_on_failure {
                    verdict.decide(Decision::Deny, format!("the hook '{}' failed: {why}", hook.what()));
                } else {
                    verdict.said.push(format!("hook '{}' failed: {why}", hook.what()));
                }
                verdict
            })
        }))
        .await;
        replies.into_iter().fold(Verdict::default(), |mut all, one| {
            all.merge(one);
            all
        })
    }
}

async fn one(hook: &Hook, payload: &Value, folder: &Path, services: Option<&dyn Services>) -> Result<Verdict, String> {
    let need = || services.ok_or_else(|| format!("a {} hook cannot run here", hook.kind));
    let question = || {
        let input = payload.to_string();
        let prompt = if hook.prompt.contains("$ARGUMENTS") {
            hook.prompt.replace("$ARGUMENTS", &input)
        } else {
            format!("{}\n\n{input}", hook.prompt)
        };
        format!("You check one event for an agent's hook.\n{prompt}\n\n{ANSWER_SHAPE}")
    };
    match hook.kind.as_str() {
        "command" => command(hook, payload, folder).await,
        "http" => http(hook, payload).await,
        "prompt" => judged(hook, &need()?.model_says(&hook.model, question()).await?, hook.continue_on_block),
        "agent" => judged(hook, &need()?.agent_says(&hook.model, question()).await?, true),
        _ => {
            let arguments = if hook.input.is_object() { filled(&hook.input, payload) } else { json!({}) };
            let answer = need()?.mcp(&hook.server, &hook.tool, arguments).await?;
            read_reply(hook, &answer)
        }
    }
}

/// `${a.b}` in the strings of `input` replaced by that field of the event.
fn filled(input: &Value, payload: &Value) -> Value {
    match input {
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), filled(v, payload))).collect::<Map<_, _>>()),
        Value::Array(list) => Value::Array(list.iter().map(|v| filled(v, payload)).collect()),
        Value::String(text) => {
            let pattern = regex::Regex::new(r"\$\{([^}]+)\}").expect("a fixed pattern");
            let said = pattern.replace_all(text, |found: &regex::Captures| {
                match found[1].split('.').fold(payload, |at, part| &at[part]) {
                    Value::Null => String::new(),
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                }
            });
            Value::String(said.into_owned())
        }
        other => other.clone(),
    }
}

async fn command(hook: &Hook, payload: &Value, folder: &Path) -> Result<Verdict, String> {
    let mut run = if hook.shell == "powershell" {
        let mut run = tokio::process::Command::new(if cfg!(windows) { "powershell.exe" } else { "pwsh" });
        run.args(["-NoProfile", "-NonInteractive", "-Command"]);
        run
    } else {
        let (shell, flags, _) = shell_program();
        let mut run = tokio::process::Command::new(shell);
        run.args(flags);
        run
    };
    let mut child = run
        .arg(&hook.command)
        .current_dir(folder)
        .env("STABIA_PROJECT_DIR", folder)
        .env("CLAUDE_PROJECT_DIR", folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        // A hook that reads nothing closes the pipe: not an error.
        let _ = stdin.write_all(payload.to_string().as_bytes()).await;
    }
    let done = child.wait_with_output().await.map_err(|e| e.to_string())?;
    let cut = |bytes: &[u8]| String::from_utf8_lossy(&bytes[..bytes.len().min(MOST_OUTPUT)]).trim().to_string();
    let (out, err) = (cut(&done.stdout), cut(&done.stderr));
    match done.status.code() {
        Some(0) => read_reply(hook, &out),
        Some(REFUSE) => {
            let mut verdict = Verdict::default();
            verdict.decide(Decision::Deny, if err.is_empty() { format!("blocked by the hook '{}'", hook.what()) } else { err });
            Ok(verdict)
        }
        code => Err(format!("exited with {}: {err}", code.unwrap_or(-1))),
    }
}

async fn http(hook: &Hook, payload: &Value) -> Result<Verdict, String> {
    let client = reqwest::Client::new();
    let mut request = client.post(&hook.url).json(payload);
    let variable = regex::Regex::new(r"\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?").expect("a fixed pattern");
    for (name, value) in &hook.headers {
        let expanded = variable.replace_all(value, |found: &regex::Captures| {
            let name = &found[1];
            let allowed = !hook.project && hook.allowed_env.iter().any(|a| a == name);
            allowed.then(|| std::env::var(name).ok()).flatten().unwrap_or_default()
        });
        request = request.header(name.as_str(), expanded.as_ref());
    }
    let response = request.send().await.map_err(|e| format!("could not reach {}: {e}", hook.url))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{} answered {}", hook.url, status.as_u16()));
    }
    let body = response.text().await.map_err(|e| e.to_string())?;
    if !body.trim().is_empty() && !body.trim_start().starts_with('{') {
        return Err(format!("{} answered text that is not JSON", hook.url));
    }
    read_reply(hook, body.trim())
}

/// What a hook that ran well printed: a JSON object with its decision, or plain words.
fn read_reply(hook: &Hook, out: &str) -> Result<Verdict, String> {
    let mut verdict = Verdict::default();
    if !out.starts_with('{') {
        // Where plain output is meant for the model.
        if !out.is_empty() && matches!(hook.event.as_str(), "UserPromptSubmit" | "SessionStart" | "PostModelSwitch") {
            verdict.context.push(out.to_string());
        }
        return Ok(verdict);
    }
    let reply: Value = serde_json::from_str(out).map_err(|e| format!("its output is not valid JSON: {e}"))?;
    let own = &reply["hookSpecificOutput"];
    let decision = [&own["permissionDecision"], &own["decision"]["behavior"], &reply["decision"]]
        .into_iter()
        .find_map(Value::as_str);
    let reason = [&own["permissionDecisionReason"], &own["decision"]["message"], &reply["reason"]]
        .into_iter()
        .find_map(Value::as_str)
        .unwrap_or_default()
        .to_string();
    match decision {
        Some("deny" | "block") => verdict.decide(Decision::Deny, reason),
        Some("ask") => verdict.decide(Decision::Ask, reason),
        Some("allow" | "approve") => verdict.decide(Decision::Allow, reason),
        _ => {}
    }
    verdict.input = [&own["updatedInput"], &own["decision"]["updatedInput"]].into_iter().find(|v| v.is_object()).cloned();
    if let Some(context) = own["additionalContext"].as_str().filter(|c| !c.is_empty()) {
        verdict.context.push(context.to_string());
    }
    if let Some(message) = reply["systemMessage"].as_str().filter(|m| !m.is_empty()) {
        verdict.said.push(message.to_string());
    }
    if reply["continue"] == false {
        verdict.halt = Some(reply["stopReason"].as_str().unwrap_or("stopped by a hook").to_string());
    }
    Ok(verdict)
}

/// A model's `{"ok": …}`.
fn judged(hook: &Hook, answer: &str, carry_on: bool) -> Result<Verdict, String> {
    let object = answer
        .rmatch_indices('{')
        .find_map(|(at, _)| serde_json::Deserializer::from_str(&answer[at..]).into_iter::<Value>().next()?.ok().filter(|v| v["ok"].is_boolean()))
        .ok_or_else(|| format!("the model did not answer with {{\"ok\": …}}: {}", answer.chars().take(200).collect::<String>()))?;
    let mut verdict = Verdict::default();
    if object["ok"] == true || hook.event == "PermissionRequest" {
        return Ok(verdict);
    }
    let reason = object["reason"].as_str().unwrap_or("the hook's model said no").to_string();
    if !carry_on && matches!(hook.event.as_str(), "PreToolUse" | "PostToolUse" | "UserPromptSubmit") {
        verdict.halt = Some(reason.clone());
    }
    verdict.decide(Decision::Deny, reason);
    Ok(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn said(file: &str, event: &str, matched: Option<&str>) -> Verdict {
        let hooks = Hooks::parse(file).unwrap();
        hooks.run(event, matched, &json!({"tool_name": "shell_execute"}), Path::new("."), None).await
    }

    #[test]
    fn both_forms_are_read_and_mistakes_are_named() {
        let grouped = r#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "x"},
            {"type": "http"}]}], "Nope": []}}"#;
        let hooks = Hooks::parse(grouped).unwrap();
        assert_eq!(hooks.all().len(), 1);
        assert_eq!(hooks.problems.len(), 2);
        assert!(hooks.all()[0].matches("shell_execute") && !hooks.all()[0].matches("file_read"));
        let flat = Hooks::parse(r#"{"Stop": [{"matcher": "", "command": "x"}]}"#).unwrap();
        assert!(flat.listens("Stop"));
    }

    #[tokio::test]
    async fn exit_codes_and_answers_are_understood() {
        let refused = said(r#"{"PreToolUse": [{"command": "echo no >&2; exit 2"}]}"#, "PreToolUse", Some("shell_execute")).await;
        assert_eq!((refused.decision, refused.reason.as_str()), (Some(Decision::Deny), "no"));
        let json = r#"{"PreToolUse": [{"command": "echo '{\"hookSpecificOutput\":{\"permissionDecision\":\"allow\",\"additionalContext\":\"mind\"}}'"}]}"#;
        let allowed = said(json, "PreToolUse", None).await;
        assert_eq!((allowed.decision, allowed.context), (Some(Decision::Allow), vec!["mind".to_string()]));
        let plain = said(r#"{"SessionStart": [{"command": "echo hello"}]}"#, "SessionStart", Some("startup")).await;
        assert_eq!(plain.context, ["hello"]);
        let failed = said(r#"{"Stop": [{"command": "exit 1", "onFailure": "block"}]}"#, "Stop", None).await;
        assert!(failed.denies());
        let hook = read("Stop", "", &json!({"type": "prompt", "prompt": "p"})).unwrap();
        assert!(judged(&hook, r#"thinking {"ok": false, "reason": "not done"}"#, true).unwrap().denies());
    }
}
