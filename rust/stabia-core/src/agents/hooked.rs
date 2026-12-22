//! Where the agent meets its hooks.

use super::*;
use crate::agents::hooks::{Decision, Services, Verdict};

/// How many times a `Stop` hook may send the agent back to work.
pub(super) const MOST_STOP_BLOCKS: u32 = 3;
const VERIFIER_TOOLS: [&str; 3] = ["file_read", "glob_search", "grep_search"];

/// Arguments as hooks of Claude Code expect to find them too.
fn with_aliases(arguments: &Value) -> Value {
    let mut input = arguments.clone();
    if let (Some(map), Some(file)) = (input.as_object_mut(), arguments["file"].as_str()) {
        map.entry("file_path").or_insert_with(|| file.into());
    }
    input
}

/// A rewritten input back in our own names.
pub(super) fn from_aliases(tool: &str, mut input: Value) -> Value {
    let Some(map) = input.as_object_mut() else { return input };
    if let Some(path) = map.remove("file_path") {
        map.insert("file".into(), path);
    }
    if let (true, Some(old)) = (tool == "file_replace", map.remove("old_string")) {
        let new = map.remove("new_string").unwrap_or_default();
        // Theirs is the text itself; ours is a pattern.
        let find = regex::escape(old.as_str().unwrap_or_default());
        let replacement = new.as_str().unwrap_or_default().replace('$', "$$");
        map.insert("replacements".into(), serde_json::json!([{"find": find, "replacement": replacement}]));
    }
    input
}

pub(super) fn tool_fields(call: &ToolCall) -> Value {
    serde_json::json!({"tool_name": call.name, "tool_input": with_aliases(&call.arguments), "tool_use_id": call.id,
        "tool": call.name, "arguments": call.arguments})
}

impl Agent {
    fn payload(&self, event: &str, fields: Value) -> Value {
        let mode = match self.policy.edits() {
            EditMode::Plan => "plan",
            EditMode::Auto => "bypassPermissions",
            EditMode::AcceptEdits => "acceptEdits",
            EditMode::AlwaysAsk => "default",
        };
        let mut payload = serde_json::json!({"session_id": self.session, "transcript_path": "",
            "cwd": self.policy.root(), "hook_event_name": event, "event": event, "permission_mode": mode,
            "agent": if self.delegates { "main" } else { &self.name }});
        if let (Some(payload), Some(fields)) = (payload.as_object_mut(), fields.as_object()) {
            payload.extend(fields.clone());
            if let Some(kind) = &self.kind {
                payload.insert("agent_type".into(), kind.clone().into());
            }
        }
        payload
    }

    /// Runs the hooks of an event; what is for the user is shown here.
    pub(super) async fn hook(&self, event: &str, matched: Option<&str>, fields: Value) -> Verdict {
        if !self.hooks.listens(event) {
            return Verdict::default();
        }
        let payload = self.payload(event, fields);
        let verdict = self.hooks.run(event, matched, &payload, self.policy.root(), Some(self)).await;
        for said in &verdict.said {
            self.sink.event(AgentEvent::Notice(said.clone()));
        }
        if let Some(why) = &verdict.halt {
            if let Ok(mut halted) = self.halted.lock() {
                *halted = Some(why.clone());
            }
        }
        verdict
    }

    /// The session is over.
    pub async fn end_session(&self, reason: &str) {
        self.hook("SessionEnd", Some(reason), serde_json::json!({"reason": reason})).await;
    }

    /// Before a prompt is worked on: what the hooks add to it, or why they refuse it.
    pub(super) async fn hooks_before_turn(&mut self, prompt: &str) -> Result<String, String> {
        let mut context = Vec::new();
        if let Some(heard) = self.heard_model.clone().filter(|h| h.model_id() != self.provider.model_id()) {
            let fields = serde_json::json!({"from_model": heard.model_id(), "to_model": self.provider.model_id()});
            let to = self.provider.model_id().to_string();
            let verdict = self.hook("PreModelSwitch", Some(&to), fields.clone()).await;
            if verdict.denies() {
                self.sink.event(AgentEvent::Notice(format!("a hook refused {to}, still on {}: {}", heard.model_id(), verdict.reason)));
                self.provider = heard;
            } else {
                context.extend(self.hook("PostModelSwitch", Some(&to), fields).await.context);
            }
        }
        self.heard_model = Some(Arc::clone(&self.provider));
        if let Some(source) = self.start.take() {
            if let Some(kind) = self.kind.clone() {
                let fields = serde_json::json!({"agent_id": self.name});
                context.extend(self.hook("SubagentStart", Some(&kind), fields).await.context);
            } else if self.delegates {
                context.extend(self.hook("SessionStart", Some(source), serde_json::json!({"source": source})).await.context);
                for file in self.instructions() {
                    let fields = serde_json::json!({"file_path": file, "load_reason": "session_start"});
                    self.hook("InstructionsLoaded", Some("session_start"), fields).await;
                }
            }
        }
        if self.delegates {
            let verdict = self.hook("UserPromptSubmit", None, serde_json::json!({"prompt": prompt})).await;
            if verdict.denies() {
                return Err(verdict.reason);
            }
            if let Some(why) = verdict.halt {
                return Err(why);
            }
            context.extend(verdict.context);
        }
        Ok(context.iter().map(|c| format!("\n\n<hook-context>\n{c}\n</hook-context>")).collect())
    }

    /// The instruction files the system prompt was given.
    fn instructions(&self) -> Vec<String> {
        let system = self.messages.iter().find(|m| m.role == ChatRole::System).map_or("", |m| m.content.as_str());
        system
            .lines()
            .filter_map(|l| l.strip_prefix("# Instructions ")?.split_once('(')?.1.strip_suffix(')'))
            .map(str::to_string)
            .collect()
    }

