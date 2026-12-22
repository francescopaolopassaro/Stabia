/// Builtin tools — file read/write, shell exec, HTTP, glob/grep search, directory operations.
/// Equivalent to C# BuiltinTool.cs + TaskTools.cs + ProcessRunner.cs from KodinnCli.Core.Jobs.
///
/// # Tools implemented
/// - **FileRead** — reads entire file contents or a specific range of lines
/// - **FileWrite** — writes or appends file content, with optional backup
/// - **FileReplace** — replaces text within a file using regex patterns
/// - **ShellExecute** — runs shell commands with timeout and output limits
/// - **HttpGet** / **HttpPost** — makes HTTP requests with size limits
/// - **GlobSearch** — searches for files matching a glob pattern
/// - **GrepSearch** — searches file contents using regex patterns
/// - **DirList** — lists files/directories in a path
/// - **DirTree** — recursively lists directory tree structure
/// - **CreateDir** — creates directories including parents
/// - **DeleteFile** — deletes files or directories
/// - **RenameFile** — renames or moves files and directories

use anyhow::anyhow;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::fs;
use tokio::io::{AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;
use walkdir::WalkDir;

use super::exec_context::{AdmissionLevel, ExecContext, ProgressMessage};
use super::process_runner::{execute_shell, merge_env, MAX_CAPTURED_CHARS, ProcessResult, RunSpec};
use super::tool_registry::RunResult;
use crate::jobs::tool::ExecutedJob;
use super::tool_registry::Tool;

// ─── Constants ──────────────────────────────────────────────────────────────────────────────────

/// Maximum response body size for HTTP requests (8 MiB).
const HTTP_MAX_BODY_SIZE: u64 = 8 * 1024 * 1024;

/// Default max output characters for shell commands before eliding.
const SHELL_MAX_OUTPUT_CHARS: usize = 8192;

/// Default max lines for grep results.
const GREP_MAX_LINES: usize = 200;

// ─── Helpers ────────────────────────────────────────────────────────────────────────────────────

/// The real location of a path, which may not exist yet: links are followed and `..` is applied
/// after following them, as the filesystem does.
fn real_path(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => {
                resolved.push(other);
                if let Component::Normal(_) = other {
                    if let Ok(real) = resolved.canonicalize() {
                        resolved = real;
                    }
                }
            }
        }
    }
    resolved
}

/// Check that a path lies inside the context's allowed directories. An empty list allows all.
fn check_permission(ctx: &ExecContext, path: &Path) -> anyhow::Result<()> {
    let allowed_paths = ctx.get_allowed_paths();
    let target = real_path(&ctx.working_directory.join(path));
    if !allowed_paths.is_empty()
        && !allowed_paths
            .iter()
            .any(|allowed| target.starts_with(real_path(&ctx.working_directory.join(allowed))))
    {
        return Err(anyhow!(
            "Permission denied: path '{}' is outside allowed directories",
            path.display()
        ));
    }
    Ok(())
}

/// Build an error result for a job.
fn error_job(tool_name: impl Into<String>, input: &str, msg: impl Into<String>) -> ExecutedJob {
    let mut job = ExecutedJob::pending(tool_name, input);
    job.mark_failed(msg);
    job
}

/// Build a success result for a job.
fn success_job(tool_name: impl Into<String>, input: &str, output: impl Into<String>) -> ExecutedJob {
    let mut job = ExecutedJob::pending(tool_name, input);
    job.mark_success(output);
    job
}

/// Read a JSON string field from args. Returns None if missing.
fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)?.as_str()
}

/// Read a JSON i64 field from args, coerced to usize.
fn arg_usize(args: &Value, key: &str) -> anyhow::Result<Option<usize>> {
    let v = args.get(key).and_then(|v| v.as_u64()).map(|n| n as usize);
    Ok(v)
}

/// Ensure parent directories exist for a path.
async fn ensure_parent(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).await?;
    }
    Ok(())
}

/// Limit output length to avoid exceeding LLM context windows.
fn limit_output(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        text.to_string()
    } else {
        format!("[... truncated {} bytes, total {}] ... {}", 
            text.len() - limit, text.len(), &text[text.len() - limit..])
    }
}

/// Safely resolve a relative path against working directory with permission check.
async fn resolve_path(ctx: &ExecContext, file_arg: &Value, mode: &str) -> anyhow::Result<PathBuf> {
    let path_str = arg_str(file_arg, "file")
        .ok_or_else(|| anyhow!("missing required 'file' argument"))?;
    
    let raw = PathBuf::from(path_str);
    let resolved = if raw.is_absolute() {
        raw
    } else {
        ctx.working_directory.join(&raw)
    };

    check_permission(ctx, &resolved)?;
    
    // Verify the target exists (for read/dir-mode ops)
    match mode {
        "read" => {
            if !resolved.exists() {
                return Err(anyhow!("File not found: '{}'", resolved.display()));
            }
        }
        "dir-list" | "dir-tree" => {
            if !resolved.exists() {
                return Err(anyhow!("Directory not found: '{}'", resolved.display()));
            }
        }
        "delete" | "rename" | "create-dir" => {
            // These can operate on existing or new paths; no existence check needed here
        }
        _ => {}
    }
    
    Ok(resolved)
}

/// Wrap a future with a timeout, returning an error on timeout.
async fn timeout_future<T, E>(
    future: impl std::future::Future<Output = Result<T, E>>,
    dur: Duration,
) -> anyhow::Result<T>
where
    E: Into<anyhow::Error>,
{
    timeout(dur, future)
        .await
        .map_err(|_| anyhow!("Operation timed out after {:.0}s", dur.as_secs()))?
        .map_err(Into::into)
}

// ─── FileRead ───────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct FileRead;

#[async_trait]
impl Tool for FileRead {
    fn name(&self) -> &str { "file_read" }

