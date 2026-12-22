/// Process runner — executes shell commands with timeout, output capture, and spillover.
/// Equivalent to C# `ProcessRunner` from KodinnCli.Core.Execution (~700 lines).

use std::collections::HashMap;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::anyhow;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::exec_context::ExecContext;

/// How much of each stream travels inline before the rest goes to a file.
pub const MAX_CAPTURED_CHARS: usize = 8192;

/// Result of running a shell command, matching C# `ProcessResult`.
#[derive(Debug)]
pub struct ProcessResult {
    /// The process's exit code (-1 on error or killed).
    pub exit_code: i32,
    /// Whether it timed out rather than exiting normally.
    pub timed_out: bool,
    /// Last MAX_CAPTURED_CHARS of stdout (may be elided if longer).
    pub stdout: String,
    /// Last MAX_CAPTURED_CHARS of stderr (may be elided if longer).
    pub stderr: String,
    /// Full stdout written to spill directory, if overflowed.
    pub stdout_spill: Option<PathBuf>,
    /// Full stderr written to spill directory, if overflowed.
    pub stderr_spill: Option<PathBuf>,
}

impl ProcessResult {
    /// Build an ExecutedJob suitable as the return value for ShellExecute tool.
    pub fn into_executed_job(&self, tool_name: &str, input: &str) -> crate::jobs::tool::ExecutedJob {
        let mut job = crate::jobs::tool::ExecutedJob::pending(tool_name, input);
        let output = format!(
            "ExitCode: {}\n---stdout---\n{}\n---stderr---\n{}",
            self.exit_code,
            self.stdout,
            self.stderr,
        );
        job.mark_success(output);
        if self.timed_out {
            job.error = Some("Command timed out".to_string());
            job.status = crate::jobs::tool::ToolStatus::Failed;
        }
        // Append spill info if available
        if let Some(spill_path) = &self.stdout_spill {
            job.output = Some(format!(
                "{}\nFull stdout in {}",
                job.output.as_deref().unwrap_or(""),
                spill_path.display()
            ));
        }
        if let Some(spill_path) = &self.stderr_spill {
            job.output = Some(format!(
                "{}\nFull stderr in {}",
                job.output.as_deref().unwrap_or(""),
                spill_path.display()
            ));
        }
        job
    }
}

/// Keeps the end of a stream in memory and, once it overflows, the whole of it in a file.
struct StreamCapture {
    name: &'static str,
    max_bytes: usize,
    spill_dir: Option<PathBuf>,
    tail: Vec<u8>,
    spill: Option<(PathBuf, tokio::fs::File)>,
    total: u64,
}

impl StreamCapture {
    fn new(name: &'static str, max_bytes: usize, spill_dir: Option<PathBuf>) -> Self {
        Self {
            name,
            max_bytes,
            spill_dir,
            tail: Vec::new(),
            spill: None,
            total: 0,
        }
    }

    async fn push(&mut self, bytes: &[u8]) {
        let first_overflow = self.total as usize <= self.max_bytes
            && self.total as usize + bytes.len() > self.max_bytes;
        self.total += bytes.len() as u64;
        if first_overflow {
            if let Some(dir) = &self.spill_dir {
                let path = dir.join(format!("{}-{}.spill", self.name, uuid::Uuid::new_v4()));
                if let Ok(mut file) = tokio::fs::File::create(&path).await {
                    // Nothing has been dropped from the tail yet.
                    if file.write_all(&self.tail).await.is_ok() {
                        self.spill = Some((path, file));
                    }
                }
            }
        }
        if let Some((_, file)) = &mut self.spill {
            let _ = file.write_all(bytes).await;
        }
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > self.max_bytes {
            self.tail.drain(..self.tail.len() - self.max_bytes);
        }
    }

    async fn read_from<R: AsyncRead + Unpin>(&mut self, mut stream: R) {
        let mut chunk = [0u8; 8192];
        while let Ok(n @ 1..) = stream.read(&mut chunk).await {
            self.push(&chunk[..n]).await;
        }
        if let Some((_, file)) = &mut self.spill {
            let _ = file.flush().await;
        }
    }