    /// `TaskCreated` and `TaskCompleted` for what changed in the list; a reason when one refuses.
    pub(super) async fn hooks_on_tasks(&self, call: &ToolCall) -> Option<String> {
        if !self.hooks.listens("TaskCreated") && !self.hooks.listens("TaskCompleted") {
            return None;
        }
        let new: Vec<(String, String)> = call.arguments["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| Some((t["content"].as_str()?.to_string(), t["status"].as_str()?.to_string())))
            .collect();
        let old = self.tasks.lock().map(|t| t.clone()).unwrap_or_default();
        for (at, (task, status)) in new.iter().enumerate() {
            let before = old.iter().find(|o| o.0 == *task);
            let event = match before {
                None => "TaskCreated",
                Some(before) if status == "completed" && before.1 != "completed" => "TaskCompleted",
                Some(_) => continue,
            };
            let verdict = self.hook(event, None, serde_json::json!({"task_id": at + 1, "task_subject": task})).await;
            if verdict.denies() {
                return Some(verdict.reason);
            }
        }
        if let Ok(mut tasks) = self.tasks.lock() {
            *tasks = new;
        }
        None
    }

    fn hook_model(&self, name: &str) -> Result<Arc<dyn LlmProvider>, String> {
        if name.is_empty() {
            return Ok(Arc::clone(&self.provider));
        }
        self.hook_models
            .as_ref()
            .and_then(|models| models(name))
            .ok_or_else(|| format!("its model \"{name}\" is not one of your providers"))
    }
}

#[async_trait::async_trait]
impl Services for Agent {
    async fn model_says(&self, model: &str, prompt: String) -> Result<String, String> {
        let provider = self.hook_model(model)?;
        let answer = provider.chat(&[ChatMessage::user(prompt)], &[], CancellationToken::new()).await;
        answer.map(|a| a.text).map_err(|e| e.to_string())
    }

    async fn agent_says(&self, model: &str, prompt: String) -> Result<String, String> {
        let provider = self.hook_model(model)?;
        let mut tools = ToolRegistry::new(self.policy.root().to_path_buf());
        register_builtins(&mut tools);
        tools.retain(|name| VERIFIER_TOOLS.contains(&name));
        // It only reads, and nobody is asked: what needs asking is refused. It has no hooks.
        let gate = Arc::new(PermissionGate::new(crate::permissions::DenyAll));
        let system = "You check one event for an agent's hook. You may read the project.".to_string();
        let mut verifier = Agent::new(provider, tools, Arc::clone(&self.policy), gate, Arc::new(Silent), system)
            .with_max_turns(20);
        verifier.delegates = false;
        verifier.all_tools = false;
        boxed_send(&mut verifier, prompt, CancellationToken::new()).await.map(|r| r.text).map_err(|e| e.to_string())
    }

    async fn mcp(&self, server: &str, tool: &str, arguments: Value) -> Result<String, String> {
        let name = format!("mcp__{server}__{tool}");
        let job = self.tools.run_approved(&name, &arguments, Vec::new()).await.map_err(|e| e.to_string())?;
        if job.status == ToolStatus::Failed {
            return Err(job.error.or(job.output).unwrap_or_default());
        }
        Ok(job.output.unwrap_or_default())
    }
}

struct Silent;

impl AgentSink for Silent {
    fn event(&self, _: AgentEvent) {}
}

/// Whether the decision asks the user even where nothing would.
pub(super) fn asks(decision: Option<Decision>) -> bool {
    decision == Some(Decision::Ask)
}

/// Said after a result when the call carried arguments the tool does not have, so that a
/// misspelt one is not taken to have worked.
pub(super) fn unknown_arguments(sent: &Value, schema: &Value) -> Option<String> {
    let accepted: Vec<&String> = schema["properties"].as_object()?.keys().collect();
    let unknown: Vec<String> = sent
        .as_object()?
        .keys()
        .filter(|k| !accepted.iter().any(|a| a.eq_ignore_ascii_case(k)) && *k != "action")
        .map(|k| format!("'{k}'"))
        .collect();
    let accepted: Vec<&str> = accepted.iter().map(|a| a.as_str()).collect();
    (!unknown.is_empty() && !accepted.is_empty())
        .then(|| format!("\nUnrecognised arguments were ignored: {}. It accepts: {}.", unknown.join(", "), accepted.join(", ")))
}

fn stamp(file: &std::path::Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(file).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl Agent {
    fn file_of(&self, call: &ToolCall) -> Option<std::path::PathBuf> {
        matches!(call.name.as_str(), "file_read" | "file_write" | "file_replace")
            .then(|| call.arguments["file"].as_str().map(|f| self.policy.root().join(f)))
            .flatten()
    }

    /// Notes what the model has seen of a file, after reading or writing it.
    pub(super) fn remember_file(&self, call: &ToolCall, ok: bool) {
        if let (true, Some(file)) = (ok, self.file_of(call)) {
            if let Some(stamp) = stamp(&file) {
                self.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(file, stamp);
            }
        }
    }

    /// Why a change is refused: someone else wrote the file since the model saw it.
    pub(super) fn changed_since_read(&self, call: &ToolCall) -> Option<String> {
        if call.name == "file_read" {
            return None;
        }
        let file = self.file_of(call)?;
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if *seen.get(&file)? == stamp(&file)? {
            return None;
        }
        // Refused once: after this the model has been told.
        seen.remove(&file);
        Some(format!("{} changed on disk since it was read. Nothing was written: read it again first.", file.display()))
    }
}
