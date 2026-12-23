//! Commands left running, as a build or a server, and followed with `monitor`.

use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

use crate::jobs::builtin_tools::shell_program;

/// Lines kept for one command: the oldest are dropped.
const KEPT: usize = 2_000;
const AT_ONCE: usize = 8;

#[derive(Default)]
struct Output {
    lines: Vec<String>,
    /// Lines already given to `monitor`, counted from the first one ever written.
    seen: usize,
    dropped: usize,
    ended: Option<String>,
}

struct Shell {
    id: usize,
    command: String,
    output: Arc<Mutex<Output>>,
    stop: tokio::sync::watch::Sender<bool>,
}

#[derive(Clone, Default)]
pub struct Shells(Arc<Mutex<Vec<Shell>>>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct StopOnDrop(Option<tokio::sync::watch::Sender<bool>>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Some(stop) = &self.0 {
            let _ = stop.send(true);
        }
    }
}

async fn collect(stream: impl AsyncRead + Unpin, output: Arc<Mutex<Output>>) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    while matches!(reader.read_until(b'\n', &mut line).await, Ok(n) if n > 0) {
        let text = String::from_utf8_lossy(&line).trim_end().chars().take(1_000).collect();
        let mut out = lock(&output);
        out.lines.push(text);
        if out.lines.len() > KEPT {
            out.lines.remove(0);
            out.dropped += 1;
        }
        line.clear();
    }
}

impl Shells {
    pub fn running(&self) -> usize {
        lock(&self.0).iter().filter(|s| lock(&s.output).ended.is_none()).count()
    }

    /// Every command of the session: id, the command, how it ended (`None` while running), its lines.
    pub fn list(&self) -> Vec<(usize, String, Option<String>, Vec<String>)> {
        lock(&self.0)
            .iter()
            .map(|s| {
                let out = lock(&s.output);
                (s.id, s.command.clone(), out.ended.clone(), out.lines.clone())
            })
            .collect()
    }