    fn description(&self) -> &str {
        "Read and return the full contents of a text file. Optionally read a range of lines."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "file": {
                    "type": "string",
                    "description": "Path to the file to read"
                },
                "max_size": {
                    "type": "integer",
                    "description": "Maximum file size to read in bytes (default unlimited)"
                },
                "range_start": {
                    "type": "integer",
                    "description": "Starting line number (1-based) to read"
                },
                "range_end": {
                    "type": "integer",
                    "description": "Ending line number (inclusive) to read"
                }
            },
            "required": ["file"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let file_path = resolve_path(ctx, args, "read").await?;
        let input = args.to_string();

        let max_size = arg_usize(args, "max_size")?.unwrap_or(usize::MAX);
        let range_start = arg_usize(args, "range_start")?.unwrap_or(1);
        let range_end = arg_usize(args, "range_end")?;

        // Read the entire file first
        let content = timeout_future(fs::read_to_string(&file_path), ctx.get_timeout())
            .await?;

        if content.len() > max_size {
            return Ok(RunResult::Completed(error_job(
                self.name(),
                &input,
                format!("File exceeds maximum size ({} > {} bytes)", 
                    content.len(), max_size),
            )));
        }

        // If a line range is specified, slice the output
        let result = if let (Some(start), Some(end)) = (range_start.checked_sub(1), range_end) {
            let lines: Vec<&str> = content.lines().collect();
            if start >= lines.len() {
                return Ok(RunResult::Completed(success_job(self.name(), &input, "")));
            }
            let end = end.min(lines.len());
            lines[start..end].join("\n")
        } else if range_start > 1 {
            // Only range_start given — read from that line to end
            let lines: Vec<&str> = content.lines().collect();
            let start_idx = range_start.saturating_sub(1);
            if start_idx >= lines.len() {
                String::new()
            } else {
                lines[start_idx..].join("\n")
            }
        } else {
            content
        };

        Ok(RunResult::Completed(success_job(
            self.name(),
            &input,
            &result,
        )))
    }
}

// ─── FileWrite ──────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct FileWrite;

#[async_trait]
impl Tool for FileWrite {
    fn name(&self) -> &str { "file_write" }

    fn description(&self) -> &str {
        "Write content to a file. If the file exists, overwrite it. Supports write, append, \
         and safe-write modes (creates backup before overwriting)."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "file": {
                    "type": "string",
                    "description": "Path to the file to write"
                },
                "content": {
                    "type": "string",
                    "description": "Content to write"
                },
                "mode": {
                    "type": "string",
                    "enum": ["write", "append"],
                    "description": "Whether to overwrite (write) or append (append)"
                },
                "create_backup": {
                    "type": "boolean",
                    "description": "If true, create a .bak backup before overwriting an existing file"
                },
                "create_directories": {
                    "type": "boolean",
                    "description": "If true, create parent directories if they don't exist"
                }
            },
            "required": ["file", "content"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let file_path = resolve_path(ctx, args, "write").await?;
        let input = args.to_string();

        let content = arg_str(args, "content")
            .ok_or_else(|| anyhow!("Missing required 'content' argument"))?;
        let mode = arg_str(args, "mode").unwrap_or("write");
        let create_backup = args.get("create_backup").and_then(|v| v.as_bool()).unwrap_or(false);
        let create_dirs = args.get("create_directories").and_then(|v| v.as_bool()).unwrap_or(true);

        // If creating backup, copy existing file first
        if create_backup && file_path.exists() {
            let bak_path = file_path.with_extension("bak");
            if let Err(e) = fs::copy(&file_path, &bak_path).await {
                tracing::warn!("Failed to create backup at '{}': {}", bak_path.display(), e);
            }
        }

        // Ensure parent directories exist
        if create_dirs {
            ensure_parent(&file_path).await?;
        }

        // Write the content
        let write_result = if mode == "append" {
            // Use tokio::fs::OpenOptions for append (create + append)
            use tokio::fs::OpenOptions;
            let mut opts = OpenOptions::new();
            opts.create(true).append(true);
            let mut file = opts.open(&file_path).await?;
            use tokio::io::AsyncWriteExt;
            match file.write_all(content.as_bytes()).await {
                Ok(()) => file.flush().await,
                Err(e) => Err(e),
            }
        } else {
            fs::write(&file_path, content.as_bytes()).await
        };

        match write_result {
            Ok(_) => {
                let written_len = content.len();
                Ok(RunResult::Completed(success_job(
                    self.name(),
                    &input,
                    format!("Wrote {} bytes to '{}'", written_len, file_path.display()),
                )))
            }
            Err(e) => {
                Ok(RunResult::Completed(error_job(
                    self.name(),
                    &input,
                    format!("Failed to write file '{}': {}", file_path.display(), e),
                )))
            }
        }
    }
}

// ─── FileReplace ────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct FileReplace;

#[async_trait]
impl Tool for FileReplace {
    fn name(&self) -> &str { "file_replace" }

    fn description(&self) -> &str {
        "Replace text inside a file using regex patterns. Each replacement specifies a \
         `find` pattern, a `replacement` string, and optionally a scope (first_occurrence \
         or all_occurrences)."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "file": {
                    "type": "string",
                    "description": "Path to the file to modify"
                },
                "replacements": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "find": {
                                "type": "string",
                                "description": "Regex pattern to find"
                            },
                            "replacement": {
                                "type": "string",
                                "description": "Replacement text"
                            },
                            "scope": {
                                "type": "string",
                                "enum": ["first_occurrence", "all_occurrences"],
                                "description": "How many replacements to make"
                            },
                            "case_sensitive": {
                                "type": "boolean",
                                "description": "Whether the search is case-sensitive"
                            }
                        },
                        "required": ["find", "replacement"]
                    },
                    "description": "List of find-and-replace operations"
                }
            },
            "required": ["file", "replacements"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let file_path = resolve_path(ctx, args, "write").await?;
        let input = args.to_string();

        let replacements = args.get("replacements")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("Missing or invalid 'replacements' array"))?;

        if replacements.is_empty() {
            return Ok(RunResult::Completed(error_job(
                self.name(),
                &input,
                "No replacements provided".to_string(),
            )));
        }

        // Read current file
        let content = timeout_future(fs::read_to_string(&file_path), ctx.get_timeout()).await?;

        // Apply replacements in order
        let mut modified = content.clone();
        let mut changes_made = Vec::new();

        for item in replacements {
            let find = item.get("find")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("Each replacement must have a 'find' string"))?;

            let replacement = item.get("replacement")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("Each replacement must have a 'replacement' string"))?;

            let case_sensitive = item.get("case_sensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let scope = item.get("scope")
                .and_then(|v| v.as_str())
                .unwrap_or("all_occurrences");

            let compile_flags: Vec<&str> = if case_sensitive {
                vec![]
            } else {
                vec!["(?i)"]
            };

            let pattern = compile_flags.concat() + find;
            
            let re = regex::Regex::new(&pattern)
                .map_err(|e| anyhow!("Invalid regex pattern '{}': {}", find, e))?;

            if !re.is_match(&modified) {
                changes_made.push(format!("Pattern '{}' — no matches", find));
                continue;
            }

            match scope {
                "first_occurrence" => {
                    if let Some(match_) = re.find(&modified) {
                        let old_len = match_.as_str().len();
                        modified.replace_range(match_.start()..match_.end(), replacement);
                        let delta = replacement.len() as isize - old_len as isize;
                        changes_made.push(format!("Replaced 1 occurrence of '{}' (+{} chars)", 
                            find, delta));
                    }
                }
                _ => {
                    let count = re.find_iter(&modified).count();
                    modified = re.replace_all(&modified, replacement).into_owned();
                    let delta = (modified.len() as isize - content.len() as isize) / count as isize;
                    changes_made.push(format!("Replaced {} occurrences of '{}' (+{} chars)", 
                        count, find, delta));
                }
            }
        }

        // Write the modified content back
        fs::write(&file_path, modified.as_bytes())
            .await
            .map_err(|e| anyhow!("Failed to write modified file '{}': {}", file_path.display(), e))?;

        let summary = changes_made.join("\n");
        Ok(RunResult::Completed(success_job(
            self.name(),
            &input,
            if summary.is_empty() {
                "No replacements made — none of the patterns matched".to_string()
            } else {
                format!("Replacements applied:\n{}", summary)
            },
        )))
    }
}

