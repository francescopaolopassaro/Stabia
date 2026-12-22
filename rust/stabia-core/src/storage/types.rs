/// Shared types used across the storage module.
/// These mirror the C# types in KodinnCli.Core.Storage, adapted for Rust conventions.

use std::collections::HashMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::super::llm::ChatRole;

// ===========================================================================
// HistoryKind
// ===========================================================================

/// What a [`HistoryLine`] records.
/// Equivalent to `HistoryLine.Kinds` from the C# codebase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryKind {
    #[serde(rename = "message")]
    Message,
    #[serde(rename = "compacted")]
    Compacted,
    #[serde(rename = "cleared")]
    Cleared,
    /// Carries on another agent's history — a resume or model switch mints a new agent, and the
    /// history before it lives in the previous agent's folder. Contains the previous agent id.
    #[serde(rename = "continues")]
    Continues(String),
    /// Where one of this agent's workers came from. Read by a resume, shown nowhere.
    #[serde(rename = "origin")]
    Origin,
}

impl std::fmt::Display for HistoryKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Message => write!(f, "message"),
            Self::Compacted => write!(f, "compacted"),
            Self::Cleared => write!(f, "cleared"),
            Self::Continues(_) => write!(f, "continues"),
            Self::Origin => write!(f, "origin"),
        }
    }
}

// ===========================================================================
// HistoryLine
// ===========================================================================

/// One line of an agent's `history.jsonl`: a message it was given or gave, or a marker.
///
/// Equivalent to the C# `HistoryLine` record from `KodinnCli.Core.Storage`.
/// This type is serialised as JSON-lines — one object per line — and parsed back
/// when reading history files via [`crate::storage::HistoryRecorder::read_lines`].
///
/// Key mappings:
/// - `seq` → position in file (JSON property `q`)
/// - `at` → timestamp
/// - `kind` → what it records
/// - `message` → content for Kind::Message
/// - `role` → role of the message
/// - `worker` → worker mark for Kind::Origin
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryLine {
    #[serde(rename = "q")]
    pub seq: u64,
    #[serde(rename = "at")]
    pub at: DateTime<Utc>,
    #[serde(rename = "k")]
    pub kind: HistoryKind,
    #[serde(rename = "m", default)]
    pub message: Option<String>,
    #[serde(rename = "r", default)]
    pub role: Option<ChatRole>,
    #[serde(rename = "t", default)]
    pub thinking: Option<Vec<String>>,
    #[serde(rename = "w", default)]
    pub worker: Option<String>,
    #[serde(rename = "from", default)]
    pub incoming_origin: Option<String>,
    #[serde(rename = "prev", default)]
    pub previous_agent_id: Option<String>,
}

// ===========================================================================
// SessionRecord
// ===========================================================================

/// One finished session, summarising token usage and metadata.
///
/// Equivalent to the C# `SessionRecord` record from `KodinnCli.Core.Storage`.
/// Persisted by [`UsageHistoryStore`](super::StorageOps) across agent lifetimes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    /// Agent id — the key rows are grouped by.
    pub agent_id: String,
    /// Working directory or None.
    pub working_dir: Option<String>,
    /// Model identifier or None.
    pub model_id: Option<String>,
    /// Working mode ("single", "plan", etc.).
    pub mode: String,
    /// Input tokens sent across the session.
    pub input_tokens: u32,
    /// Output tokens generated across the session.
    pub output_tokens: u32,
    /// Tokens spent inside child agents.
    pub sub_agent_tokens: u32,
    /// Turn count.
    pub turns: u32,
    /// When the session opened.
    pub started_at: DateTime<Utc>,
    /// Last activity — used for pruning.
    pub updated_at: DateTime<Utc>,
    /// Cached input tokens (provider prefix-cache hits).
    #[serde(default)]
    pub cached_input_tokens: u32,
    /// Whether provider reported cache figures.
    #[serde(default)]
    pub cache_reported: bool,
    /// Cache-written tokens (non-zero only on billed providers).
    #[serde(default)]
    pub cache_written_tokens: u32,
    /// Cost reported by the provider, None for local/free.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
}

// ===========================================================================
// RunRecord
// ===========================================================================

/// One sub-agent run, written by the parent upon completion.
/// Equivalent to the C# `RunRecord` record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub run_id: String,
    pub parent_agent_id: String,
    pub type_name: String,
    pub model_id: Option<String>,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub turns: u32,
    pub tool_calls: u32,
    pub outcome: String,
    pub started_at: DateTime<Utc>,
    pub duration_ms: u64,
    pub working_dir: Option<String>,
}

// ===========================================================================
// ToolCallRecord
// ===========================================================================

/// One tool invocation by whichever agent made it.
/// Equivalent to the C# `ToolCallRecord` record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub call_id: String,
    pub agent_id: String,
    pub tool_name: String,
    pub plugin_type: Option<String>,
    pub outcome: String,
    pub duration_ms: u64,
    pub result_chars: u32,
    pub started_at: DateTime<Utc>,
    pub working_dir: Option<String>,
}

// ===========================================================================
// CompactionRecord
// ===========================================================================

/// One compaction event. Equivalent to the C# `CompactionRecord` record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionRecord {
    pub agent_id: String,
    pub at: DateTime<Utc>,
    pub before_tokens: u32,
    pub after_tokens: u32,
    pub trigger: String,
    pub working_dir: Option<String>,
}

// ===========================================================================
// Permission kinds and decisions
// ===========================================================================

/// Categories of permission decisions.
/// Mirrors the distinct values in the C# `PermissionRecord.Kind` field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionKind {
    Shell,
    FileRead,
    FileWrite,
    Http,
    Mcp,
    Tool,
}

