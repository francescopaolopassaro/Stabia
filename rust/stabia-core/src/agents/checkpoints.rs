//! What the files held before the agent's tools changed them, so a turn can be taken back.
//! Changes made through the shell are not seen.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// A larger file is not kept.
const MAX_BYTES: u64 = 5 * 1024 * 1024;

type Turn = Vec<(PathBuf, Option<Vec<u8>>)>;

#[derive(Debug, Clone, Default)]
pub struct Checkpoints(Arc<Mutex<Vec<Turn>>>);

impl Checkpoints {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Turn>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn begin_turn(&self) {
        let mut turns = self.lock();
        if turns.last().is_none_or(|t| !t.is_empty()) {
            turns.push(Turn::new());
        }
    }

    /// Keeps what `tool` is about to change.
    pub(crate) fn before(&self, root: &Path, tool: &str, arguments: &Value) {
        let keys: &[&str] = match tool {
            "file_write" | "file_replace" => &["file"],
            "delete_file" => &["path"],
            "rename_file" => &["source", "destination"],
            _ => return,
        };
        for path in keys.iter().filter_map(|k| arguments[*k].as_str()).map(|p| root.join(p)) {
            let held = match std::fs::metadata(&path) {
                Ok(m) if m.is_file() && m.len() <= MAX_BYTES => match std::fs::read(&path) {
                    Ok(bytes) => Some(bytes),
                    Err(_) => continue,
                },
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => continue,
            };
            let mut turns = self.lock();
            if turns.is_empty() {
                turns.push(Turn::new());
            }
            if let Some(turn) = turns.last_mut() {
                // The first state of the turn is the one to go back to.
                if !turn.iter().any(|(p, _)| *p == path) {
                    turn.push((path, held));
                }
            }
        }
    }

    /// Puts back the files of the last turn that changed any. Returns what was done.
    pub fn revert(&self) -> Result<Vec<String>, String> {
        let turn = {
            let mut turns = self.lock();
            while turns.last().is_some_and(Vec::is_empty) {
                turns.pop();
            }
            turns.pop().ok_or("no file change to take back")?
        };
        let mut done = Vec::new();
        for (path, held) in turn.into_iter().rev() {
            let shown = path.display().to_string();
            let result = match &held {
                Some(bytes) => std::fs::write(&path, bytes).map(|()| format!("restored {shown}")),
                None => match std::fs::remove_file(&path) {
                    Ok(()) => Ok(format!("removed {shown}")),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => Err(e),
                },
            };
            done.push(result.unwrap_or_else(|e| format!("could not restore {shown}: {e}")));
        }
        Ok(done)
    }
}
