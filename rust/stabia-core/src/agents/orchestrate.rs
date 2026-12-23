//! The `workflow` tool: a job as steps that depend on one another. Steps with nothing to wait for
//! run at the same time, each by a sub-agent of its own type (and so its own model); what a step
//! found is handed to the ones that need it; a step can be checked by a reviewer and done again.

use std::collections::{HashMap, HashSet};

use futures::stream::{FuturesUnordered, StreamExt};

use super::*;

const MOST_STEPS: usize = 30;
const AT_ONCE: usize = 4;
const MOST_AT_ONCE: usize = 8;
const MOST_RETRIES: u64 = 3;
/// Of each earlier step, how much the next one is handed.
const HANDED: usize = 6_000;

struct Step {
    id: String,
    prompt: String,
    kind: String,
    needs: Vec<String>,
    verify: Option<String>,
    isolated: bool,
}

pub(super) fn definition() -> ToolDefinition {
    own_definition(
        WORKFLOW,
        "Run a job made of several steps with sub-agents, and get all their results back. Steps that need \
         nothing run at once; a step reads what the steps in its needs found. Give verify (what must be true \
         of the result) to have a reviewer check it and send it back when it is not. Steps that write files at \
         the same time need isolation=worktree. Use it for work with several parts; use task for one.",
        serde_json::json!({
            "steps": {"type": "array", "items": {"type": "object", "properties": {
                "id": {"type": "string"},
                "prompt": {"type": "string", "description": "everything the sub-agent needs: it sees nothing else but what needs brings"},
                "type": {"type": "string"},
                "needs": {"type": "array", "items": {"type": "string"}},
                "verify": {"type": "string"},
                "isolation": {"type": "string", "enum": ["worktree"]}
            }, "required": ["id", "prompt"]}},
            "parallel": {"type": "integer"},
            "retries": {"type": "integer", "description": "how many times a step that fails its check is done again (1)"}
        }),
        &["steps"],
    )
}

/// The steps, checked as a whole before any runs.
fn parse(arguments: &Value, types: &[AgentType]) -> Result<Vec<Step>, String> {
    let list = arguments["steps"].as_array().filter(|s| !s.is_empty()).ok_or("workflow needs steps")?;
    if list.len() > MOST_STEPS {
        return Err(format!("at most {MOST_STEPS} steps"));
    }
    let mut steps = Vec::new();
    let mut ids = HashSet::new();
    for one in list {
        let text = |key: &str| one[key].as_str().unwrap_or_default().trim().to_string();
        let (id, prompt) = (text("id"), text("prompt"));
        if id.is_empty() || prompt.is_empty() {
            return Err("each step needs an id and a prompt".into());
        }
        if !ids.insert(id.clone()) {
            return Err(format!("two steps are called '{id}'"));
        }
        let kind = Some(text("type")).filter(|k| !k.is_empty()).unwrap_or_else(|| "general".into());
        if !types.iter().any(|t| t.name == kind) {
            return Err(format!("step '{id}': unknown agent type '{kind}'"));
        }
        let needs = one["needs"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let verify = Some(text("verify")).filter(|v| !v.is_empty());
        steps.push(Step { id, prompt, kind, needs, verify, isolated: text("isolation") == "worktree" });
    }
    // Every step must be reachable: a missing or circular need is said now.
    let mut reached: HashSet<&str> = HashSet::new();
    loop {
        let before = reached.len();
        for step in &steps {
            if step.needs.iter().all(|n| reached.contains(n.as_str())) {
                reached.insert(&step.id);
            }
        }
        if reached.len() == before {
            break;
        }
    }
    match steps.iter().find(|s| !reached.contains(s.id.as_str())) {
        Some(step) => Err(format!("step '{}' can never start: its needs are missing or form a circle", step.id)),
        None => Ok(steps),
    }
}

fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}\n[cut]", &text[..at]),
        None => text.to_string(),
    }
}