impl std::fmt::Display for PermissionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shell => write!(f, "shell"),
            Self::FileRead => write!(f, "file-read"),
            Self::FileWrite => write!(f, "file-write"),
            Self::Http => write!(f, "http"),
            Self::Mcp => write!(f, "mcp"),
            Self::Tool => write!(f, "tool"),
        }
    }
}

/// Resolution of a permission decision.
/// Equivalent to C# `PermissionRecord.Decision` values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionDecision {
    Allowed,
    Denied,
    Silent,
    AutoAllowed,
    AutoRefused,
}

impl std::fmt::Display for PermissionDecision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Allowed => write!(f, "allowed"),
            Self::Denied => write!(f, "denied"),
            Self::Silent => write!(f, "silent"),
            Self::AutoAllowed => write!(f, "auto-allowed"),
            Self::AutoRefused => write!(f, "auto-refused"),
        }
    }
}

// ===========================================================================
// PermissionRecord
// ===========================================================================

/// One permission decision. Equivalent to the C# `PermissionRecord` record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionRecord {
    pub session_id: String,
    pub at: DateTime<Utc>,
    pub kind: PermissionKind,
    pub decision: PermissionDecision,
    pub requester: Option<String>,
    pub working_dir: Option<String>,
    pub subject: Option<String>, // capped at 500 chars in production
}

// ===========================================================================
// DailyUsageStats
// ===========================================================================

/// Aggregated usage statistics for a single day.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyUsageStats {
    /// Total input tokens consumed on this day.
    pub total_input_tokens: u32,
    /// Total output tokens generated on this day.
    pub total_output_tokens: u32,
    /// Total cost reported for this day.
    pub total_cost_usd: f64,
    /// Number of usage entries recorded today.
    pub request_count: u32,
}

// ===========================================================================
// UsageEntry (provider-level token tracking)
// ===========================================================================

/// One provider-reported usage event — tokens and cost per API call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageEntry {
    pub id: String,
    pub provider: String,
    pub model: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub total_cost_usd: f64,
    pub timestamp: DateTime<Utc>,
    #[serde(default = "default_currency")]
    pub currency: String,
}

fn default_currency() -> String { "USD".to_string() }

// ===========================================================================
// EventRecord
// ===========================================================================

/// A buffered event ready to be flushed to the history.jsonl archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRecord {
    pub event_type: String,
    pub data: serde_json::Value,
    pub timestamp: DateTime<Utc>,
}

// ===========================================================================
// StorageError
// ===========================================================================

/// Errors originating from storage subsystems.
#[derive(thiserror::Error, Debug)]
pub enum StorageError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("Configuration error: {0}")]
    Config(String),
    #[error("Log rotation failed: {0}")]
    Rotation(String),
    #[error("Internal error: {0}")]
    Internal(String),
}

/// Convenience alias: `Result<T, StorageError>`.
pub type StorageResult<T> = std::result::Result<T, StorageError>;

impl From<String> for StorageError {
    fn from(s: String) -> Self {
        Self::Internal(s)
    }
}

impl From<&str> for StorageError {
    fn from(s: &str) -> Self {
        Self::Internal(s.to_string())
    }
}

// ===========================================================================
// AppSetting
// ===========================================================================

/// Durable app-state key/value entry. Equivalent to the C# `app_state` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSetting {
    pub key: String,
    pub value: String,
}

// ===========================================================================
// FilePaths
// ===========================================================================

/// Cross-platform application directory roots.
///
/// Equivalent to the C# `AppPaths` class. Uses [`directories::ProjectDirs`] for platform
/// conventions:
/// - **Windows**: `%APPDATA%` / `%LOCALAPPDATA%`
/// - **Linux**: `$XDG_DATA_HOME` (`~/.local/share`)
/// - **macOS**: `~/Library/Application Support`
///
/// Application identifer is `"stabia"` — change it if renaming the product.
#[derive(Debug, Clone)]
pub struct FilePaths {
    pub(super) pd: directories::ProjectDirs,
}

impl FilePaths {
    /// Try to determine the user-writable directory tree. Returns an error when the platform
    /// cannot supply a profile directory.
    pub fn try_new() -> Result<Self, anyhow::Error> {
        let pd = directories::ProjectDirs::from("", "", "stabia")
            .ok_or_else(|| anyhow::anyhow!("Cannot determine user data directory"))?;
        Ok(Self { pd })
    }

    /// Base data directory where sessions and logs live.
    /// Equivalent to C# `AppPaths.DataPath` / `AppPaths.LogsDir` root.
    pub fn data_dir(&self) -> PathBuf {
        self.pd.data_local_dir().to_path_buf()
    }

    /// Directory for log files. Equivalent to C# `AppPaths.LogsDir`
    /// (`Path.Combine(dataDir, "logs")`).
    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir().join("logs")
    }

    /// Configuration directory. Equivalent to C# `AppPaths.ConfigPath`.
    pub fn config_dir(&self) -> PathBuf {
        self.pd.config_dir().to_path_buf()
    }

    /// Session subdirectory for a given agent id.
    /// Equivalent to C# `AppPaths.ForSession(agentId)`.
    pub fn for_session(&self, agent_id: &str) -> PathBuf {
        self.logs_dir().join(agent_id)
    }

    /// Ensure all needed directories exist. Returns Err on I/O failure.
    pub fn ensure_created(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(self.logs_dir())?;
        std::fs::create_dir_all(self.config_dir())?;
        Ok(())
    }

    /// Path to the SQLite history database.
    pub fn history_db_path(&self) -> PathBuf {
        self.data_dir().join("history.db")
    }
}

impl Default for FilePaths {
    fn default() -> Self {
        Self::try_new().expect("Failed to determine user data directory")
    }
}
