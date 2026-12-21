// Stabia Core — Cross-platform application paths and session folder management.
// Equivalent to the C# `AppPaths` / `SessionFolder` from KodinnCli.Core.Storage.

pub mod types;
pub mod storage_ops;
pub mod log_manager;
pub mod usage_history;
pub mod history_recorder;
pub mod transcript_recorder;

// Re-exports from types
pub use types::{
    AppPaths, SessionFolder, AppSetting,
    HistoryKind, HistoryLine,
    SessionRecord, RunRecord, ToolCallRecord, CompactionRecord,
    PermissionKind, PermissionDecision, PermissionRecord,
    DailyUsageStats, UsageEntry, EventRecord, StorageError, StorageResult,
};

// Re-exports from storage_ops
pub use storage_ops::{
    FilePaths, rotate_if_needed, write_log_line, UsageRecord,
};

// Re-exports from log_manager
pub use log_manager::LogFileManager;

// Re-exports from usage_history
pub use usage_history::UsageHistoryStore;

// Re-exports from history_recorder
pub use history_recorder::HistoryRecorder;

// Re-exports from transcript_recorder
pub use transcript_recorder::TranscriptRecorder;