    fn text(&self) -> String {
        if self.total as usize <= self.max_bytes {
            return String::from_utf8_lossy(&self.tail).into_owned();
        }
        // The cut may fall inside a character.
        let start = self
            .tail
            .iter()
            .position(|b| b & 0xC0 != 0x80)
            .unwrap_or(0);
        let location = match &self.spill {
            Some((path, _)) => format!("full output in {}", path.display()),
            None => "no file could be written".to_string(),
        };
        format!(
            "[... earlier output elided; showing the last {} bytes of {}, {location} ...]\n{}",
            self.tail.len() - start,
            self.total,
            String::from_utf8_lossy(&self.tail[start..])
        )
    }

    fn spill_path(&self) -> Option<PathBuf> {
        self.spill.as_ref().map(|(path, _)| path.clone())
    }
}

/// Merge base env vars with override vars.
pub(crate) fn merge_env(base: &HashMap<String, String>, override_map: &HashMap<String, String>) -> HashMap<String, String> {
    let mut merged = base.clone();
    merged.extend(override_map.iter().map(|(k, v)| (k.clone(), v.clone())));
    merged
}

/// Configuration for running a single shell command.
#[derive(Debug)]
pub struct RunSpec {
    /// Command executable name.
    pub program: String,
    /// Arguments passed to the command.
    pub arguments: Vec<String>,
    /// Working directory for the command (overrides context default).
    pub work_dir: Option<PathBuf>,
    /// Additional environment variables.
    pub env_vars: HashMap<String, String>,
    /// Maximum duration before killing (None = no limit).
    pub timeout: Option<Duration>,
}

/// Execute a shell command with full process management.
pub async fn run_command(spec: &RunSpec, ctx: &ExecContext) -> anyhow::Result<ProcessResult> {
    execute_shell(
        &spec.program,
        &spec.arguments,
        spec,
        ctx,
    ).await
}

/// Execute a shell command with proper async task joining and timeout support.
pub async fn execute_shell(
    program: &str,
    args: &[String],
    spec: &RunSpec,
    ctx: &ExecContext,
) -> anyhow::Result<ProcessResult> {
    let timeout_duration: Option<Duration> = spec.timeout.or(ctx.timeout);
    let spawn_dir = spec.work_dir.as_ref().unwrap_or(&ctx.work_dir);

    let mut cmd = Command::new(program);
    cmd.kill_on_drop(true);
    cmd.current_dir(spawn_dir);
    cmd.args(args);
    cmd.stdin(std::process::Stdio::null()); // Close stdin
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    let all_envs = merge_env(&ctx.env_vars, &spec.env_vars);
    for (k, v) in &all_envs {
        cmd.env(k, v);
    }

    tracing::debug!(
        "Running: {} {:?} in {:?}",
        program,
        args,
        spawn_dir
    );

    let mut child = cmd.spawn().map_err(|e| {
        anyhow!("Failed to spawn '{}': {}", program, e)
    })?;

    let stdout = child.stdout.take().ok_or_else(|| anyhow!("No stdout"))?;
    let stderr = child.stderr.take().ok_or_else(|| anyhow!("No stderr"))?;
    let mut out = StreamCapture::new("stdout", MAX_CAPTURED_CHARS, ctx.output_dir.clone());
    let mut err = StreamCapture::new("stderr", MAX_CAPTURED_CHARS, ctx.output_dir.clone());

    let finished = {
        let run = async {
            tokio::join!(out.read_from(stdout), err.read_from(stderr));
            child.wait().await
        };
        match timeout_duration {
            Some(limit) => tokio::time::timeout(limit, run).await.ok(),
            None => Some(run.await),
        }
    };
    let (exit_code, timed_out) = match finished {
        Some(status) => (status?.code().unwrap_or(-1), false),
        None => {
            // Kills the direct child only.
            let _ = child.kill().await;
            (-1, true)
        }
    };

    Ok(ProcessResult {
        exit_code,
        timed_out,
        stdout: out.text(),
        stderr: err.text(),
        stdout_spill: out.spill_path(),
        stderr_spill: err.spill_path(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn overflow_keeps_the_end_and_spills_the_whole() {
        let dir = std::env::temp_dir().join(format!("stabia-spill-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut capture = StreamCapture::new("t", 5, Some(dir.clone()));
        capture.read_from("abc\u{e9}\u{e9}\u{e9}".as_bytes()).await;
        assert!(capture.text().ends_with("\n\u{e9}\u{e9}"));
        let spilled = std::fs::read_to_string(capture.spill_path().unwrap()).unwrap();
        assert_eq!(spilled, "abc\u{e9}\u{e9}\u{e9}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