// ─── ShellExecute ───────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ShellExecute;

#[async_trait]
impl Tool for ShellExecute {
    fn name(&self) -> &str { "shell_execute" }

    fn description(&self) -> &str {
        "Execute a shell command with timeout, working directory, and environment variables. \
         Returns exit code, stdout, stderr, and whether it timed out."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "Full command string to execute (will be split into program and args)"
                },
                "args": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Arguments to pass to the command (alternative to splitting command)"
                },
                "working_directory": {
                    "type": "string",
                    "description": "Working directory for the command (defaults to context work dir)"
                },
                "environment": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Additional environment variables to set"
                },
                "timeout_seconds": {
                    "type": "integer",
                    "description": "Command timeout in seconds (default: context timeout)"
                },
                "background": {
                    "type": "boolean",
                    "description": "If true, run the command in the background and return immediately"
                },
                "max_output_chars": {
                    "type": "integer",
                    "description": "Maximum output characters to capture (default: 8192)"
                }
            },
            "required": ["command"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let command_str = arg_str(args, "command")
            .ok_or_else(|| anyhow!("Missing required 'command' argument"))?;
        let input = args.to_string();

        let background = args.get("background").and_then(|v| v.as_bool()).unwrap_or(false);
        let timeout_secs = arg_usize(args, "timeout_seconds").unwrap_or(None).map(|secs| Duration::from_secs(secs as u64));
        
        // Parse command: split into program and args
        let (program, mut extra_args) = shell_split(command_str);

        // Merge with explicit args parameter if provided
        if let Some(args_arr) = args.get("args")
            .and_then(|v| v.as_array()) {
            for arg_val in args_arr {
                if let Some(s) = arg_val.as_str() {
                    extra_args.push(s.to_string());
                }
            }
        }

        // Resolve working directory
        let work_dir = arg_str(args, "working_directory")
            .map(PathBuf::from);

        // Merge environment variables
        let env_vars = args.get("environment")
            .and_then(|v| v.as_object())
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| {
                        v.as_str().map(|s| (k.clone(), s.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let spec = RunSpec {
            program: program.clone(),
            arguments: extra_args,
            work_dir,
            env_vars,
            timeout: timeout_secs,
        };

        if background {
            // For background execution, start the process but don't wait
            return self.execute_background(&spec, ctx, &input).await;
        }

        // Foreground: run and wait for completion
        let result = execute_shell(&spec.program, &spec.arguments, &spec, ctx).await?;
        Ok(RunResult::Completed(result.into_executed_job(self.name(), &input)))
    }
}

impl ShellExecute {
    /// Execute a command in the background — returns immediately with a PID/status marker.
    async fn execute_background(&self, spec: &RunSpec, ctx: &ExecContext, input: &str) -> anyhow::Result<RunResult> {
        let spawn_dir = spec.work_dir.as_ref().unwrap_or(&ctx.work_dir);
        
        let mut cmd = Command::new(&spec.program);
        cmd.current_dir(spawn_dir);
        cmd.args(&spec.arguments);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());

        let all_envs = merge_env(&ctx.env_vars, &spec.env_vars);
        for (k, v) in &all_envs {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().map_err(|e| {
            anyhow!("Failed to spawn '{}' for background: {}", spec.program, e)
        })?;

        let pid = child.id();
        
        // Drain stdout/stderr so the process doesn't block
        let stdout_handle = child.stdout.take();
        let stderr_handle = child.stderr.take();

        // Spawn drain tasks
        if let Some(stdout_h) = stdout_handle {
            tokio::spawn(async move {
                let _ = drain_stream(stdout_h).await;
            });
        }
        if let Some(stderr_h) = stderr_handle {
            tokio::spawn(async move {
                let _ = drain_stream(stderr_h).await;
            });
        }

        Ok(RunResult::Completed(success_job(
            self.name(),
            input,
            format!("Background process started: pid={} program='{}' args={:?}",
                pid.unwrap_or(0), spec.program, spec.arguments),
        )))
    }
}

/// Drain an async stream without processing.
async fn drain_stream<R>(stream: R) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let mut reader = BufReader::new(stream);
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(_) => {},
            Err(_) => break,
        }
    }
    Ok(())
}

/// Split a command string into program and arguments.
/// Mimics shell quoting rules approximately:
///   `ls -la /tmp` → ("ls", ["-la", "/tmp"])
///   `git commit -m "hello world"` → ("git commit", ["-m", "hello world"])
fn shell_split(command: &str) -> (String, Vec<String>) {
    // Try single-word executable first, then fall back to parsing with quotes
    let trimmed = command.trim();
    
    // Simple heuristic: if there are quoted strings, use them as word boundaries
    if trimmed.contains('"') || trimmed.contains('\'') {
        quote_split(trimmed)
    } else {
        // No quotes — split on whitespace
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.is_empty() {
            (String::new(), vec![])
        } else {
            // Use PATH-aware resolution: first component might contain slashes
            (parts[0].to_string(), parts[1..].iter().map(|s| s.to_string()).collect())
        }
    }
}

/// Split a command string respecting double/single quoted segments.
fn quote_split(command: &str) -> (String, Vec<String>) {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;

    for ch in command.chars() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            c if !in_single && !in_double && c == ' ' => {
                if !current.is_empty() {
                    words.push(current.clone());
                    current.clear();
                }
            }
            c => {
                current.push(c);
            }
        }
    }
    if !current.is_empty() {
        words.push(current);
    }

    if words.is_empty() {
        (String::new(), vec![])
    } else {
        (words[0].clone(), words[1..].to_vec())
    }
}

// ─── HttpGet ────────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct HttpGet;

#[async_trait]
impl Tool for HttpGet {
    fn name(&self) -> &str { "http_get" }

