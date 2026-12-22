//! `/statusline !COMMAND`: the first line a shell command prints, refreshed every few seconds.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;

const EVERY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct StatusCommand {
    asked: Option<Instant>,
    line: Arc<Mutex<String>>,
}

impl StatusCommand {
    pub fn line(&self) -> String {
        self.line.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Runs the command again when its answer is old. It gets `STABIA_CWD`, `STABIA_MODEL` and,
    /// on stdin, the same as JSON.
    pub fn refresh(&mut self, command: &str, folder: &std::path::Path, model: &str) {
        if self.asked.is_some_and(|at| at.elapsed() < EVERY) {
            return;
        }
        self.asked = Some(Instant::now());
        let (program, flags, _) = stabia_core::jobs::builtin_tools::shell_program();
        let said = serde_json::json!({"cwd": folder, "model": model}).to_string();
        let mut process = tokio::process::Command::new(program);
        process
            .args(flags)
            .arg(command)
            .current_dir(folder)
            .env("STABIA_CWD", folder)
            .env("STABIA_MODEL", model)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let line = Arc::clone(&self.line);
        tokio::spawn(async move {
            let run = async {
                let mut child = process.spawn().ok()?;
                if let Some(mut input) = child.stdin.take() {
                    let _ = input.write_all(said.as_bytes()).await;
                }
                child.wait_with_output().await.ok()
            };
            if let Ok(Some(done)) = tokio::time::timeout(EVERY, run).await {
                let text = String::from_utf8_lossy(&done.stdout);
                let first: String = text.lines().next().unwrap_or_default().chars().take(100).collect();
                *line.lock().unwrap_or_else(|e| e.into_inner()) = first;
            }
        });
    }
}