impl Agent {
    pub(super) async fn workflow(&self, arguments: &Value) -> (bool, String) {
        let steps = match parse(arguments, &self.types) {
            Ok(steps) => steps,
            Err(e) => return (false, e),
        };
        let parallel = arguments["parallel"].as_u64().map_or(AT_ONCE, |n| (n as usize).clamp(1, MOST_AT_ONCE));
        let retries = arguments["retries"].as_u64().unwrap_or(1).min(MOST_RETRIES);
        // By step: whether it succeeded, and what it answered.
        let mut done: HashMap<&str, (bool, String)> = HashMap::new();
        let mut order: Vec<&str> = Vec::new();
        let mut started: HashSet<&str> = HashSet::new();
        let mut running = FuturesUnordered::new();
        loop {
            for step in &steps {
                if started.contains(step.id.as_str()) || !step.needs.iter().all(|n| done.contains_key(n.as_str())) {
                    continue;
                }
                if let Some(broken) = step.needs.iter().find(|n| !done[n.as_str()].0) {
                    started.insert(&step.id);
                    order.push(&step.id);
                    done.insert(&step.id, (false, format!("not run: step '{broken}' failed")));
                    continue;
                }
                if running.len() >= parallel {
                    continue;
                }
                started.insert(&step.id);
                let mut prompt = step.prompt.clone();
                for need in &step.needs {
                    prompt.push_str(&format!("\n\n## What step '{need}' found\n{}", cut(&done[need.as_str()].1, HANDED)));
                }
                self.sink.event(AgentEvent::Notice(format!("workflow: {} starts ({})", step.id, step.kind)));
                running.push(async move { (step, self.step(step, prompt, retries).await) });
            }
            // A skipped step may have freed others: look again before waiting.
            if running.is_empty() {
                if started.len() == steps.len() {
                    break;
                }
                continue;
            }
            let Some((step, result)) = running.next().await else { break };
            let ok = result.is_ok();
            self.sink.event(AgentEvent::Notice(format!("workflow: {} {}", step.id, if ok { "done" } else { "failed" })));
            order.push(&step.id);
            done.insert(&step.id, (ok, result.unwrap_or_else(|e| e)));
        }
        let failed = done.values().filter(|d| !d.0).count();
        let mut report = format!("{} of {} steps succeeded.", done.len() - failed, steps.len());
        let each = (MAX_TOOL_RESULT_CHARS - 1_000) / steps.len();
        for id in order {
            let (ok, text) = &done[id];
            report.push_str(&format!("\n\n## {id}{}\n{}", if *ok { "" } else { " (failed)" }, cut(text, each)));
        }
        (failed == 0, report)
    }

    /// One step: done, checked, and done again while the check says so.
    async fn step(&self, step: &Step, prompt: String, retries: u64) -> Result<String, String> {
        let kind = self.types.iter().find(|t| t.name == step.kind).ok_or("unknown agent type")?;
        let worktree = if step.isolated { Some(self.isolate().await?) } else { None };
        let mut child = self.child(kind, Arc::new(Quiet(Arc::clone(&self.sink))));
        if let Some(worktree) = &worktree {
            self.move_into(&mut child, worktree);
        }
        let mut ask = prompt.clone();
        let mut tried = 0;
        let outcome = loop {
            let answer = match boxed_send(&mut child, ask, CancellationToken::new()).await {
                Ok(result) => result.text,
                Err(e) => break Err(format!("the sub-agent failed: {e}")),
            };
            let Some(wanted) = &step.verify else { break Ok(answer) };
            match self.check(&prompt, wanted, &answer, worktree.as_ref()).await {
                Ok(()) => break Ok(answer),
                Err(why) if tried >= retries => break Err(format!("it did not pass its check: {why}\n\nLast answer:\n{answer}")),
                Err(why) => {
                    tried += 1;
                    self.sink.event(AgentEvent::Notice(format!("workflow: {} sent back ({tried}/{retries})", step.id)));
                    ask = format!("A reviewer did not accept that:\n{why}\nPut it right and report again.");
                }
            }
        };
        let left = match worktree {
            Some(worktree) => worktree.close().await,
            None => String::new(),
        };
        outcome.map(|text| text + &left).map_err(|e| e + &left)
    }

    /// Whether a fresh reviewer, which may look and run, finds `wanted` true of the answer.
    async fn check(&self, task: &str, wanted: &str, answer: &str, worktree: Option<&isolated::Worktree>) -> Result<(), String> {
        let Some(kind) = self.types.iter().find(|t| t.name == "review") else { return Ok(()) };
        let mut reviewer = self.child(kind, Arc::new(Quiet(Arc::clone(&self.sink))));
        if let Some(worktree) = worktree {
            self.move_into(&mut reviewer, worktree);
        }
        let prompt = format!(
            "Check another agent's work. Look for yourself; do not take its word.\n\n## Its task\n{task}\n\n\
             ## What must be true\n{wanted}\n\n## What it reported\n{}\n\n\
             Answer with PASS on the first line, or FAIL followed by what is wrong.",
            cut(answer, HANDED)
        );
        match boxed_send(&mut reviewer, prompt, CancellationToken::new()).await {
            Ok(result) => {
                let said = result.text.trim();
                if said.to_uppercase().starts_with("PASS") {
                    Ok(())
                } else {
                    Err(said.to_string())
                }
            }
            Err(e) => Err(format!("the check could not run: {e}")),
        }
    }
}