    fn description(&self) -> &str {
        "Make an HTTP GET request. Returns status code, headers, and body text. \
         Body is limited to prevent excessive memory usage."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "HTTP URL to fetch"
                },
                "headers": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Custom HTTP headers"
                },
                "max_body_size": {
                    "type": "integer",
                    "description": "Maximum body size in bytes (default: 8388608 / 8 MiB)"
                },
                "timeout_seconds": {
                    "type": "integer",
                    "description": "Request timeout in seconds (default: 30)"
                }
            },
            "required": ["url"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let url = arg_str(args, "url")
            .ok_or_else(|| anyhow!("Missing required 'url' argument"))?;

        let input = args.to_string();
        let max_body = arg_usize(args, "max_body_size").unwrap_or(Some(HTTP_MAX_BODY_SIZE as usize)).unwrap_or(usize::MAX);
        let timeout_secs = arg_usize(args, "timeout_seconds").unwrap_or(None).unwrap_or(30);
        
        // Build custom headers
        let headers: HashMap<String, String> = args.get("headers")
            .and_then(|v| v.as_object())
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| {
                        v.as_str().map(|s| (k.clone(), s.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Build client
        let client_builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs as u64));
        
        let client = client_builder.build().map_err(|e| {
            anyhow!("Failed to build HTTP client: {}", e)
        })?;

        // Build request with custom headers
        let mut builder = client.get(url);
        for (k, v) in &headers {
            builder = builder.header(k, v);
        }

        let resp = builder.send().await.map_err(|e| {
            anyhow!("HTTP request failed: {}", e)
        })?;

        let status = resp.status().as_u16();
        
        // Collect headers
        let mut header_map = HashMap::new();
        for (name, value) in resp.headers().iter() {
            header_map.insert(
                name.as_str().to_string(),
                value.to_str().unwrap_or("(non-text header)").to_string(),
            );
        }

        // Read body with size limit
        let body_bytes = resp.bytes().await.map_err(|e| {
            anyhow!("Failed to read response body: {}", e)
        })?;

        if body_bytes.len() > max_body {
            let truncated = format!(
                "[RESPONSE TRUNCATED: {} bytes exceeded limit of {} bytes]",
                body_bytes.len(),
                max_body
            );
            return Ok(RunResult::Completed(success_job(
                self.name(),
                &input,
                format!("Status: {}\nHeaders: {:?}\n\n{}", status, header_map, truncated),
            )));
        }

        let body = String::from_utf8_lossy(&body_bytes);

        Ok(RunResult::Completed(success_job(
            self.name(),
            &input,
            format!("Status: {}\nHeaders: {:?}\n\n{}", status, header_map, body),
        )))
    }
}

// ─── HttpPost ───────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct HttpPost;

#[async_trait]
impl Tool for HttpPost {
    fn name(&self) -> &str { "http_post" }

    fn description(&self) -> &str {
        "Make an HTTP POST request. Sends a body (JSON, form data, or raw text) and returns \
         status code, headers, and body text. Body is limited to prevent excessive memory usage."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "HTTP URL to POST to"
                },
                "headers": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Custom HTTP headers (set Content-Type if needed)"
                },
                "body": {
                    "type": "string",
                    "description": "Request body (JSON string, form data, or raw text)"
                },
                "body_type": {
                    "type": "string",
                    "enum": ["json", "form", "text", "none"],
                    "description": "Type of body to send (default: json if body starts with '{', else text)"
                },
                "max_body_size": {
                    "type": "integer",
                    "description": "Maximum response body size in bytes (default: 8 MiB)"
                },
                "timeout_seconds": {
                    "type": "integer",
                    "description": "Request timeout in seconds (default: 30)"
                }
            },
            "required": ["url"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let url = arg_str(args, "url")
            .ok_or_else(|| anyhow!("Missing required 'url' argument"))?;

        let input = args.to_string();
        let max_body = arg_usize(args, "max_body_size").unwrap_or(Some(HTTP_MAX_BODY_SIZE as usize)).unwrap_or(usize::MAX);
        let timeout_secs = arg_usize(args, "timeout_seconds").unwrap_or(None).unwrap_or(30);
        let body_str = arg_str(args, "body").unwrap_or("");
        let body_type = arg_str(args, "body_type").unwrap_or(if body_str.starts_with('{') || body_str.starts_with('[') { "json" } else { "text" });

        // Build custom headers
        let headers: HashMap<String, String> = args.get("headers")
            .and_then(|v| v.as_object())
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| {
                        v.as_str().map(|s| (k.clone(), s.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs as u64))
            .build()
            .map_err(|e| anyhow!("Failed to build HTTP client: {}", e))?;

        // Determine content type
        let content_type = if headers.contains_key("Content-Type") {
            headers.get("Content-Type").unwrap().clone()
        } else {
            match body_type {
                "json" => "application/json".to_string(),
                "form" => "application/x-www-form-urlencoded".to_string(),
                _ => "text/plain".to_string(),
            }
        };

        // Build request body
        let body_value = if body_str.is_empty() {
            None
        } else {
            match body_type {
                "json" => {
                    // Validate JSON before sending
                    if serde_json::from_str::<serde_json::Value>(body_str).is_err() {
                        tracing::warn!("POST body may not be valid JSON");
                    }
                    Some(body_str.to_string())
                }
                "form" => Some(body_str.to_string()),
                "text" | _ => Some(body_str.to_string()),
            }
        };

        let mut builder = client.post(url);
        for (k, v) in &headers {
            builder = builder.header(k, v);
        }
        builder = builder.header("Content-Type", content_type);
        if let Some(ref b) = body_value {
            builder = builder.body(b.clone());
        }

        let resp = builder.send().await.map_err(|e| {
            anyhow!("HTTP request failed: {}", e)
        })?;

        let status = resp.status().as_u16();
        
        // Collect headers
        let mut header_map = HashMap::new();
        for (name, value) in resp.headers().iter() {
            header_map.insert(
                name.as_str().to_string(),
                value.to_str().unwrap_or("(non-text header)").to_string(),
            );
        }

        // Read body
        let body_bytes = resp.bytes().await.map_err(|e| {
            anyhow!("Failed to read response body: {}", e)
        })?;

        let body = if body_bytes.len() > max_body {
            format!(
                "[RESPONSE TRUNCATED: {} bytes exceeded limit of {} bytes]",
                body_bytes.len(),
                max_body
            )
        } else {
            String::from_utf8_lossy(&body_bytes).into_owned()
        };

        Ok(RunResult::Completed(success_job(
            self.name(),
            &input,
            format!("Status: {}\nHeaders: {:?}\n\n{}", status, header_map, body),
        )))
    }
}

// ─── GlobSearch ─────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct GlobSearch;

#[async_trait]
impl Tool for GlobSearch {
    fn name(&self) -> &str { "glob_search" }

