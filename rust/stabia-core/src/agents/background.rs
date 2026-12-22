//! Sub-agents that work while the conversation goes on.

use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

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
    pub kind: String,
    pub description: String,
    pub state: JobState,
    /// The tools it has called, latest last.
    pub steps: Vec<String>,
    cancel: CancellationToken,
}

/// The jobs of one conversation.
#[derive(Debug, Clone, Default)]
pub struct Jobs(Arc<Mutex<Vec<Job>>>);

impl Jobs {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Job>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn start(&self, kind: &str, description: &str) -> (usize, CancellationToken) {
        let mut jobs = self.lock();
        let id = jobs.len() + 1;
        let cancel = CancellationToken::new();
        jobs.push(Job {
            id,
            kind: kind.into(),
            description: description.into(),
            state: JobState::Running,
            steps: Vec::new(),
            cancel: cancel.clone(),
        });
        (id, cancel)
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
