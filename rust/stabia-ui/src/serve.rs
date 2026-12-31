//! `stabia serve`: the agent as a program other programs drive, one JSON object a line.
//!
//! In:  prompt{text} · permission{id, allow} · answer{id, text} · interrupt · clear · quit
//! Out: ready · text · thinking · tool · tool_result · notice · permission{id} · question{id}
//!      · result · error
//! `tool` and `permission` of a write carry `diff`: lines marked -, + or space, with their number.
//!
//! What would need an approval is asked to the program that started this one, which may allow it
//! once: it cannot write lasting rules.

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use stabia_core::agents::extensions::Host;
use stabia_core::agents::{AgentEvent, AgentSink, Inbox, SendOutcome};
use stabia_core::permissions::{Approver, PermissionChoice, PermissionGate, PermissionRequest};

use crate::headless::{build, Headless};

fn say(line: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

#[derive(Default)]
struct Waiting {
    next: AtomicU64,
    replies: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
}

impl Waiting {
    async fn ask(&self, mut line: Value) -> Option<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, answer) = oneshot::channel();
        self.replies.lock().unwrap_or_else(|e| e.into_inner()).insert(id, reply);
        line["id"] = json!(id);
        say(line);
        answer.await.ok()
    }

    fn settle(&self, message: &Value) {
        let waiting = message["id"].as_u64().and_then(|id| self.replies.lock().unwrap_or_else(|e| e.into_inner()).remove(&id));
        match waiting {
            Some(reply) => {
                let _ = reply.send(message.clone());
            }
            None => say(json!({"type": "error", "message": "nothing is waiting for that id"})),
        }
    }

    /// Whoever waits is refused: the turn is over or interrupted.
    fn drop_all(&self) {
        self.replies.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

struct Remote(Arc<Waiting>);

#[async_trait]
impl Approver for Remote {
    async fn ask(&self, request: &PermissionRequest, _offer_trust: bool) -> PermissionChoice {
        let line = json!({"type": "permission", "kind": format!("{:?}", request.kind), "what": request.display, "command": request.subject, "diff": request.preview});
        match self.0.ask(line).await {
            Some(answer) if answer["allow"] == true => PermissionChoice::Once,
            _ => PermissionChoice::Deny,
        }
    }
}

#[async_trait]
impl Host for Remote {
    async fn ask(&self, question: &str, options: &[String]) -> Option<String> {
        let answer = self.0.ask(json!({"type": "question", "question": question, "options": options})).await?;
        answer["text"].as_str().map(str::to_string)
    }
}

struct Events;

impl AgentSink for Events {
    fn event(&self, event: AgentEvent) {
        say(match event {
            AgentEvent::Text(text) => json!({"type": "text", "text": text}),
            AgentEvent::Thinking(text) => json!({"type": "thinking", "text": text}),
            AgentEvent::ToolStarted { id, name, arguments, diff } => {
                json!({"type": "tool", "call": id, "name": name, "arguments": arguments, "diff": diff})
            }
            AgentEvent::ToolFinished { id, name, ok, output } => {
                json!({"type": "tool_result", "call": id, "name": name, "ok": ok, "output": output})
            }
            AgentEvent::Notice(text) => json!({"type": "notice", "text": text}),
            _ => return,
        });
    }
}

pub async fn serve(job: Headless) -> Result<(), String> {
    let waiting = Arc::new(Waiting::default());
    let inbox = Inbox::default();
    let gate = Arc::new(PermissionGate::new(Remote(Arc::clone(&waiting))));
    let agent = build(&job, gate, Arc::new(Events))?
        .with_inbox(Arc::clone(&inbox))
        .with_host(Arc::new(Remote(Arc::clone(&waiting))));
    let model = job.model.clone().unwrap_or_default();
    say(json!({"type": "ready", "version": env!("CARGO_PKG_VERSION"), "model": model, "home": crate::settings::home()}));

    let mut agent = Some(agent);
    let (done, mut finished) = mpsc::unbounded_channel();
    let mut cancel = CancellationToken::new();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut closing = false;
    loop {
        tokio::select! {
            line = lines.next_line(), if !closing => {
                let Some(line) = line.map_err(|e| e.to_string())? else {
                    closing = true;
                    waiting.drop_all();
                    if agent.is_some() { break; }
                    continue;
                };
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    say(json!({"type": "error", "message": "each line is one JSON object"}));
                    continue;
                };
                match message["type"].as_str().unwrap_or_default() {
                    "prompt" => {
                        let text = message["text"].as_str().unwrap_or_default().to_string();
                        match agent.take() {
                            Some(mut running) => {
                                cancel = CancellationToken::new();
                                let (done, token) = (done.clone(), cancel.clone());
                                tokio::spawn(async move {
                                    let result = running.send(text, token).await;
                                    let _ = done.send((running, result));
                                });
                            }
                            // Read at the next step of the running turn.
                            None => inbox.lock().unwrap_or_else(|e| e.into_inner()).push(text),
                        }
                    }
                    "permission" | "answer" => waiting.settle(&message),
                    "interrupt" => {
                        cancel.cancel();
                        waiting.drop_all();
                    }
                    "clear" => match agent.as_mut() {
                        Some(agent) => agent.clear(),
                        None => say(json!({"type": "error", "message": "a turn is running"})),
                    },
                    "quit" => {
                        closing = true;
                        cancel.cancel();
                        waiting.drop_all();
                        if agent.is_some() { break; }
                    }
                    _ => say(json!({"type": "error", "message": "unknown type"})),
                }
            }
            Some((back, result)) = finished.recv() => {
                let usage = back.usage();
                say(match result {
                    Ok(result) => json!({"type": "result", "result": result.text,
                        "completed": result.outcome == SendOutcome::Completed,
                        "input_tokens": usage.prompt_tokens, "output_tokens": usage.completion_tokens,
                        "tokens_per_second": usage.pace.rounded()}),
                    Err(e) => json!({"type": "error", "message": e.to_string()}),
                });
                agent = Some(back);
                waiting.drop_all();
                if closing { break; }
            }
        }
    }
    Ok(())
}