    fn description(&self) -> &str {
        "Search the filesystem for files matching a glob pattern (e.g., \"**/*.py\", \"src/**/*.rs\"). \
         Returns a list of matching file paths."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Glob pattern to match (e.g., \"**/*.rs\", \"src/**/*.toml\")"
                },
                "root": {
                    "type": "string",
                    "description": "Root directory to search from (defaults to working directory)"
                },
                "follow_symlinks": {
                    "type": "boolean",
                    "description": "Follow symbolic links when traversing (default: false)"
                },
                "hidden": {
                    "type": "boolean",
                    "description": "Include hidden files/directories (default: false)"
                },
                "max_results": {
                    "type": "integer",
                    "description": "Maximum number of results to return (default: 100)"
                }
            },
            "required": ["pattern"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let pattern = arg_str(args, "pattern")
            .ok_or_else(|| anyhow!("Missing required 'pattern' argument"))?;

        let input = args.to_string();
        let root_override = arg_str(args, "root").map(PathBuf::from);
        let follow_links = args.get("follow_symlinks").and_then(|v| v.as_bool()).unwrap_or(false);
        let include_hidden = args.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false);
        let max_results = arg_usize(args, "max_results").unwrap_or(Some(100)).unwrap_or(100);

        let root = root_override.unwrap_or_else(|| ctx.working_directory.clone());
        let search_path = resolve_root_path(ctx, &root)?;

        // Use walkdir to traverse
        let walker = if follow_links {
            WalkDir::new(&search_path)
                .follow_links(follow_links)
                .min_depth(1)
        } else {
            WalkDir::new(&search_path)
                .follow_links(false)
                .min_depth(1)
        };

        // Filter hidden directories/files
        let entries = walker
            .max_depth(20) // Safety cap
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                if !include_hidden {
                    entry.file_name()
                        .to_str()
                        .map(|s| !s.starts_with('.'))
                        .unwrap_or(true)
                } else {
                    true
                }
            })
            .filter_map(|entry| entry.ok())
            .collect::<Vec<_>>();

        // Compile globset for matching
        let matcher = globset::Glob::new(pattern)
            .map_err(|e| anyhow!("Invalid glob pattern '{}': {}", pattern, e))?
            .compile_matcher();

        let mut matches = Vec::new();
        for entry in entries {
            let path = entry.path();
            
            // Skip non-file entries if we want files only (check if pattern implies directory)
            let is_file = path.is_file();
            
            if matcher.is_match(path) {
                if is_file {
                    // Convert to relative path from working directory for cleaner output
                    if let Ok(rel) = path.strip_prefix(&ctx.working_directory) {
                        matches.push(rel.to_string_lossy().to_string());
                    } else {
                        matches.push(path.to_string_lossy().to_string());
                    }
                    
                    if matches.len() >= max_results {
                        break;
                    }
                } else if is_dir_only_pattern(pattern) {
                    matches.push(path.to_string_lossy().to_string());
                    if matches.len() >= max_results {
                        break;
                    }
                }
            }
        }

        Ok(RunResult::Completed(success_job(
            self.name(),
            &input,
            if matches.is_empty() {
                "No files matched the pattern".to_string()
            } else {
                matches.join("\n")
            },
        )))
    }
}

/// Check if a glob pattern targets directories specifically.
fn is_dir_only_pattern(pattern: &str) -> bool {
    pattern.ends_with('/') || pattern.ends_with("/*") || pattern.contains("/**/")
}

/// Resolve root path for glob search, checking permissions.
fn resolve_root_path(ctx: &ExecContext, root: &Path) -> anyhow::Result<PathBuf> {
    let abs = if root.is_absolute() {
        root.to_path_buf()
    } else {
        ctx.working_directory.join(root)
    };

    check_permission(ctx, &abs)?;
    Ok(abs)
}

// ─── GrepSearch ─────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct GrepSearch;

#[async_trait]
impl Tool for GrepSearch {
    fn name(&self) -> &str { "grep_search" }

    fn description(&self) -> &str {
        "Search file contents using a regular expression pattern. Scans through files in a \
         directory or a specific file, returning matching lines with their file paths."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Regular expression to search for"
                },
                "directory": {
                    "type": "string",
                    "description": "Directory to search in (defaults to working directory)"
                },
                "file": {
                    "type": "string",
                    "description": "Single file to search (alternative to directory)"
                },
                "ignore_case": {
                    "type": "boolean",
                    "description": "Ignore case when matching (default: false)"
                },
                "multiline": {
                    "type": "boolean",
                    "description": "Use multiline matching mode (default: false)"
                },
                "context_lines": {
                    "type": "integer",
                    "description": "Number of context lines to show around matches (default: 0)"
                },
                "max_matches": {
                    "type": "integer",
                    "description": "Maximum number of matches to return (default: 100)"
                },
                "files_to_search": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Specific files to search (overrides directory/file)"
                }
            },
            "required": ["pattern"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let pattern = arg_str(args, "pattern")
            .ok_or_else(|| anyhow!("Missing required 'pattern' argument"))?;

        let input = args.to_string();
        let ignore_case = args.get("ignore_case").and_then(|v| v.as_bool()).unwrap_or(false);
        let multiline = args.get("multiline").and_then(|v| v.as_bool()).unwrap_or(false);
        let context_lines = arg_usize(args, "context_lines").unwrap_or(None).unwrap_or(0);
        let max_matches = arg_usize(args, "max_matches").unwrap_or(Some(GREP_MAX_LINES)).unwrap_or(GREP_MAX_LINES);

        // Build regex
        let mut builder = regex::RegexBuilder::new(pattern);
        builder.case_insensitive(ignore_case);
        if multiline {
            builder.multi_line(true);
        }
        let re = builder.build().map_err(|e| {
            anyhow!("Invalid regex pattern: {}", e)
        })?;

        // Determine what to search
        let files_to_search = if let Some(files_arr) = args.get("files_to_search")
            .and_then(|v| v.as_array()) {
            // Explicit file list provided
            let mut paths = Vec::new();
            for file_val in files_arr {
                if let Some(f) = file_val.as_str() {
                    let fb = PathBuf::from(f);
                    let abs = if fb.is_absolute() { fb } else { ctx.working_directory.join(fb) };
                    check_permission(ctx, &abs)?;
                    if abs.is_file() {
                        paths.push(abs);
                    }
                }
            }
            paths
        } else if let Some(file_arg) = arg_str(args, "file") {
            // Single file
            let fb = PathBuf::from(file_arg);
            let abs = if fb.is_absolute() { fb } else { ctx.working_directory.join(fb) };
            check_permission(ctx, &abs)?;
            if abs.is_file() {
                vec![abs]
            } else {
                return Ok(RunResult::Completed(error_job(
                    self.name(),
                    &input,
                    format!("File not found: '{}'", abs.display()),
                )));
            }
        } else {
            // Directory search
            let dir_arg = arg_str(args, "directory").unwrap_or(".");
            let dir = PathBuf::from(dir_arg);
            let abs = if dir.is_absolute() { dir } else { ctx.working_directory.join(dir) };
            check_permission(ctx, &abs)?;

            if !abs.is_dir() {
                return Ok(RunResult::Completed(error_job(
                    self.name(),
                    &input,
                    format!("Not a directory: '{}'", abs.display()),
                )));
            }

            collect_files_in_dir(&abs, "")?
        };

        let mut matches_found = Vec::new();
        let mut total_matches = 0;

        for file_path in &files_to_search {
            if total_matches >= max_matches {
                break;
            }

            let content = match timeout_future(fs::read_to_string(file_path), ctx.get_timeout()).await {
                Ok(c) => c,
                Err(_) => continue, // Skip unreadable files
            };

            for line_num in 0..content.lines().count() {
                if total_matches >= max_matches {
                    break;
                }

                let lines: Vec<&str> = content.lines().collect();
                if line_num >= lines.len() {
                    continue;
                }

                let line = lines[line_num];
                
                if re.is_match(line) {
                    let rel_path = file_path.strip_prefix(&ctx.working_directory)
                        .unwrap_or(file_path)
                        .to_string_lossy();

                    let mut result = format!("{}:{}:{}", rel_path, line_num + 1, line);
                    
                    // Add context lines
                    if context_lines > 0 && line_num > 0 {
                        let start = line_num.saturating_sub(context_lines as usize);
                        for i in start..line_num {
                            result.insert_str(0, &format!("{}:{}:{}\n", rel_path, i + 1, lines[i]));
                        }
                    }
                    if context_lines > 0 && line_num + 1 < lines.len() {
                        let end = std::cmp::min(line_num + 1 + context_lines, lines.len());
                        for i in (line_num + 1)..end {
                            result.push_str(&format!("{}:{}:{}\n", rel_path, i + 1, lines[i]));
                        }
                    }

                    matches_found.push(result);
                    total_matches += 1;
                }
            }
        }

        let output = if matches_found.is_empty() {
            format!("No matches found (pattern: '{}')", pattern)
        } else {
            matches_found.join("\n---\n")
        };

        Ok(RunResult::Completed(success_job(
            self.name(),
            &input,
            output,
        )))
    }
}

