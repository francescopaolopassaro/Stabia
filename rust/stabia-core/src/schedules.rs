//! Tasks that run with Stabia closed. The system's scheduler (Task Scheduler on Windows, `crontab`
//! elsewhere) starts `stabia schedule tick` every minute, and the tick runs what is due. Only the
//! user adds them: the model cannot make something of its own outlive the session.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

const TASK: &str = "Stabia scheduler";
const MARKER: &str = "# stabia-scheduler";
/// A run longer than this is stopped.
const LONGEST: Duration = Duration::from_secs(45 * 60);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Schedule {
    pub id: usize,
    pub cron: String,
    pub prompt: String,
    pub folder: PathBuf,
    /// `accept-edits`, `auto`, or empty: what needs a permission is refused.
    #[serde(default)]
    pub mode: String,
}

fn file(home: &Path) -> PathBuf {
    home.join("schedules.json")
}

fn folder(home: &Path) -> PathBuf {
    home.join("schedules")
}

pub fn load(home: &Path) -> Vec<Schedule> {
    std::fs::read_to_string(file(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(home: &Path, all: &[Schedule]) -> Result<(), String> {
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(all).map_err(|e| e.to_string())?;
    std::fs::write(file(home), text).map_err(|e| e.to_string())
}

pub fn add(home: &Path, cron: &str, prompt: &str, folder: &Path, mode: &str) -> Result<usize, String> {
    if crate::agents::cron::matches(cron, Local::now()).is_none() {
        return Err("a schedule has five fields: minute hour day-of-month month day-of-week, e.g. \"0 7 * * *\"".into());
    }
    if prompt.trim().is_empty() {
        return Err("give the task to do".into());
    }
    if !["", "accept-edits", "auto"].contains(&mode) {
        return Err("the mode is accept-edits or auto".into());
    }
    if !folder.is_dir() {
        return Err(format!("{} is not a folder", folder.display()));
    }
    let mut all = load(home);
    let id = all.iter().map(|s| s.id).max().unwrap_or(0) + 1;
    all.push(Schedule { id, cron: cron.into(), prompt: prompt.trim().into(), folder: folder.into(), mode: mode.into() });
    save(home, &all)?;
    Ok(id)
}

/// Removes one; answers whether any is left.
pub fn remove(home: &Path, id: usize) -> Result<bool, String> {
    let mut all = load(home);
    let before = all.len();
    all.retain(|s| s.id != id);
    if all.len() == before {
        return Err(format!("no schedule {id}"));
    }
    save(home, &all)?;
    let _ = std::fs::remove_file(folder(home).join(format!("{id}.last")));
    Ok(!all.is_empty())
}

pub fn list(home: &Path) -> String {
    let all = load(home);
    if all.is_empty() {
        return "no schedules. stabia schedule add \"0 7 * * *\" \"the task\"".into();
    }
    all.iter()
        .map(|s| {
            let mode = if s.mode.is_empty() { "asks nothing, refuses what needs permission" } else { &s.mode };
            format!("{} · {} · {} · {} · {}", s.id, s.cron, s.folder.display(), mode, s.prompt)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Those due at `now`, each marked so that one minute starts it once.
pub fn due(home: &Path, now: DateTime<Local>) -> Vec<Schedule> {
    let minute = now.timestamp().div_euclid(60).to_string();
    let marks = folder(home);
    let _ = std::fs::create_dir_all(&marks);
    load(home)
        .into_iter()
        .filter(|s| crate::agents::cron::matches(&s.cron, now) == Some(true))
        .filter(|s| {
            let mark = marks.join(format!("{}.last", s.id));
            std::fs::read_to_string(&mark).ok().as_deref() != Some(&minute) && std::fs::write(mark, &minute).is_ok()
        })
        .collect()
}

/// One run, its answer written to a log. A run still going is not started again.
pub async fn run(home: &Path, schedule: &Schedule) -> Result<PathBuf, String> {
    use tokio::io::AsyncWriteExt;
    let lock = folder(home).join(format!("{}.lock", schedule.id));
    std::fs::create_dir_all(folder(home)).map_err(|e| e.to_string())?;
    let stale = lock.metadata().and_then(|m| m.modified()).is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|age| age > LONGEST * 2));
    if stale {
        let _ = std::fs::remove_file(&lock);
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).map_err(|_| format!("schedule {} is still running", schedule.id))?;
    let outcome = async {
        let program = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut command = tokio::process::Command::new(program);
        command.args(["-p", "", "--output-format", "json"]);
        if !schedule.mode.is_empty() {
            command.args(["--permission-mode", &schedule.mode]);
        }
        command
            .current_dir(&schedule.folder)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        if let Some(mut input) = child.stdin.take() {
            input.write_all(schedule.prompt.as_bytes()).await.map_err(|e| e.to_string())?;
        }
        Ok::<_, String>(match tokio::time::timeout(LONGEST, child.wait_with_output()).await {
            Ok(out) => {
                let out = out.map_err(|e| e.to_string())?;
                format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
            }
            Err(_) => "stopped: it did not finish in 45 minutes".to_string(),
        })
    }
    .await;
    let _ = std::fs::remove_file(&lock);
    let said = outcome.unwrap_or_else(|e| format!("could not run: {e}"));
    let logs = home.join("logs").join("schedules");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let log = logs.join(format!("{}-{}.log", schedule.id, Local::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&log, format!("{}\n\n{said}\n", schedule.prompt)).map_err(|e| e.to_string())?;
    Ok(log)
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The Windows task: every minute, without a window, on battery too.
fn task_xml(program: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><TimeTrigger><Repetition><Interval>PT1M</Interval></Repetition><StartBoundary>2020-01-01T00:00:00</StartBoundary></TimeTrigger></Triggers>
  <Principals><Principal id="Author"><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings><MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT1H</ExecutionTimeLimit><Hidden>true</Hidden></Settings>
  <Actions Context="Author"><Exec><Command>conhost.exe</Command><Arguments>--headless "{}" schedule tick</Arguments></Exec></Actions>
</Task>
"#,
        xml(program)
    )
}

/// The crontab with Stabia's line added, or taken away.
fn crontab_with(current: &str, program: Option<&str>) -> String {
    let mut lines: Vec<String> = current.lines().filter(|l| !l.ends_with(MARKER)).map(str::to_string).collect();
    if let Some(program) = program {
        lines.push(format!("* * * * * '{}' schedule tick >/dev/null 2>&1 {MARKER}", program.replace('\'', r"'\''")));
    }
    lines.iter().map(|l| format!("{l}\n")).collect()
}

/// Puts the tick in the system's scheduler, or takes it out.
pub fn install(home: &Path, on: bool) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let program = std::env::current_exe().map_err(|e| e.to_string())?.display().to_string();
    let done = |out: std::io::Result<std::process::Output>| match out {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        Err(e) => Err(e.to_string()),
    };
    if cfg!(windows) {
        if !on {
            return done(Command::new("schtasks").args(["/Delete", "/TN", TASK, "/F"]).output());
        }
        let path = home.join("scheduler.xml");
        let bytes: Vec<u8> = std::iter::once(0xfeffu16).chain(task_xml(&program).encode_utf16()).flat_map(u16::to_le_bytes).collect();
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        let made = done(Command::new("schtasks").args(["/Create", "/TN", TASK, "/XML"]).arg(&path).arg("/F").output());
        let _ = std::fs::remove_file(path);
        return made;
    }
    let current = Command::new("crontab").arg("-l").output().map_err(|e| format!("crontab: {e}"))?;
    let current = if current.status.success() { String::from_utf8_lossy(&current.stdout).into_owned() } else { String::new() };
    let mut child = Command::new("crontab").arg("-").stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("crontab: {e}"))?;
    if let Some(mut input) = child.stdin.take() {
        use std::io::Write;
        input.write_all(crontab_with(&current, on.then_some(program.as_str())).as_bytes()).map_err(|e| e.to_string())?;
    }
    done(child.wait_with_output())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn schedules_are_kept_fire_once_a_minute_and_reach_the_scheduler() {
        let home = std::env::temp_dir().join(format!("stabia-sched-{}", uuid::Uuid::new_v4()));
        let here = std::env::temp_dir();
        assert!(add(&home, "bad", "x", &here, "").is_err() && add(&home, "* * * * *", "x", &here, "root").is_err());
        let id = add(&home, "30 9 * * *", "check the build", &here, "").unwrap();
        let at = Local.with_ymd_and_hms(2026, 12, 23, 9, 30, 5).unwrap();
        assert_eq!(due(&home, at).iter().map(|s| s.id).collect::<Vec<_>>(), [id]);
        assert!(due(&home, at).is_empty());
        assert!(list(&home).contains("check the build"));
        assert!(!remove(&home, id).unwrap() && remove(&home, id).is_err());
        let tab = crontab_with("0 1 * * * backup\nold # stabia-scheduler\n", Some("/a b/stabia"));
        assert_eq!(tab, "0 1 * * * backup\n* * * * * '/a b/stabia' schedule tick >/dev/null 2>&1 # stabia-scheduler\n");
        assert_eq!(crontab_with(&tab, None), "0 1 * * * backup\n");
        assert!(task_xml(r"C:\a & b\stabia.exe").contains("a &amp; b"));
        std::fs::remove_dir_all(home).unwrap();
    }
}