    pub(crate) fn start(&self, command: &str, root: &std::path::Path, folder: &std::path::Path) -> Result<String, String> {
        if command.trim().is_empty() {
            return Err("give the command to start".into());
        }
        if self.running() >= AT_ONCE {
            return Err(format!("{AT_ONCE} commands are already running: stop one"));
        }
        let (shell, flags, _) = shell_program();
        let mut arguments: Vec<String> = flags.iter().map(|f| f.to_string()).collect();
        arguments.push(command.to_string());
        let (shell, arguments) = crate::tools::sandbox::wrap(shell, arguments, root, folder);
        let mut process = tokio::process::Command::new(shell);
        process.args(arguments).current_dir(folder).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(unix)]
        process.process_group(0);
        let mut child = process.spawn().map_err(|e| e.to_string())?;
        let output = Arc::new(Mutex::new(Output::default()));
        let readers = [
            child.stdout.take().map(|s| tokio::spawn(collect(s, Arc::clone(&output)))),
            child.stderr.take().map(|s| tokio::spawn(collect(s, Arc::clone(&output)))),
        ];
        let (stop, mut stopped) = tokio::sync::watch::channel(false);
        let ended = Arc::clone(&output);
        tokio::spawn(async move {
            // The sender going away means the session is over: the command goes with it.
            let status = tokio::select! {
                status = child.wait() => Some(status),
                _ = stopped.changed() => None,
            };
            let how = match status {
                Some(Ok(status)) => {
                    for reader in readers.into_iter().flatten() {
                        let _ = tokio::time::timeout(Duration::from_secs(2), reader).await;
                    }
                    format!("ended: {status}")
                }
                Some(Err(e)) => format!("ended: {e}"),
                None => {
                    kill_tree(&mut child).await;
                    "stopped".to_string()
                }
            };
            lock(&ended).ended = Some(how);
        });
        let mut all = lock(&self.0);
        let id = all.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        all.push(Shell { id, command: command.to_string(), output, stop });
        Ok(format!("started as {id}; follow it with action=monitor id={id}"))
    }

    /// A command in the foreground, that goes on by itself when `release` is notified.
    pub(crate) async fn run_movable(&self, command: &str, root: &std::path::Path, folder: &std::path::Path, limit: Duration, release: &tokio::sync::Notify) -> (bool, String) {
        let released = release.notified();
        tokio::pin!(released);
        released.as_mut().enable();
        if let Err(e) = self.start(command, root, folder) {
            return (false, e);
        }
        let (id, output, stop) = {
            let all = lock(&self.0);
            let Some(shell) = all.last() else { return (false, "the command did not start".into()) };
            (shell.id, Arc::clone(&shell.output), shell.stop.clone())
        };
        // A turn that is stopped takes the command with it.
        let mut guard = StopOnDrop(Some(stop));
        let started = Instant::now();
        loop {
            let ended = {
                let out = lock(&output);
                out.ended.clone().map(|how| (how, out.lines.join("\n"), out.dropped))
            };
            if let Some((how, mut text, dropped)) = ended {
                guard.0 = None;
                lock(&self.0).retain(|s| s.id != id);
                if dropped > 0 {
                    text = format!("[{dropped} earlier lines not kept]\n{text}");
                }
                let code = how.trim_start_matches("ended: ");
                return (code.ends_with(": 0"), format!("{text}\n[{code}]"));
            }
            if started.elapsed() >= limit {
                let text = lock(&output).lines.join("\n");
                return (false, format!("{text}\n[timed out after {} s and was stopped]", limit.as_secs()));
            }
            tokio::select! {
                () = &mut released => {
                    guard.0 = None;
                    let text = lock(&output).lines.join("\n");
                    return (true, format!("{text}\n[moved to the background as {id}: follow it with the background tool, action=monitor id={id}]"));
                }
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    }

    fn output(&self, id: usize) -> Result<Arc<Mutex<Output>>, String> {
        lock(&self.0).iter().find(|s| s.id == id).map(|s| Arc::clone(&s.output)).ok_or_else(|| format!("no command {id}"))
    }

    /// Waits for new lines (matching `pattern`, if given) or the end.
    async fn monitor(&self, args: &Value) -> Result<String, String> {
        let output = self.output(number(&args["id"]).ok_or("give id")?)?;
        let pattern = match args["pattern"].as_str().filter(|p| !p.is_empty()) {
            Some(p) => Some(regex::RegexBuilder::new(p).case_insensitive(true).build().map_err(|e| e.to_string())?),
            None => None,
        };
        let wait = Duration::from_secs(number(&args["timeout"]).unwrap_or(60).min(600) as u64);
        let most = number(&args["max_lines"]).unwrap_or(50).clamp(1, 200);
        let started = Instant::now();
        loop {
            {
                let mut out = lock(&output);
                let from = out.seen.saturating_sub(out.dropped).min(out.lines.len());
                let mut found = Vec::new();
                let mut read = from;
                for line in &out.lines[from..] {
                    if found.len() == most {
                        break;
                    }
                    read += 1;
                    if pattern.as_ref().is_none_or(|p| p.is_match(line)) {
                        found.push(line.clone());
                    }
                }
                out.seen = out.dropped + read;
                let ended = out.ended.clone().filter(|_| read == out.lines.len());
                if !found.is_empty() || ended.is_some() || started.elapsed() >= wait {
                    let state = ended.unwrap_or_else(|| "still running".into());
                    let body = if found.is_empty() { "(nothing new)".to_string() } else { found.join("\n") };
                    return Ok(format!("{body}\n[{state}]"));
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub(crate) async fn call(&self, args: &Value, root: &std::path::Path, folder: &std::path::Path) -> Result<String, String> {
        match args["action"].as_str().unwrap_or_default() {
            "start" => self.start(args["command"].as_str().unwrap_or_default(), root, folder),
            "monitor" => self.monitor(args).await,
            "stop" => {
                let id = number(&args["id"]).ok_or("give id")?;
                let all = lock(&self.0);
                let shell = all.iter().find(|s| s.id == id).ok_or_else(|| format!("no command {id}"))?;
                let _ = shell.stop.send(true);
                Ok(format!("stopping {id}"))
            }
            "list" => {
                let all = lock(&self.0);
                if all.is_empty() {
                    return Ok("no background commands".into());
                }
                Ok(all
                    .iter()
                    .map(|s| format!("{} · {} · {}", s.id, lock(&s.output).ended.clone().unwrap_or_else(|| "running".into()), s.command))
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            _ => Err("action is start, monitor, stop or list".into()),
        }
    }
}

/// Models send numbers as text too.
fn number(v: &Value) -> Option<usize> {
    v.as_u64().map(|n| n as usize).or_else(|| v.as_str()?.trim().parse().ok())
}

/// The shell and what it started.
async fn kill_tree(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        let mut kill = if cfg!(windows) {
            let mut c = tokio::process::Command::new("taskkill");
            c.args(["/T", "/F", "/PID", &pid.to_string()]);
            c
        } else {
            let mut c = tokio::process::Command::new("kill");
            c.args(["-TERM", &format!("-{pid}")]);
            c
        };
        let _ = kill.stdout(Stdio::null()).stderr(Stdio::null()).status().await;
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_command_is_followed_to_its_end() {
        let shells = Shells::default();
        let here = std::env::temp_dir();
        shells.start("echo one; echo two-error; echo three", &here, &here).unwrap();
        let seen = shells.call(&serde_json::json!({"action": "monitor", "id": "1", "pattern": "error", "timeout": 20}), &here, &here).await.unwrap();
        assert!(seen.starts_with("two-error"), "{seen}");
        let rest = shells.call(&serde_json::json!({"action": "monitor", "id": 1, "timeout": 20}), &here, &here).await.unwrap();
        assert!(rest.contains("ended") && !rest.contains("one"), "{rest}");
    }
}