/// Recursively collect file paths in a directory.
fn collect_files_in_dir(dir: &Path, prefix: &str) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name();
        let entry_path = entry.path();
        
        let new_prefix = if prefix.is_empty() {
            name.to_string_lossy().to_string()
        } else {
            format!("{}/{}", prefix, name.to_string_lossy())
        };

        if file_type.is_dir() {
            // Skip very large depth
            if new_prefix.matches('/').count() > 20 {
                continue;
            }
            let sub_files = collect_files_in_dir(&entry_path, &new_prefix)?;
            files.extend(sub_files);
        } else if file_type.is_file() {
            files.push(entry_path);
        }
    }
    
    Ok(files)
}

// ─── DirList ────────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct DirList;

#[async_trait]
impl Tool for DirList {
    fn name(&self) -> &str { "dir_list" }

    fn description(&self) -> &str {
        "List files and subdirectories in a given directory. Shows file sizes, types, and \
         modification times."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "directory": {
                    "type": "string",
                    "description": "Directory to list (defaults to working directory)"
                },
                "recursive": {
                    "type": "boolean",
                    "description": "List recursively (default: false)"
                },
                "show_hidden": {
                    "type": "boolean",
                    "description": "Show hidden files/directories (default: false)"
                },
                "include_files": {
                    "type": "boolean",
                    "description": "Include files in listing (default: true)"
                },
                "include_dirs": {
                    "type": "boolean",
                    "description": "Include directories in listing (default: true)"
                },
                "max_items": {
                    "type": "integer",
                    "description": "Maximum number of items to return (default: 200)"
                }
            },
            "required": []
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let input = args.to_string();
        let recursive = args.get("recursive").and_then(|v| v.as_bool()).unwrap_or(false);
        let show_hidden = args.get("show_hidden").and_then(|v| v.as_bool()).unwrap_or(false);
        let include_files = args.get("include_files").and_then(|v| v.as_bool()).unwrap_or(true);
        let include_dirs = args.get("include_dirs").and_then(|v| v.as_bool()).unwrap_or(true);
        let max_items = arg_usize(args, "max_items").unwrap_or(Some(200)).unwrap_or(200);

        let dir_arg = arg_str(args, "directory").unwrap_or(".");
        let dir = PathBuf::from(dir_arg);
        let abs_dir = if dir.is_absolute() { dir } else { ctx.working_directory.join(dir) };
        check_permission(ctx, &abs_dir)?;

        if !abs_dir.is_dir() {
            return Ok(RunResult::Completed(error_job(
                self.name(),
                &input,
                format!("Not a directory: '{}'", abs_dir.display()),
            )));
        }

        let mut items = Vec::new();

        if recursive {
            collect_dir_entries(&abs_dir, ctx, show_hidden, include_files, include_dirs, &mut items, 0, 20)?;
        } else {
            for entry in std::fs::read_dir(&abs_dir)? {
                if items.len() >= max_items {
                    break;
                }
                let entry = entry?;
                let name = entry.file_name();
                
                if !show_hidden && name.to_str().map(|s| s.starts_with('.')).unwrap_or(false) {
                    continue;
                }

                let meta = entry.metadata()?;
                let is_dir = meta.is_dir();

                if !include_files && is_dir {
                    continue;
                }
                if !include_dirs && !is_dir {
                    continue;
                }

                let ext = entry.path().extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("-")
                    .trim_start_matches('.');
                
                let size = if is_dir {
                    "-".to_string()
                } else {
                    format!("{}", meta.len())
                };

                let mod_time = format_mod_time(meta.modified());
                let full_path = entry.path();
                let rel_name = full_path.strip_prefix(&ctx.working_directory)
                    .unwrap_or(&full_path)
                    .to_string_lossy()
                    .replace('\\', "/");

                let kind = if is_dir { "DIR" } else { "FILE" };
                items.push(format!("{:<6} {:<8} {:<12} {}", kind, size, mod_time, rel_name));
            }
        }

        let output = if items.is_empty() {
            format!("Empty directory: '{}'", abs_dir.display())
        } else {
            items.join("\n")
        };

        Ok(RunResult::Completed(success_job(
            self.name(),
            &input,
            output,
        )))
    }
}

