//! Sub-agents that work while the conversation goes on.

use std::sync::{Arc, Mutex};

use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::Inbox;

/// How many jobs work at once; the rest of a swarm waits its turn.
const AT_ONCE: usize = 8;
/// How much of what a job did is kept.
const STEPS_KEPT: usize = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    Running,
    Finished(String),
    Failed(String),
    Stopped,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: usize,
    /// What the others call it.
    pub name: String,
    /// Messages left for it while it works.
    inbox: Inbox,
    pub kind: String,
    pub description: String,
    pub state: JobState,
    /// The tools it has called, latest last.
    pub steps: Vec<String>,
    cancel: CancellationToken,
}

/// The jobs of one conversation.
#[derive(Debug, Clone)]
pub struct Jobs(Arc<Mutex<Vec<Job>>>, Arc<Semaphore>);

impl Default for Jobs {
    fn default() -> Self {
        Self(Arc::default(), Arc::new(Semaphore::new(AT_ONCE)))
    }
}

impl Jobs {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Job>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn places(&self) -> Arc<Semaphore> {
        Arc::clone(&self.1)
    }

    /// Leaves a message for the running job of that name, or for every one with `*`.
    pub(crate) fn send(&self, from: &str, to: &str, message: &str) -> usize {
        let jobs = self.lock();
        let wanted = jobs.iter().filter(|j| {
            j.state == JobState::Running && j.name != from && (to == "*" || j.name.eq_ignore_ascii_case(to))
        });
        wanted
            .map(|j| {
                j.inbox.lock().unwrap_or_else(|e| e.into_inner()).push(format!("[message from {from}]\n{message}"));
            })
            .count()
    }

    pub(crate) fn start(&self, kind: &str, name: &str, description: &str, inbox: Inbox) -> (usize, String, CancellationToken) {
        let mut jobs = self.lock();
        let id = jobs.len() + 1;
        let cancel = CancellationToken::new();
        let name = match name.trim() {
            "" => format!("{kind}-{id}"),
            "lead" | "*" => format!("worker-{id}"),
            wanted if jobs.iter().any(|j| j.name.eq_ignore_ascii_case(wanted) && j.state == JobState::Running) => {
                format!("{wanted}-{id}")
            }
            wanted => wanted.to_string(),
        };
        jobs.push(Job {
            id,
            name: name.clone(),
            inbox,
            kind: kind.into(),
            description: description.into(),
            state: JobState::Running,
            steps: Vec::new(),
            cancel: cancel.clone(),
        });
        (id, name, cancel)
    }

    pub(crate) fn step(&self, id: usize, step: String) {
        if let Some(job) = self.lock().get_mut(id - 1) {
            job.steps.push(step);
            if job.steps.len() > STEPS_KEPT {
                job.steps.remove(0);
            }
        }
    }

    /// Records the end; a job already stopped stays stopped.
    pub(crate) fn finish(&self, id: usize, state: JobState) -> bool {
        match self.lock().get_mut(id - 1) {
            Some(job) if job.state == JobState::Running => {
                job.state = state;
                true
            }
            _ => false,
        }
    }

    pub fn list(&self) -> Vec<Job> {
        self.lock().clone()
    }

    /// The jobs named by `who` (ids or names; empty: all).
    fn picked(&self, who: &[String]) -> Vec<Job> {
        let all = self.list();
        if who.is_empty() {
            return all;
        }
        all.into_iter().filter(|j| who.iter().any(|w| j.name.eq_ignore_ascii_case(w) || j.id.to_string() == *w)).collect()
    }

    /// The `workers` tool: list, result, wait (for all of them, or with any=true the first), stop.
    pub(crate) async fn tool(&self, args: &serde_json::Value) -> Result<String, String> {
        let text = |v: &serde_json::Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
        let who: Vec<String> = match &args["who"] {
            serde_json::Value::Array(all) => all.iter().map(text).collect(),
            serde_json::Value::Null => Vec::new(),
            one => text(one).split([',', ' ']).filter(|s| !s.is_empty()).map(str::to_string).collect(),
        };
        let action = args["action"].as_str().unwrap_or("list");
        if !who.is_empty() && self.picked(&who).is_empty() {
            return Err("no such worker: action=list shows them".into());
        }
        if action == "stop" {
            let stopped = self.picked(&who).iter().filter(|j| !who.is_empty() && self.stop(j.id)).count();
            return Ok(format!("{stopped} stopped"));
        }
        if action == "wait" {
            let most = args["seconds"].as_u64().unwrap_or(300).clamp(1, 600);
            let any = args["any"].as_bool() == Some(true);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(most);
            loop {
                let jobs = self.picked(&who);
                let done = jobs.iter().filter(|j| j.state != JobState::Running).count();
                if done == jobs.len() || (any && done > 0) || std::time::Instant::now() >= until {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        }
        let full = action != "list";
        let lines: Vec<String> = self
            .picked(&who)
            .iter()
            .map(|j| {
                let head = format!("#{} {} ({}) {}", j.id, j.name, j.kind, j.description);
                match &j.state {
                    JobState::Running => format!("{head}: still working"),
                    JobState::Finished(answer) if full => format!("{head}: finished\n{answer}"),
                    JobState::Finished(_) => format!("{head}: finished"),
                    JobState::Failed(why) => format!("{head}: failed: {why}"),
                    _ => format!("{head}: stopped"),
                }
            })
            .collect();
        Ok(if lines.is_empty() { "no workers".into() } else { lines.join("\n\n") })
    }

    pub fn running(&self) -> usize {
        self.lock().iter().filter(|j| j.state == JobState::Running).count()
    }

    pub fn stop(&self, id: usize) -> bool {
        let stopped = id > 0
            && self.lock().get(id - 1).is_some_and(|job| {
                job.cancel.cancel();
                job.state == JobState::Running
            });
        stopped && self.finish(id, JobState::Stopped)
    }

    pub fn stop_all(&self) {
        for id in 1..=self.lock().len() {
            self.stop(id);
        }
    }
}

#[cfg(test)]
mod tool_tests {
    use super::*;

    #[tokio::test]
    async fn results_of_several_workers_are_waited_for_and_gathered() {
        let jobs = Jobs::default();
        let (first, _, _) = jobs.start("explore", "ada", "read", Default::default());
        let (second, _, _) = jobs.start("review", "bob", "check", Default::default());
        let ask = serde_json::json!({"action": "wait", "who": ["ada", "bob"], "seconds": 30});
        let others = jobs.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            others.finish(first, JobState::Finished("found A".into()));
            others.finish(second, JobState::Failed("broke".into()));
        });
        let said = jobs.tool(&ask).await.unwrap();
        assert!(said.contains("found A") && said.contains("failed: broke"), "{said}");
        assert!(jobs.tool(&serde_json::json!({"action": "result", "who": "nobody"})).await.is_err());
    }
}
