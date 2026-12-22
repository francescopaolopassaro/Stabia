//! What is running in the foreground can be let go on in the background (Ctrl+B): the turn gets
//! its answer at once and the command or sub-agent finishes on its own.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::{boxed_send, Agent, AgentEvent, AgentType, Followed, Inbox, JobState, Jobs};

/// Stops the sub-agent when the turn that waits for it is dropped, unless it was let go.
struct Guard(Option<CancellationToken>);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(cancel) = self.0.take() {
            cancel.cancel();
        }
    }
}

impl Agent {
    /// Lets the foreground work be moved to the background by notifying `release`.
    pub fn with_release(mut self, release: Arc<Notify>) -> Self {
        self.release = Some(release);
        self
    }

    /// Runs a command so that it can be let go while it runs.
    pub(super) async fn movable_command(&self, args: &Value, release: &Notify) -> (bool, String) {
        let root = self.policy.root();
        let folder = args["working_directory"].as_str().map_or_else(|| root.to_path_buf(), |f| root.join(f));
        let limit = args["timeout_seconds"].as_u64().unwrap_or(120);
        let command = args["command"].as_str().unwrap_or_default();
        self.shells.run_movable(command, root, &folder, std::time::Duration::from_secs(limit), release).await
    }

    /// A foreground sub-agent, listed with the workers so that it can be let go.
    pub(super) async fn movable_task(&self, jobs: Jobs, kind: &AgentType, child: Option<Agent>, name: &str, description: &str, prompt: String, release: &Notify) -> (bool, String) {
        let released = release.notified();
        tokio::pin!(released);
        released.as_mut().enable();

        let mail = Inbox::default();
        let (id, name, cancel) = jobs.start(&kind.name, name, description, Arc::clone(&mail));
        let sink = Arc::new(Followed(Arc::clone(&self.sink), jobs.clone(), id));
        let mut child = child.unwrap_or_else(|| self.child(kind, sink.clone()));
        child.sink = sink;
        child.inbox = mail;
        child.name = name.clone();
        child.lead = Arc::clone(&self.inbox);
        child.team = Some(jobs.clone());

        let let_go = Arc::new(AtomicBool::new(false));
        let (answer, mut waiting) = tokio::sync::oneshot::channel();
        let (inbox, sink, gone) = (Arc::clone(&self.inbox), Arc::clone(&self.sink), Arc::clone(&let_go));
        let (description, worker, stop) = (description.to_string(), name.clone(), cancel.clone());
        tokio::spawn(async move {
            let result = boxed_send(&mut child, prompt, stop).await.map(|r| r.text).map_err(|e| e.to_string());
            let state = match &result {
                Ok(text) => JobState::Finished(text.clone()),
                Err(e) => JobState::Failed(e.clone()),
            };
            let finished = jobs.finish(id, state);
            if !gone.load(Ordering::SeqCst) {
                let _ = answer.send(result);
            } else if finished {
                let said = result.unwrap_or_else(|e| format!("it failed: {e}"));
                let message = format!("[background agent #{id} {worker} ({description}) has ended]\n{said}");
                inbox.lock().unwrap_or_else(|e| e.into_inner()).push(message);
                sink.event(AgentEvent::BackgroundDone { id, description });
            }
        });

        let mut guard = Guard(Some(cancel));
        tokio::select! {
            result = &mut waiting => {
                guard.0 = None;
                match result {
                    Ok(Ok(text)) => (true, text),
                    Ok(Err(e)) => (false, format!("the sub-agent failed: {e}")),
                    Err(_) => (false, "the sub-agent stopped".into()),
                }
            }
            () = &mut released => {
                let_go.store(true, Ordering::SeqCst);
                guard.0 = None;
                (true, format!("{name} started in the background as #{id}: its answer will arrive as a message"))
            }
        }
    }
}