/// Recursive directory listing.
fn collect_dir_entries(
    dir: &Path,
    ctx: &ExecContext,
    show_hidden: bool,
    include_files: bool,
    include_dirs: bool,
    items: &mut Vec<String>,
    depth: usize,
    max_depth: usize,
) -> anyhow::Result<()> {
    if depth > max_depth {
        return Ok(());
    }

    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();

        if !show_hidden && name.to_str().map(|s| s.starts_with('.')).unwrap_or(false) {
            continue;
        }

        let meta = entry.metadata()?;
        let is_dir = meta.is_dir();

        if !include_files && is_dir {
            continue;
        }
        if !include_dirs && !is_dir {
            continue;
        }

        let indent = "  ".repeat(depth);
        let full_path = entry.path();
        let rel_path = full_path.strip_prefix(&ctx.working_directory)
            .unwrap_or(&full_path)
            .to_string_lossy()
            .replace('\\', "/");

        let kind = if is_dir { "DIR" } else { "FILE" };
        let size = if is_dir { "-".to_string() } else { format!("{}", meta.len()) };
        let mod_time = format_mod_time(meta.modified());

        items.push(format!("{}{:<6} {:<8} {:<12} {}", indent, kind, size, mod_time, rel_path));

        if is_dir && depth < max_depth {
            collect_dir_entries(
                &entry.path(),
                ctx,
                show_hidden,
                include_files,
                include_dirs,
                items,
                depth + 1,
                max_depth,
            )?;
        }
    }

    Ok(())
}

/// Format a system metadata time as a human-readable string.
fn format_mod_time(modified: std::result::Result<std::time::SystemTime, std::io::Error>) -> String {
    match modified {
        Ok(t) => {
            let duration = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            let secs = duration.as_secs();
            let dt = chrono::DateTime::<chrono::Utc>::from_timestamp(secs as i64, 0)
                .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).unwrap());
            dt.format("%Y-%m-%d %H:%M").to_string()
        }
        Err(_) => "unknown".to_string(),
    }
}

// ─── DirTree ────────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct DirTree;

#[async_trait]
impl Tool for DirTree {
    fn name(&self) -> &str { "dir_tree" }

    fn description(&self) -> &str {
        "Display the directory structure as a tree visualization. Shows nested directories and files \
         with connecting lines, similar to the Unix `tree` command."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "directory": {
                    "type": "string",
                    "description": "Root directory to display (defaults to working directory)"
                },
                "max_depth": {
                    "type": "integer",
                    "description": "Maximum tree depth (default: 10)"
                },
                "show_hidden": {
                    "type": "boolean",
                    "description": "Show hidden files/directories (default: false)"
                },
                "only_dirs": {
                    "type": "boolean",
                    "description": "Only show directories (default: false)"
                },
                "max_dirs": {
                    "type": "integer",
                    "description": "Max directories to show per level (default: 50)"
                },
                "max_files": {
                    "type": "integer",
                    "description": "Max files to show per directory (default: 100)"
                }
            },
            "required": []
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let input = args.to_string();
        let max_depth = arg_usize(args, "max_depth").unwrap_or(Some(10)).unwrap_or(10);
        let show_hidden = args.get("show_hidden").and_then(|v| v.as_bool()).unwrap_or(false);
        let only_dirs = args.get("only_dirs").and_then(|v| v.as_bool()).unwrap_or(false);
        let max_dirs = arg_usize(args, "max_dirs").unwrap_or(Some(50)).unwrap_or(50);
        let max_files = arg_usize(args, "max_files").unwrap_or(Some(100)).unwrap_or(100);

        let dir_arg = arg_str(args, "directory").unwrap_or(".");
        let dir = PathBuf::from(dir_arg);
        let abs_dir = if dir.is_absolute() { dir } else { ctx.working_directory.join(dir) };
        check_permission(ctx, &abs_dir)?;

        if !abs_dir.is_dir() {
            return Ok(RunResult::Completed(error_job(
                self.name(),
                &input,
                format!("Not a directory: '{}'", abs_dir.display()),
            )));
        }

        let base_name = abs_dir.file_name()
            .and_then(|f| f.to_str())
            .unwrap_or("")
            .to_string();

        let mut lines = Vec::new();
        lines.push(base_name.clone());
        lines.push("│".to_string());

        collect_tree(
            &abs_dir,
            "",
            true,
            &mut lines,
            0,
            max_depth,
            show_hidden,
            only_dirs,
            max_dirs,
            max_files,
            &ctx.working_directory,
        )?;

        let output = lines.join("\n");
        Ok(RunResult::Completed(success_job(
            self.name(),
            &input,
            if output.lines().count() <= 2 {
                format!("{}: empty", base_name)
            } else {
                output
            },
        )))
    }
}

/// Recursively build a tree representation.
fn collect_tree(
    dir: &Path,
    prefix: &str,
    is_last: bool,
    lines: &mut Vec<String>,
    depth: usize,
    max_depth: usize,
    show_hidden: bool,
    only_dirs: bool,
    max_dirs: usize,
    max_files: usize,
    root_dir: &Path,
) -> anyhow::Result<()> {
    if depth > max_depth {
        return Ok(());
    }

    let mut dirs: Vec<_> = Vec::new();
    let mut files: Vec<_> = Vec::new();

    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        
        if !show_hidden && name.to_str().map(|s| s.starts_with('.')).unwrap_or(false) {
            continue;
        }

        let meta = entry.metadata()?;
        if meta.is_dir() {
            dirs.push(entry);
        } else {
            files.push(entry);
        }
    }

    // Sort: directories first, then files
    dirs.sort_by_key(|e| e.file_name());
    files.sort_by_key(|e| e.file_name());

    // Apply limits
    let dirs_shown = dirs.iter().take(max_dirs).collect::<Vec<_>>();
    let files_shown = files.iter().take(max_files).collect::<Vec<_>>();

    let all_children: Vec<_> = dirs_shown.iter().chain(files_shown.iter()).collect();
    
    let total = all_children.len();
    let mut iter = all_children.into_iter().enumerate();
    while let Some((idx, entry)) = iter.next() {
        let is_last_item = idx == total - 1;
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = entry.file_type()?.is_dir();

        if only_dirs && !is_dir {
            continue;
        }

        let connector = if is_last_item { "└── " } else { "├── " };
        let line = format!("{}{}{}", prefix, connector, name);
        lines.push(line);

        if is_dir {
            let new_prefix = if is_last_item {
                format!("{}    ", prefix)
            } else {
                format!("{}│   ", prefix)
            };
            collect_tree(
                &entry.path(),
                &new_prefix,
                is_last_item,
                lines,
                depth + 1,
                max_depth,
                show_hidden,
                only_dirs,
                max_dirs,
                max_files,
                root_dir,
            )?;
        }
    }

    Ok(())
}

