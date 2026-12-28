//! `stabia -p --input-format stream-json`: another program drives the agent, one JSON object
//! per line, with the line protocol Claude Code's SDK speaks.
//!
//! In: `user` messages, `control_request` (`interrupt`, `set_permission_mode`, `mcp_status`) and
//! `control_response` answers. Out: the events, a `result` per turn and a `control_request`
//! (`can_use_tool`, `ask_user`) for whatever a person would be asked. It ends with stdin.

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use stabia_core::agents::extensions::Host;
use stabia_core::permissions::{Approver, EditMode, PermissionChoice, PermissionGate, PermissionRequest};

use crate::headless::{build, edit_mode, Headless, Printer};

pub(crate) fn emit(line: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// Questions sent to the client and waiting for its answer.
#[derive(Default)]
struct Client {
    next: AtomicUsize,
    asked: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    closed: std::sync::atomic::AtomicBool,
}

impl Client {
    async fn ask(&self, request: Value) -> Value {
        let id = format!("ask-{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let (reply, answer) = oneshot::channel();
        self.asked.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), reply);
        // Nobody left to answer: what was waiting is refused.
        if self.closed.load(Ordering::SeqCst) {
            return Value::Null;
        }
        emit(json!({"type": "control_request", "request_id": id, "request": request}));
        answer.await.unwrap_or(Value::Null)
    }

    fn answered(&self, line: &Value) {
        let response = &line["response"];
        let id = response["request_id"].as_str().unwrap_or_default();
        if let Some(reply) = self.asked.lock().unwrap_or_else(|e| e.into_inner()).remove(id) {
            let inner = if response["response"].is_object() { &response["response"] } else { response };
            let _ = reply.send(inner.clone());
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.asked.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

struct Permissions(Arc<Client>);

#[async_trait]
impl Approver for Permissions {
    async fn ask(&self, request: &PermissionRequest, _: bool) -> PermissionChoice {
        let answer = self
            .0
            .ask(json!({"subtype": "can_use_tool", "tool_name": format!("{:?}", request.kind),
                "input": {"subject": request.subject, "display": request.display, "diff": request.preview}}))
            .await;
        // Once: rules stay the user's own.
        match answer["behavior"].as_str() {
            Some("allow") => PermissionChoice::Once,
            _ => PermissionChoice::Deny,
        }
    }
}

struct Questions(Arc<Client>);

#[async_trait]
impl Host for Questions {
    async fn ask(&self, question: &str, options: &[String]) -> Option<String> {
        let options: Vec<Value> = options.iter().map(|o| json!({"label": o})).collect();
        let answer = self.0.ask(json!({"subtype": "ask_user", "questions": [{"question": question, "options": options}]})).await;
        answer["answers"][0].as_str().map(str::to_string)
    }
}

/// The text of a `user` line: a string, or its text blocks.
fn user_text(line: &Value) -> Option<String> {
    let content = if line["message"]["content"].is_null() { &line["content"] } else { &line["message"]["content"] };
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => Some(
            blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        ),
        _ => None,
    }
}

fn reply(request: &Value, outcome: Result<Value, String>) {
    let id = &request["request_id"];
    let response = match outcome {
        Ok(response) => json!({"subtype": "success", "request_id": id, "response": response}),
        Err(error) => json!({"subtype": "error", "request_id": id, "error": error}),
    };
    emit(json!({"type": "control_response", "response": response}));
}

enum Turn {
    Say(String),
    Mode(Value, EditMode),
}

pub(crate) async fn run(job: Headless) -> Result<bool, String> {
    let client = Arc::new(Client::default());
    let gate = Arc::new(PermissionGate::new(Permissions(Arc::clone(&client))));
    let mut agent = build(&job, gate, Arc::new(Printer(true)))?.with_host(Arc::new(Questions(Arc::clone(&client))));
    emit(json!({"type": "system", "subtype": "init",
        "cwd": std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default(),
        "permissionMode": job.mode.clone().unwrap_or_else(|| "always-ask".into())}));

    let current: Arc<Mutex<CancellationToken>> = Arc::default();
    let (tx, mut turns) = mpsc::unbounded_channel();
    let reader = {
        let (client, current) = (Arc::clone(&client), Arc::clone(&current));
        tokio::spawn(async move {
            let mut lines = BufReader::new(tokio::io::stdin()).lines();
            while let Ok(Some(text)) = lines.next_line().await {
                if text.trim().is_empty() {
                    continue;
                }
                let Ok(line) = serde_json::from_str::<Value>(&text) else {
                    emit(json!({"type": "system", "subtype": "error", "message": "not a JSON object"}));
                    continue;
                };
                match (line["type"].as_str(), line["request"]["subtype"].as_str()) {
                    (Some("control_response"), _) => client.answered(&line),
                    (Some("control_request"), Some("interrupt")) => {
                        current.lock().unwrap_or_else(|e| e.into_inner()).cancel();
                        reply(&line, Ok(Value::Null));
                    }
                    (Some("control_request"), Some("set_permission_mode")) => {
                        let name = match line["request"]["mode"].as_str() {
                            Some("default") => "always-ask",
                            Some("acceptEdits") => "accept-edits",
                            Some("bypassPermissions") => "auto",
                            other => other.unwrap_or_default(),
                        };
                        match edit_mode(Some(name)) {
                            Ok(mode) => drop(tx.send(Turn::Mode(line.clone(), mode))),
                            Err(e) => reply(&line, Err(e)),
                        }
                    }
                    (Some("control_request"), other) => {
                        reply(&line, Err(format!("unknown request '{}'", other.unwrap_or_default())))
                    }
                    _ => match user_text(&line) {
                        Some(said) => drop(tx.send(Turn::Say(said))),
                        None => emit(json!({"type": "system", "subtype": "error", "message": "no user text"})),
                    },
                }
            }
            client.close();
        })
    };

    let mut completed = true;
    while let Some(turn) = turns.recv().await {
        match turn {
            Turn::Mode(line, mode) => {
                agent.policy().set_edits(mode);
                reply(&line, Ok(Value::Null));
            }
            Turn::Say(said) => {
                let cancel = CancellationToken::new();
                *current.lock().unwrap_or_else(|e| e.into_inner()) = cancel.clone();
                let result = agent.send(said, cancel).await;
                let usage = agent.usage();
                completed = result.is_ok();
                let (text, error) = match result {
                    Ok(result) => (result.text, Value::Null),
                    Err(e) => (String::new(), json!(e.to_string())),
                };
                emit(json!({"type": "result", "result": text, "error": error,
                    "input_tokens": usage.prompt_tokens, "output_tokens": usage.completion_tokens,
                    "tokens_per_second": usage.pace.rounded(), "total_cost_usd": usage.cost}));
            }
        }
    }
    let _ = reader.await;
    Ok(completed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn answers_reach_the_question_and_a_closed_client_refuses() {
        let client = Arc::new(Client::default());
        let asking = {
            let client = Arc::clone(&client);
            tokio::spawn(async move { client.ask(json!({})).await })
        };
        while client.asked.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        client.answered(&json!({"response": {"request_id": "ask-1", "response": {"behavior": "allow"}}}));
        assert_eq!(asking.await.unwrap()["behavior"], "allow");
        client.close();
        assert_eq!(client.ask(json!({})).await, Value::Null);
        assert_eq!(user_text(&json!({"message": {"content": [{"type": "text", "text": "a"}, {"text": "b"}]}})).unwrap(), "a\nb");
    }
}
