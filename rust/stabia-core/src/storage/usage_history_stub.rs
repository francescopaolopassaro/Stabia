// Stabia Core — Storage stub for usage history store.
// Full implementation will mirror C# `UsageHistoryStore` from KodinnCli.Core.Storage.
// Provides token usage tracking and analytics via SQLite.

use std::path::PathBuf;

use anyhow::Result;

/// Stub usage history store — tracks token usage across sessions.
/// When completed, this will create a separate SQLite database with tables for:
/// - sessions (aggregated session records)
/// - runs (sub-agent run metadata)  
/// - tool_calls (per-invocation stats)
/// - compactions (context compression events)
/// - permissions (decision audit trail)
/// - app_state (key-value persistence)
#[derive(Debug, Clone)]
pub struct UsageHistoryStore {
    db_path: PathBuf,
}

impl UsageHistoryStore {
    /// Create a new usage history store pointing to the given database path.
    pub fn new(db_path: &std::path::Path) -> Self {
        Self {
            db_path: db_path.to_path_buf(),
        }
    }

    /// Initialize the database schema if it does not exist.
    /// Stub: returns Ok(()). Full implementation creates 7 tables.
    pub async fn init(&self) -> Result<()> {
        // TODO: Create rusqlite connection and run schema migrations
        tracing::debug!("UsageHistoryStore::init — stub called");
        Ok(())
    }

    /// Record a finished session's token usage.
    /// Stub: no-op. Full implementation inserts into `sessions` table.
    pub async fn record_session(&self, _agent_id: &str, _model_id: Option<&str>) -> Result<()> {
        tracing::debug!("UsageHistoryStore::record_session — stub called");
        Ok(())
    }

    /// Append a sub-agent run record.
    /// Stub: no-op. Full implementation inserts into `runs` table.
    pub async fn record_run(&self, _run_id: &str, _parent_agent_id: &str) -> Result<()> {
        tracing::debug!("UsageHistoryStore::record_run — stub called");
        Ok(())
    }

    /// Record a tool invocation outcome.
    /// Stub: no-op. Full implementation inserts into `tool_calls` table.
    pub async fn record_tool_call(&self, _call_id: &str, _tool_name: &str) -> Result<()> {
        tracing::debug!("UsageHistoryStore::record_tool_call — stub called");
        Ok(())
    }

    /// Record a context compaction event.
    /// Stub: no-op. Full implementation inserts into `compactions` table.
    pub async fn record_compaction(
        &self,
        _agent_id: &str,
        _before_tokens: u32,
        _after_tokens: u32,
    ) -> Result<()> {
        tracing::debug!("UsageHistoryStore::record_compaction — stub called");
        Ok(())
    }

    /// Persist a permission decision.
    /// Stub: no-op. Full implementation inserts into `permissions` table.
    pub async fn record_permission(
        &self,
        _session_id: &str,
        _kind: &str,
        _decision: &str,
    ) -> Result<()> {
        tracing::debug!("UsageHistoryStore::record_permission — stub called");
        Ok(())
    }
}
