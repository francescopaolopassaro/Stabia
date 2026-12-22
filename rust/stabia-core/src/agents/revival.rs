//! Background sub-agents that had not answered when a conversation was left are started again
//! when it is taken up. What they were is read from the conversation itself.

use serde_json::Value;

use super::{Agent, AgentEvent, TASK};
use crate::llm::{ChatMessage, ChatRole};

#[derive(Debug, Clone)]
pub(super) struct Unfinished {
    /// The number it had, as the conversation names it.
    id: usize,
    arguments: Value,
}

/// The background tasks of the conversation with no word of how they ended.
pub(super) fn unfinished(messages: &[ChatMessage]) -> Vec<Unfinished> {
    let mut found: Vec<Unfinished> = Vec::new();
    for message in messages {
        for call in message.tool_calls.iter().filter(|c| c.name == TASK && c.arguments["background"].as_bool() == Some(true)) {
            let started = messages.iter().find(|m| m.tool_call_id.as_ref() == Some(&call.id));
            let id = started
                .and_then(|m| m.content.split("started in the background as #").nth(1))
                .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
            if let Some(id) = id {
                found.push(Unfinished { id, arguments: call.arguments.clone() });
            }
        }
        if matches!(message.role, ChatRole::User | ChatRole::Tool) {
            // How it ended, or that it was started again, or what `workers` reported.
            found.retain(|job| {
                let id = job.id;
                !message.content.contains(&format!("[background agent #{id} "))
                    && !message.content.lines().any(|line| {
                        line.starts_with(&format!("#{id} ")) && [": finished", ": failed", ": stopped"].iter().any(|end| line.contains(end))
                    })
            });
        }
    }
    found
}

impl Agent {
    /// Starts them again, and says so in the conversation so that it is not done twice.
    pub(super) async fn revive(&mut self) {
        let jobs = std::mem::take(&mut self.unfinished);
        if jobs.is_empty() || !self.delegates || self.jobs.is_none() {
            return;
        }
        let mut said = Vec::new();
        for job in jobs {
            let (ok, answer) = self.run_task(&job.arguments).await;
            let how = if ok { "was started again" } else { "could not be started again" };
            said.push(format!("[background agent #{} {how}: {answer}]", job.id));
        }
        let said = said.join("\n");
        self.sink.event(AgentEvent::Notice(said.clone()));
        self.messages.push(ChatMessage::user(said));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCall;
    use serde_json::json;

    #[test]
    fn background_jobs_left_unanswered_are_found_again() {
        use crate::llm::ChatMessage;
        let call = |id: &str| ToolCall { id: id.into(), name: "task".into(), arguments: json!({"prompt": id, "background": true}) };
        let mut asked = ChatMessage::assistant("");
        asked.tool_calls = vec![call("one"), call("two")];
        let history = vec![
            asked,
            ChatMessage::tool_result("a started in the background as #1: later", "one".to_string()),
            ChatMessage::tool_result("b started in the background as #2: later", "two".to_string()),
            ChatMessage::user("[background agent #1 a (look) has ended]\nfine"),
        ];
        assert_eq!(unfinished(&history).len(), 1);
    }
}