// ─── CreateDir ──────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct CreateDir;

#[async_trait]
impl Tool for CreateDir {
    fn name(&self) -> &str { "create_dir" }

    fn description(&self) -> &str {
        "Create a new directory. Creates parent directories automatically if `parents` is true."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Directory path to create"
                },
                "parents": {
                    "type": "boolean",
                    "description": "Create parent directories if they don't exist (default: true)"
                }
            },
            "required": ["path"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let path_str = arg_str(args, "path")
            .ok_or_else(|| anyhow!("Missing required 'path' argument"))?;

        let input = args.to_string();
        let parents = args.get("parents").and_then(|v| v.as_bool()).unwrap_or(true);

        let dir_path = if PathBuf::from(path_str).is_absolute() {
            PathBuf::from(path_str)
        } else {
            ctx.working_directory.join(path_str)
        };

        check_permission(ctx, &dir_path)?;

        let result = if parents {
            fs::create_dir_all(&dir_path).await
        } else {
            fs::create_dir(&dir_path).await
        };

        match result {
            Ok(_) => {
                Ok(RunResult::Completed(success_job(
                    self.name(),
                    &input,
                    format!("Created directory: '{}'", dir_path.display()),
                )))
            }
            Err(e) => {
                // Check if it already exists (benign error for create_dir)
                if dir_path.exists() {
                    Ok(RunResult::Completed(success_job(
                        self.name(),
                        &input,
                        format!("Directory already exists: '{}'", dir_path.display()),
                    )))
                } else {
                    Ok(RunResult::Completed(error_job(
                        self.name(),
                        &input,
                        format!("Failed to create directory: {}", e),
                    )))
                }
            }
        }
    }
}

// ─── DeleteFile ─────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct DeleteFile;

#[async_trait]
impl Tool for DeleteFile {
    fn name(&self) -> &str { "delete_file" }

    fn description(&self) -> &str {
        "Delete a file or directory. Use with caution — this permanently removes files."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to file or directory to delete"
                },
                "recursive": {
                    "type": "boolean",
                    "description": "If deleting a directory, remove its contents too (default: true)"
                }
            },
            "required": ["path"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let path_str = arg_str(args, "path")
            .ok_or_else(|| anyhow!("Missing required 'path' argument"))?;

        let input = args.to_string();
        let recursive = args.get("recursive").and_then(|v| v.as_bool()).unwrap_or(true);

        let target = if PathBuf::from(path_str).is_absolute() {
            PathBuf::from(path_str)
        } else {
            ctx.working_directory.join(path_str)
        };

        check_permission(ctx, &target)?;

        if !target.exists() {
            return Ok(RunResult::Completed(success_job(
                self.name(),
                &input,
                format!("Path does not exist: '{}'", target.display()),
            )));
        }

        let result = if target.is_dir() && recursive {
            fs::remove_dir_all(&target).await
        } else if target.is_dir() {
            fs::remove_dir(&target).await
        } else {
            fs::remove_file(&target).await
        };

        match result {
            Ok(_) => Ok(RunResult::Completed(success_job(
                self.name(),
                &input,
                format!("Deleted: '{}'", target.display()),
            ))),
            Err(e) => Ok(RunResult::Completed(error_job(
                self.name(),
                &input,
                format!("Failed to delete '{}': {}", target.display(), e),
            ))),
        }
    }
}

// ─── RenameFile ─────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct RenameFile;

#[async_trait]
impl Tool for RenameFile {
    fn name(&self) -> &str { "rename_file" }

    fn description(&self) -> &str {
        "Rename or move a file or directory. Works like `mv` — if the destination is a directory, \
         the source is moved inside it."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "source": {
                    "type": "string",
                    "description": "Current path of the file or directory"
                },
                "destination": {
                    "type": "string",
                    "description": "New path for the file or directory"
                }
            },
            "required": ["source", "destination"]
        })
    }

    async fn execute(&self, args: &Value, ctx: &ExecContext) -> anyhow::Result<RunResult> {
        let source_str = arg_str(args, "source")
            .ok_or_else(|| anyhow!("Missing required 'source' argument"))?;
        let dest_str = arg_str(args, "destination")
            .ok_or_else(|| anyhow!("Missing required 'destination' argument"))?;

        let input = args.to_string();

        let source = if PathBuf::from(source_str).is_absolute() {
            PathBuf::from(source_str)
        } else {
            ctx.working_directory.join(source_str)
        };

        let dest = if PathBuf::from(dest_str).is_absolute() {
            PathBuf::from(dest_str)
        } else {
            ctx.working_directory.join(dest_str)
        };

        check_permission(ctx, &source)?;
        check_permission(ctx, &dest)?;

        if !source.exists() {
            return Ok(RunResult::Completed(error_job(
                self.name(),
                &input,
                format!("Source does not exist: '{}'", source.display()),
            )));
        }

        let result = fs::rename(&source, &dest).await;

        match result {
            Ok(_) => Ok(RunResult::Completed(success_job(
                self.name(),
                &input,
                format!("Renamed/moved '{}' → '{}'", 
                    source.display(), dest.display()),
            ))),
            Err(e) => Ok(RunResult::Completed(error_job(
                self.name(),
                &input,
                format!("Failed to rename '{}': {}", source.display(), e),
            ))),
        }
    }
}

// ─── Registration helpers ───────────────────────────────────────────────────────────────────────

/// Register all built-in tools into the given registry.
pub fn register_builtins(registry: &mut super::tool_registry::ToolRegistry) {
    registry.register(Box::new(FileRead));
    registry.register(Box::new(FileWrite));
    registry.register(Box::new(FileReplace));
    registry.register(Box::new(ShellExecute));
    registry.register(Box::new(HttpGet));
    registry.register(Box::new(HttpPost));
    registry.register(Box::new(GlobSearch));
    registry.register(Box::new(GrepSearch));
    registry.register(Box::new(DirList));
    registry.register(Box::new(DirTree));
    registry.register(Box::new(CreateDir));
    registry.register(Box::new(DeleteFile));
    registry.register(Box::new(RenameFile));
}



#[cfg(test)]
mod permission_tests {
    use super::*;

    #[test]
    fn inside_is_allowed_and_climbing_out_is_not() {
        let root = std::env::temp_dir().join(format!("stabia-perm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("work")).unwrap();
        let ctx = ExecContext::new(root.join("work"));
        assert!(check_permission(&ctx, Path::new("new.txt")).is_ok());
        assert!(check_permission(&ctx, &root.join("work").join("a").join("b.txt")).is_ok());
        assert!(check_permission(&ctx, Path::new("../secret.txt")).is_err());
        assert!(check_permission(&ctx, Path::new("missing/../../secret.txt")).is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}
