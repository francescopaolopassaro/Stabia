//! What the command line can ask without opening the interface: the log, the hooks.

use std::io::Write;
use std::sync::Mutex;

use stabia_core::permissions::{PermissionRulesStore, TrustState};

use crate::settings;

/// A log larger than this starts again, keeping one earlier file.
const MOST_LOG: u64 = 2 << 20;

fn file() -> std::path::PathBuf {
    settings::home().join("logs").join("stabia.log")
}

/// Keeps warnings, and with `STABIA_LOG=info|debug|trace` more than that, in the user's folder.
pub fn start_log() {
    let path = file();
    let Some(folder) = path.parent() else { return };
    if std::fs::create_dir_all(folder).is_err() {
        return;
    }
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MOST_LOG) {
        let _ = std::fs::rename(&path, path.with_extension("old.log"));
    }
    let Ok(log) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
    let level = std::env::var("STABIA_LOG").ok().and_then(|l| l.parse().ok()).unwrap_or(tracing::Level::WARN);
    let _ = tracing_subscriber::fmt().with_max_level(level).with_ansi(false).with_writer(Mutex::new(log)).try_init();
}

/// `stabia logs`: the last lines, and where they are.
pub fn logs(lines: usize) -> String {
    let path = file();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    let shown = all[all.len().saturating_sub(lines)..].join("\n");
    let _ = std::io::stdout().flush();
    if shown.is_empty() {
        format!("Nothing logged yet ({}). STABIA_LOG=debug logs more.", path.display())
    } else {
        format!("{shown}\n— {}", path.display())
    }
}

/// `stabia hooks`: the user's hooks and whether this folder's run; `add` and `remove` as in `/hooks`.
pub fn hooks(words: &[String]) -> Result<String, String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["list"] => {}
        ["add", event, matcher, command @ ..] if !command.is_empty() => {
            let matcher = if *matcher == "*" { "" } else { matcher };
            crate::parity::add_hook(&settings::home(), event, matcher, &command.join(" "))?;
        }
        ["remove", event, number] => crate::parity::remove_hook(&settings::home(), event, number.parse().unwrap_or(0))?,
        _ => return Err("hooks [list | add EVENT TOOL|* COMMAND | remove EVENT N]".into()),
    }
    let root = std::env::current_dir().map_err(|e| e.to_string())?;
    let home = settings::home();
    let rules = PermissionRulesStore::open(home.join("permissions.json"));
    crate::parity::hooks_text(&home, &root, rules.trust(&root) == TrustState::Trusted)
}

/// `stabia mcp`: the same words as `/mcp`.
pub fn mcp(words: &[String]) -> Result<String, String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    crate::market::mcp_words(&settings::home(), if words == ["list"] { &[] } else { &words })
}
