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
