/// Process runner — executes shell commands with timeout, output capture, and spillover.
/// Equivalent to C# `ProcessRunner` from KodinnCli.Core.Execution (~700 lines).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context as _};
use tokio::io::{AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;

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

/// Bounded buffer that spills overflow to a file.
struct StreamCapture {
    tail: Arc<Mutex<String>>,
    max_chars: usize,
    spill_writer: Arc<Mutex<Option<tokio::fs::File>>>,
    spill_path: Arc<Mutex<Option<PathBuf>>>,
    total_bytes: Arc<Mutex<u64>>,
    overflowed: bool,
}

impl StreamCapture {
    fn new(max_chars: usize, spill_dir: Option<PathBuf>) -> Self {
        Self {
            tail: Arc::new(Mutex::new(String::new())),
            max_chars,
            spill_writer: Arc::new(Mutex::new(None)),
            spill_path: Arc::new(Mutex::new(None)),
            total_bytes: Arc::new(Mutex::new(0)),
            overflowed: false,
        }
    }

    /// Open the spill file on first overflow.
    async fn open_spill(&mut self, name: &str, spill_dir: &Path) {
        // Double-check under lock so we don't open twice
        {
            let path_lock = self.spill_path.lock().await;
            if path_lock.is_some() {
                return;
            }
            drop(path_lock);
        }

        if let Ok(f) = tokio::fs::File::create(spill_dir.join(name)).await {
            self.spill_writer.lock().await.replace(f);
            let path = spill_dir.join(name);
            self.spill_path.lock().await.replace(path.clone());
            // Write accumulated tail so far
            let tail = self.tail.lock().await.clone();
            if !tail.is_empty() {
                if let Some(ref mut w) = *self.spill_writer.lock().await {
                    let _ = w.write_all(tail.as_bytes()).await;
                    let _ = w.write_all(b"\n").await;
                    let _ = w.flush().await;
                }
                self.tail.lock().await.clear();
            }
        }
    }

    /// Add a line to this capture, flushing to spill when needed.
    async fn add_line(&mut self, line: &str, spill_dir: Option<&Path>) {
        let line_len = line.len() + 1; // +1 for newline
        *self.total_bytes.lock().await += line_len as u64;

        // Check if spill file is already open
        if self.spill_writer.lock().await.is_some() {
            // Spill file is already open — write directly
            let mut lock = self.spill_writer.lock().await;
            if let Some(ref mut w) = *lock {
                let _ = w.write_all(line.as_bytes()).await;
                let _ = w.write_all(b"\n").await;
                let _ = w.flush().await;
            }
            return;
        }

        // Spill not yet open — accumulate in memory tail
        self.tail.lock().await.push_str(line);
        self.tail.lock().await.push('\n');

        // Check if we've exceeded the limit
        let tail_len = self.tail.lock().await.len();
        if tail_len > self.max_chars {
            self.overflowed = true;
            // Trim tail to keep bounded
            let excess = tail_len - self.max_chars;
            let mut tail = self.tail.lock().await;
            *tail = tail[excess..].to_string();
            
            // Open spill file now
            if let Some(dir) = spill_dir {
                self.open_spill("output.spill", dir).await;
            }
        }
    }

    fn text(&self) -> String {
        let tail = self.tail.blocking_lock();
        let text = (*tail).clone();
        drop(tail);
        
        if !self.overflowed {
            return text;
        }
        let where_msg = self.spill_path.blocking_lock();
        let path_ref = where_msg.as_ref();
        let where_str = if let Some(p) = path_ref {
            format!("full output in {}", p.display())
        } else {
            "no file could be written".to_string()
        };
        drop(where_msg);
        format!(
            "[... earlier output elided; showing the last {} chars ({} total), {} ...]\n{}",
            self.max_chars,
            text.len(),
            where_str,
            text
        )
    }

    fn spill_path(&self) -> Option<PathBuf> {
        self.spill_path.blocking_lock().clone()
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
    let timeout_duration = spec.timeout.or(ctx.get_timeout());
    let spawn_dir = spec.work_dir.as_ref().unwrap_or(&ctx.work_dir);

    let mut cmd = Command::new(program);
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

    let output_dir = ctx.output_dir.clone();

    // Capture streams concurrently via separate futures
    let stdout_cap_future = read_stream_to_capture(child.stdout.take().ok_or_else(|| anyhow!("No stdout"))?, MAX_CAPTURED_CHARS, output_dir.clone(), "stdout.spill");
    let stderr_cap_future = read_stream_to_capture(child.stderr.take().ok_or_else(|| anyhow!("No stderr"))?, MAX_CAPTURED_CHARS, output_dir, "stderr.spill");

    let result = if let Some(td) = timeout_duration {
        match tokio::time::timeout(td, async {
            let (sc, ec) = tokio::join!(stdout_cap_future, stderr_cap_future);
            let code = child.try_wait().ok().flatten().map(|e| e.code().unwrap_or(-1)).unwrap_or(-1);
            ProcessResult {
                exit_code: code,
                timed_out: false,
                stdout: sc.text(),
                stderr: ec.text(),
                stdout_spill: sc.spill_path(),
                stderr_spill: ec.spill_path(),
            }
        }).await {
            Ok(pr) => pr,
            Err(_) => {
                // Timed out — kill process tree
                let _ = child.kill().await;
                let _ = child.wait().await;
                ProcessResult {
                    exit_code: -1,
                    timed_out: true,
                    stdout: format!("[TIMEOUT after {:.0}s]", td.as_secs_f64()),
                    stderr: String::new(),
                    stdout_spill: None,
                    stderr_spill: None,
                }
            }
        }
    } else {
        let (sc, ec) = tokio::join!(stdout_cap_future, stderr_cap_future);
        let code = child.wait().await?.code().unwrap_or(-1);
        ProcessResult {
            exit_code: code,
            timed_out: false,
            stdout: sc.text(),
            stderr: ec.text(),
            stdout_spill: sc.spill_path(),
            stderr_spill: ec.spill_path(),
        }
    };

    Ok(result)
}

/// Read an async stream into a bounded capture with optional spill file.
async fn read_stream_to_capture<R>(
    stream: R,
    max_chars: usize,
    spill_dir: Option<PathBuf>,
    spill_name: &'static str,
) -> StreamCapture
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let mut cap = StreamCapture::new(max_chars, spill_dir);
    
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) => break,
            Ok(n) => {
                if n == 0 { break; }
                let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
                cap.add_line(trimmed, spill_dir.as_deref()).await;
            }
            Err(_) => break,
        }
    }
    cap
}
