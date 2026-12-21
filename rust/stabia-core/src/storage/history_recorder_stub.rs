// Stabia Core — Storage stub for history recorder.
// Full implementation will mirror C# `HistoryRecorder` from KodinnCli.Core.Storage.
// Records JSON-lines history entries per agent folder (history.jsonl).

use std::path::{Path, PathBuf};

use anyhow::Result;

/// Stub history recorder — appends idempotent history entries to a JSON-lines file.
/// When completed, this will:
/// - Write [`HistoryLine`](super::types::HistoryLine) records to `history.jsonl`
/// - Use sequence numbers for ordering
/// - Deduplicate on weak reference to avoid duplicates
/// - Support last-write-wins for concurrent patterns
#[derive(Debug, Clone)]
pub struct HistoryRecorder {
    history_path: PathBuf,
}

impl HistoryRecorder {
    /// Create a new history recorder targeting the given path.
    pub fn new(history_path: &Path) -> Self {
        Self {
            history_path: history_path.to_path_buf(),
        }
    }

    /// Append a single history line. Returns Ok(()) once written.
    /// Stub: no-op with debug log. Full implementation opens append writer.
    pub async fn append(&self, _line: &str) -> Result<()> {
        tracing::debug!(
            "HistoryRecorder::append — stub called, path={}",
            self.history_path.display()
        );
        Ok(())
    }

    /// Read all lines from the history file.
    /// Stub: returns empty vec. Full implementation uses BufReader + lines().
    pub async fn read_lines(&self) -> Result<Vec<String>> {
        tracing::debug!("HistoryRecorder::read_lines — stub called");
        Ok(vec![])
    }

    /// Check if the history file exists.
    /// Stub: always false. Full implementation checks fs::metadata.
    pub async fn exists(&self) -> bool {
        // TODO: return std::fs::metadata(&self.history_path).is_ok()
        tracing::debug!("HistoryRecorder::exists — stub called");
        false
    }
}
