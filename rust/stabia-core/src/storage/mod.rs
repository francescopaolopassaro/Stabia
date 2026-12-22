// Stabia Core — Storage subsystem.
// Port of KodinnCli.Core.Storage: AppPaths, session folders, logging, usage history, transcripts.

pub mod types;
pub mod storage_ops;
pub mod log_manager;

// Stub modules — full implementations follow parity gates
#[path = "usage_history_stub.rs"]
pub mod usage_history;
#[path = "history_recorder_stub.rs"]
pub mod history_recorder;
#[path = "transcript_recorder_stub.rs"]
pub mod transcript_recorder;

// Re-exports from types
pub use types::{
    AppSetting,
    HistoryKind, HistoryLine,
    SessionRecord, RunRecord, ToolCallRecord, CompactionRecord,
    PermissionKind, PermissionDecision, PermissionRecord,
    DailyUsageStats, UsageEntry, EventRecord, StorageError, StorageResult,
    FilePaths,
};

// Re-exports from storage_ops
pub use storage_ops::{rotate_if_needed, write_log_line, UsageRecord};

// Re-exports from log_manager
pub use log_manager::LogFileManager;

/// Cross-platform application paths — convenience re-export of [`FilePaths`].
/// Equivalent to the C# `AppPaths` class.
pub use types::FilePaths as AppPaths;

/// Session folder layout for a given agent id.
/// Provides paths for session.json, context.json, images/, and transcript files.
/// Equivalent to the C# `SessionFolder` struct.
#[derive(Debug, Clone)]
pub struct SessionFolder {
    /// This session's own folder.
    pub dir: std::path::PathBuf,
    /// Base data directory for all sessions.
    pub base_dir: std::path::PathBuf,
    /// Agent identifier used as subdirectory name.
    pub agent_id: String,
    /// Path to the agent's main session log.
    pub session_path: std::path::PathBuf,
    /// Path to the resume/context state file.
    pub context_path: std::path::PathBuf,
    /// Path to the agent's history archive.
    pub history_path: std::path::PathBuf,
    /// Path to the transcript store.
    pub transcript_path: std::path::PathBuf,
}

impl SessionFolder {
    /// Create a new session folder under the given base directory.
    pub fn new(base_dir: &std::path::Path, agent_id: &str) -> Self {
        let dir = base_dir.join(agent_id);
        Self {
            base_dir: base_dir.to_path_buf(),
            agent_id: agent_id.to_string(),
            session_path: dir.join("session.json"),
            context_path: dir.join("context.json"),
            history_path: dir.join("history.jsonl"),
            transcript_path: dir.join("transcript.jsonl"),
            dir,
        }
    }

    /// Whether the session folder is on disk.
    pub fn exists(&self) -> bool {
        self.dir.is_dir()
    }

    /// Read all lines from a text file, returning None if it does not exist.
    pub fn read_lines(path: &std::path::Path) -> Option<Vec<String>> {
        let file = std::fs::File::open(path).ok()?;
        use std::io::BufRead;
        let reader = std::io::BufReader::new(file);
        Some(reader.lines().filter_map(|l| l.ok()).collect())
    }

    /// Read entire file contents, returning None if it does not exist.
    pub fn read_str(path: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}
