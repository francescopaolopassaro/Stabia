/// Concrete storage operations — directory paths, session folders, log rotation, history DB, JSONL reader/writer.
/// Equivalent to the C# classes in KodinnCli.Core.Storage:
/// - `AppPaths` → [`FilePaths`]
/// - `SessionFolder` → [`SessionFolder`]
/// - `LogFileManager` → [`LogFileManager`]
/// - `UsageHistoryStore` → [`UsageHistoryStore`]
/// - `HistoryRecorder` → [`HistoryRecorder`]
///
/// Each struct carries doc comments referencing its C# counterpart.

use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::types::*;
use crate::llm::ChatRole;

// ============================================================================
// FilePaths (a.k.a. AppPaths)
// ============================================================================

impl FilePaths {
    /// Get a reference to the underlying ProjectDirs.
    #[allow(dead_code)] // public API consumers may need this
    pub fn project_dirs(&self) -> &directories::ProjectDirs {
        &self.pd
    }
}

// ============================================================================
// SessionFolder
// ============================================================================

/// Represents one agent's conversation folder under [`FilePaths::data_dir()`].
///
/// Equivalent to the C# `SessionFolder` class from `KodinnCli.Core.Storage`.
/// The agent's id names the directory — not the session's id, and the two differ.
/// [`SessionId`](crate::sessions::Session::id) is "this session's own identity" while the
/// agent id is stable across resuming and re-wiring.
#[derive(Debug, Clone)]
pub struct SessionFolder {
    /// Full path to the agent's directory.
    dir: PathBuf,
    /// The agent id that names this directory.
    agent_id: String,
}

impl SessionFolder {
    /// Create a new session folder under the given paths for the specified agent.
    /// Equivalent to `new(paths: AppPaths, agentId: str)`.
    pub fn new(paths: &FilePaths, agent_id: &str) -> Self {
        let dir = paths.for_session(agent_id);
        Self {
            dir,
            agent_id: agent_id.to_string(),
        }
    }

    /// The full path to this session's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path to context.json — the resume file rewritten whole each turn.
    pub fn context_path(&self) -> PathBuf {
        self.dir.join("context.json")
    }

    /// Path to transcript.jsonl — scrollback, one JSON object per line.
    /// Note: C# uses "transcript.jsonl" but the original spec mentioned "transcript.json".
    /// We follow the C# convention of jsonl for streaming transcripts.
    pub fn transcript_path(&self) -> PathBuf {
        self.dir.join("transcript.jsonl")
    }

    /// Path to history.jsonl — append-only history archive.
    pub fn history_path(&self) -> PathBuf {
        self.dir.join("history.jsonl")
    }

    /// Path to session.json — the small header every listing reads.
    pub fn header_path(&self) -> PathBuf {
        self.dir.join("session.json")
    }

    /// Directory for images attached to the context.
    pub fn images_dir(&self) -> PathBuf {
        self.dir.join("images")
    }

    /// Write content atomically via temp-file + rename.
    ///
    /// Equivalent to `SessionFolder.WriteAtomic(string path, string content)`.
    /// The temp file is a sibling (not in system temp) so the rename is atomic on both platforms.
    pub fn write_atomic(path: &Path, content: &str) -> anyhow::Result<()> {
        let tmp = path.with_extension(".tmp");
        std::fs::write(&tmp, content)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Read file text, returning None if absent or unreadable.
    ///
    /// Equivalent to `SessionFolder.ReadOrNull(string path)`.
    /// Absent and unreadable return the same value because callers handle both identically.
    pub fn read_or_null(path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    /// List all agent ids under the logs directory (top-level only, no recursion).
    ///
    /// Equivalent to `SessionFolder.AgentIdsUnder(AppPaths paths)`.
    pub fn list_agent_ids(paths: &FilePaths) -> Vec<String> {
        let logs_dir = paths.logs_dir();
        if !logs_dir.is_dir() {
            return vec![];
        }

        match std::fs::read_dir(&logs_dir) {
            Ok(entries) => entries
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().to_str().map(String::from))
                .collect(),
            Err(_) => vec![],
        }
    }
}

// ============================================================================
// LogFileManager
// ============================================================================

/// Manages per-agent log files under `logs/<agent_id>/<job_id>.{log,stdout,stderr}`.
///
/// Equivalent to the C# `LogFileManager` class from `KodinnCli.Core.Storage`.
/// One directory per agent for its whole life — keyed on the stable agent id so everything
/// an agent ever logged lands together.
///
/// Log I/O is diagnostic and best-effort — write failures must not be treated as job failures.
#[derive(Debug, Clone)]
pub struct LogFileManager {
    paths: FilePaths,
    /// Parent agent ids, outermost first. Empty for a top-level session.
    ancestry: Vec<String>,
    /// Concurrency gate per log file path.
    locks: Arc<Mutex<HashMap<PathBuf, tokio::sync::Semaphore>>>,
}

impl LogFileManager {
    /// Create a manager for top-level session logging (no parent ancestry).
    pub fn new(paths: FilePaths) -> Self {
        Self {
            paths,
            ancestry: Vec::new(),
            locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Create a manager for a sub-agent nested under a parent agent id.
    /// Returns a new instance rather than mutating — concurrent spawns share state.
    pub fn under_parent(&self, parent_agent_id: &str) -> Self {
        let mut new_ancestry = self.ancestry.clone();
        new_ancestry.push(parent_agent_id.to_string());
        Self {
            paths: self.paths.clone(),
            ancestry: new_ancestry,
            locks: self.locks.clone(),
        }
    }

    /// Where this manager's tree lives.
    pub fn logs_dir(&self) -> PathBuf {
        self.paths.logs_dir()
    }

    /// Directory an agent's logs go to — ancestry then its own id.
    pub fn dir_for(&self, agent_id: &str) -> PathBuf {
        let mut base = self.paths.logs_dir();
        for part in &self.ancestry {
            base.push(part);
        }
        base.push(agent_id);
        base
    }

    /// Full path for a specific stream (log, stdout, stderr).
    pub fn path_for(&self, agent_id: &str, job_id: &str, stream: &str) -> PathBuf {
        let mut path = self.dir_for(agent_id);
        path.push(format!("{}.{}", job_id, stream));
        path
    }

    /// Append text to a log stream asynchronously with per-file locking.
    ///
    /// Keyed by path so different jobs writing different files proceed in parallel.
    /// Equivalent to `LogFileManager.AppendAsync(...)`.
    pub async fn append_async(
        &self,
        agent_id: &str,
        job_id: &str,
        stream: &str,
        text: &str,
    ) -> anyhow::Result<()> {
        let path = self.path_for(agent_id, job_id, stream);

        // Ensure parent directories exist
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        // Get or create semaphore for this path
        let sem = {
            let mut map = self.locks.lock().await;
            map.entry(path.clone())
                .or_insert_with(|| tokio::sync::Semaphore::new(1))
                .clone()
        };

        // Acquire permit before writing
        let _permit = sem.acquire().await?;
        drop(sem); // Release semaphore handle from the map

        // Open in append mode
        let file = File::options()
            .create(true)
            .append(true)
            .open(&path)?;
        let mut writer = BufWriter::new(file);
        use std::io::Write;
        writeln!(writer, "{}", text)?;
        writer.flush()?;

        Ok(())
    }

    /// Read entire log content, returning empty string if file doesn't exist.
    pub async fn read_async(&self, agent_id: &str, job_id: &str, stream: &str) -> String {
        let path = self.path_for(agent_id, job_id, stream);
        std::fs::read_to_string(&path).unwrap_or_default()
    }

    /// Delete all logs for an agent.
    pub fn delete_agent_logs(&self, agent_id: &str) -> anyhow::Result<()> {
        let dir = self.dir_for(agent_id);
        if dir.is_dir() {
            std::fs::remove_dir_all(&dir)?;
        }
        Ok(())
    }
}

// ============================================================================
// UsageHistoryStore → UsageHistoryStore (Rust)
// ============================================================================

/// Usage history archive: what this installation has actually done, kept across sessions.
///
/// Equivalent to the C# `UsageHistoryStore` class from `KodinnCli.Core.Storage`.
/// A SEPARATE DATABASE FROM RESUME — append-only, never rewritten, the only place
/// "is planner worth spawning" can be answered.
///
/// NOTHING HERE CAN FAIL A SESSION. Every method swallows its own exceptions.
/// WRITES ARE APPEND-ONLY AND FIRE-AND-FORGET.
pub struct UsageHistoryStore {
    db_path: PathBuf,
}

impl UsageHistoryStore {
    /// Create a new store backed by a SQLite database at the given path.
    /// Creates the database and schema if they don't exist.
    pub fn new(paths: &FilePaths) -> Result<Self, anyhow::Error> {
        paths.ensure_created()?;
        let db_path = paths.data_dir().join("history.db");

        let store = Self { db_path };
        store.try_create_schema()?;
        Ok(store)
    }

    fn connection(&self) -> Result<Connection, anyhow::Error> {
        let conn = Connection::open(&self.db_path)?;
        // WAL mode so readers don't block writers, busy_timeout for concurrent access
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; \
             PRAGMA busy_timeout = 3000;",
        )?;
        Ok(conn)
    }

    fn try_create_schema(&self) -> Result<(), anyhow::Error> {
        // Try to open connection; if it fails, schema creation failure means no stats
        // but never a broken app
        let result = (|| -> Result<(), anyhow::Error> {
            let conn = self.connection()?;

            // Sessions table — ONE ROW PER SESSION, UPSERTED
            conn.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS sessions (
                    agent_id         TEXT PRIMARY KEY,
                    working_dir      TEXT,
                    model_id         TEXT,
                    mode             TEXT NOT NULL DEFAULT 'single',
                    input_tokens     INTEGER NOT NULL DEFAULT 0,
                    output_tokens    INTEGER NOT NULL DEFAULT 0,
                    sub_agent_tokens INTEGER NOT NULL DEFAULT 0,
                    turns            INTEGER NOT NULL DEFAULT 0,
                    started_at       TEXT NOT NULL,
                    updated_at       TEXT NOT NULL,
                    cached_input_tokens INTEGER NOT NULL DEFAULT 0,
                    cache_reported   INTEGER NOT NULL DEFAULT 0,
                    cache_written_tokens INTEGER NOT NULL DEFAULT 0,
                    cost             REAL
                );

                CREATE INDEX IF NOT EXISTS idx_sessions_when ON sessions(updated_at);
                CREATE INDEX IF NOT EXISTS idx_sessions_dir  ON sessions(working_dir, updated_at);

                CREATE TABLE IF NOT EXISTS runs (
                    run_id          TEXT PRIMARY KEY,
                    parent_agent_id TEXT NOT NULL,
                    type_name       TEXT NOT NULL,
                    model_id        TEXT,
                    input_tokens    INTEGER NOT NULL DEFAULT 0,
                    output_tokens   INTEGER NOT NULL DEFAULT 0,
                    turns           INTEGER NOT NULL DEFAULT 0,
                    tool_calls      INTEGER NOT NULL DEFAULT 0,
                    outcome         TEXT NOT NULL,
                    started_at      TEXT NOT NULL,
                    duration_ms     INTEGER NOT NULL DEFAULT 0,
                    working_dir     TEXT
                );

                CREATE INDEX IF NOT EXISTS idx_runs_parent ON runs(parent_agent_id);
                CREATE INDEX IF NOT EXISTS idx_runs_type   ON runs(type_name, started_at);

                CREATE TABLE IF NOT EXISTS tool_calls (
                    call_id      TEXT PRIMARY KEY,
                    agent_id     TEXT NOT NULL,
                    tool_name    TEXT NOT NULL,
                    plugin_type  TEXT,
                    outcome      TEXT NOT NULL,
                    duration_ms  INTEGER NOT NULL DEFAULT 0,
                    result_chars INTEGER NOT NULL DEFAULT 0,
                    started_at   TEXT NOT NULL,
                    working_dir  TEXT
                );

                CREATE INDEX IF NOT EXISTS idx_calls_agent ON tool_calls(agent_id);
                CREATE INDEX IF NOT EXISTS idx_calls_tool  ON tool_calls(tool_name, started_at);

                CREATE TABLE IF NOT EXISTS compactions (
                    id              INTEGER PRIMARY KEY AUTOINCREMENT,
                    agent_id        TEXT NOT NULL,
                    at              TEXT NOT NULL,
                    before_tokens   INTEGER NOT NULL,
                    after_tokens    INTEGER NOT NULL,
                    trigger         TEXT NOT NULL,
                    working_dir     TEXT
                );

                CREATE TABLE IF NOT EXISTS permissions (
                    id            INTEGER PRIMARY KEY AUTOINCREMENT,
                    agent_id      TEXT NOT NULL,
                    at            TEXT NOT NULL,
                    kind          TEXT NOT NULL,
                    decision      TEXT NOT NULL,
                    requester     TEXT,
                    working_dir   TEXT,
                    subject       TEXT,
                    flagged       INTEGER
                );

                -- Durable app state that is not config. Config is user's hand-editable file;
                -- this is the app remembering what it has already done.
                CREATE TABLE IF NOT EXISTS app_state (
                    key   TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                "#,
            )?;

            // Add columns for databases that already existed (additive migrations)
            Self::add_column_if_missing(&conn, "sessions", "cached_input_tokens", "INTEGER NOT NULL DEFAULT 0")?;
            Self::add_column_if_missing(&conn, "sessions", "cache_reported", "INTEGER NOT NULL DEFAULT 0")?;
            Self::add_column_if_missing(&conn, "sessions", "cache_written_tokens", "INTEGER NOT NULL DEFAULT 0")?;
            Self::add_column_if_missing(&conn, "sessions", "cost", "REAL")?;
            Self::add_column_if_missing(&conn, "permissions", "subject", "TEXT")?;
            Self::add_column_if_missing(&conn, "permissions", "flagged", "INTEGER")?;

            Ok(())
        })();

        // Schema creation failure must not break the app — swallowed like other methods
        if result.is_err() {
            tracing::warn!("Failed to initialise usage history schema: {:?}", result.err());
        }
        Ok(())
    }

    fn add_column_if_missing(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<(), anyhow::Error> {
        // Probe existing columns
        let rows = conn.query_row(
            &format!("PRAGMA table_info({});", table),
            [],
            |row| -> Result<Vec<String>, anyhow::Error> {
                let columns: Vec<String> = row
                    .get_ref_unwrap::<_, usize>(1)
                    .as_str()?
                    .ok()
                    .unwrap()
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .collect();
                Ok(columns)
            },
        );

        let cols = match rows {
            Ok(c) => c,
            Err(_) => return Ok(()), // Table doesn't exist yet, skip
        };

        if cols.contains(&column.to_string()) {
            return Ok(());
        }

        // Add the column
        conn.execute(&format!("ALTER TABLE {} ADD COLUMN {} {};", table, column, decl), [])?;
        Ok(())
    }

    fn stamp(t: DateTime<Utc>) -> String {
        t.to_rfc3339()
    }

    // ---- Writes (fire-and-forget, swallow errors) ----

    /// Records or updates a session. UPSERT, so a session written every turn ends with one row
    /// holding its final totals.
    pub fn save_session(&self, record: &SessionRecord) {
        if let Err(e) = (|| -> anyhow::Result<()> {
            let conn = self.connection()?;
            conn.execute(
                r#"INSERT INTO sessions
                    (agent_id, working_dir, model_id, mode, input_tokens, output_tokens,
                     sub_agent_tokens, turns, started_at, updated_at,
                     cached_input_tokens, cache_reported, cache_written_tokens, cost)
                   VALUES ($id, $dir, $model, $mode, $in, $out, $sub, $turns, $started, $updated,
                           $cached, $creported, $cwritten, $cost)
                   ON CONFLICT(agent_id) DO UPDATE SET
                       working_dir = excluded.working_dir,
                       model_id = excluded.model_id,
                       mode = excluded.mode,
                       input_tokens = excluded.input_tokens,
                       output_tokens = excluded.output_tokens,
                       sub_agent_tokens = excluded.sub_agent_tokens,
                       turns = excluded.turns,
                       updated_at = excluded.updated_at,
                       cached_input_tokens = excluded.cached_input_tokens,
                       cache_reported = excluded.cache_reported,
                       cache_written_tokens = excluded.cache_written_tokens,
                       cost = excluded.cost;"#,
                params![
                    record.agent_id,
                    (&record.working_dir).map(|s| s.as_str()).unwrap_or(""),
                    (&record.model_id).map(|s| s.as_str()).unwrap_or(""),
                    &record.mode,
                    record.input_tokens,
                    record.output_tokens,
                    record.sub_agent_tokens,
                    record.turns,
                    Self::stamp(record.started_at),
                    Self::stamp(record.updated_at),
                    record.cached_input_tokens,
                    if record.cache_reported { 1 } else { 0 },
                    record.cache_written_tokens,
                    record.cost.unwrap_or(0.0),
                ],
            )?;
            Ok(())
        })() {
            tracing::warn!("Failed to save session record: {}", e);
        }
    }

    /// Reads a durable app-state value, or None when it has never been written.
    pub fn get_state(&self, key: &str) -> Option<String> {
        let result = (|| -> anyhow::Result<Option<String>> {
            let conn = self.connection()?;
            let value: Option<String> = conn
                .query_row(
                    "SELECT value FROM app_state WHERE key = ?",
                    [key],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(value)
        })();

        result.unwrap_or(None)
    }

    /// Writes a durable app-state value, replacing any previous one.
    pub fn set_state(&self, key: &str, value: &str) {
        if let Err(e) = (|| -> anyhow::Result<()> {
            let conn = self.connection()?;
            conn.execute(
                "INSERT INTO app_state (key, value) VALUES (?, ?) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value;",
                params![key, value],
            )?;
            Ok(())
        })() {
            tracing::warn!("Failed to set app state: {}", e);
        }
    }

    /// Records a finished sub-agent run. Written once, by the parent, at completion.
    pub fn save_run(&self, record: &RunRecord) {
        if let Err(e) = (|| -> anyhow::Result<()> {
            let conn = self.connection()?;
            conn.execute(
                r#"INSERT OR REPLACE INTO runs
                    (run_id, parent_agent_id, type_name, model_id, input_tokens, output_tokens,
                     turns, tool_calls, outcome, started_at, duration_ms, working_dir)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);"#,
                params![
                    record.run_id,
                    record.parent_agent_id,
                    record.type_name,
                    record.model_id.as_deref(),
                    record.input_tokens,
                    record.output_tokens,
                    record.turns,
                    record.tool_calls,
                    &record.outcome,
                    Self::stamp(record.started_at),
                    record.duration_ms,
                    record.working_dir.as_deref(),
                ],
            )?;
            Ok(())
        })() {
            tracing::warn!("Failed to save run record: {}", e);
        }
    }

    /// Records one tool invocation, from either a session or a child.
    pub fn save_tool_call(&self, record: &ToolCallRecord) {
        if let Err(e) = (|| -> anyhow::Result<()> {
            let conn = self.connection()?;
            conn.execute(
                r#"INSERT OR REPLACE INTO tool_calls
                    (call_id, agent_id, tool_name, plugin_type, outcome, duration_ms,
                     result_chars, started_at, working_dir)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?);"#,
                params![
                    record.call_id,
                    record.agent_id,
                    record.tool_name,
                    record.plugin_type.as_deref(),
                    &record.outcome,
                    record.duration_ms,
                    record.result_chars,
                    Self::stamp(record.started_at),
                    record.working_dir.as_deref(),
                ],
            )?;
            Ok(())
        })() {
            tracing::warn!("Failed to save tool call record: {}", e);
        }
    }

    /// Records a compaction event.
    pub fn save_compaction(&self, record: &CompactionRecord) {
        if let Err(e) = (|| -> anyhow::Result<()> {
            let conn = self.connection()?;
            conn.execute(
                "INSERT INTO compactions (agent_id, at, before_tokens, after_tokens, trigger, working_dir) \
                 VALUES (?, ?, ?, ?, ?, ?);",
                params![
                    record.agent_id,
                    Self::stamp(record.at),
                    record.before_tokens,
                    record.after_tokens,
                    &record.trigger,
                    record.working_dir.as_deref(),
                ],
            )?;
            Ok(())
        })() {
            tracing::warn!("Failed to save compaction record: {}", e);
        }
    }

    /// Records a permission decision.
    pub fn save_permission(&self, record: &PermissionRecord) {
        if let Err(e) = (|| -> anyhow::Result<()> {
            let conn = self.connection()?;
            // Cap subject at 500 chars
            let subject_capped = record.subject.as_ref().and_then(|s| {
                if s.len() > 500 {
                    Some(s[..500].to_string())
                } else {
                    Some(s.clone())
                }
            });
            conn.execute(
                "INSERT INTO permissions (agent_id, at, kind, decision, requester, working_dir, subject, flagged) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?);",
                params![
                    record.session_id,
                    Self::stamp(record.at),
                    format!("{}", record.kind),
                    format!("{}", record.decision),
                    record.requester.as_deref(),
                    record.working_dir.as_deref(),
                    subject_capped.as_deref(),
                    None::<i32>, // flagged not tracked in this simplified version
                ],
            )?;
            Ok(())
        })() {
            tracing::warn!("Failed to save permission record: {}", e);
        }
    }

    /// Deletes everything from the history tables (does not drop tables). Irreversible.
    /// This is the one method that THROWS — silent failure would be worse.
    pub fn clear(&self) -> anyhow::Result<()> {
        let conn = self.connection()?;
        conn.execute_batch(
            "DELETE FROM sessions; \
             DELETE FROM runs; \
             DELETE FROM tool_calls; \
             DELETE FROM compactions; \
             DELETE FROM permissions;",
        )?;
        // Vacuum to reclaim space
        conn.execute_batch("VACUUM;")?;
        Ok(())
    }

    /// How many rows exist, for a confirmation that can say what is at stake.
    pub fn total_rows(&self) -> u64 {
        let result = (|| -> anyhow::Result<u64> {
            let conn = self.connection()?;
            let count: u64 = conn.query_row(
                "SELECT (SELECT COUNT(*) FROM sessions) + \
                        (SELECT COUNT(*) FROM runs) + \
                        (SELECT COUNT(*) FROM tool_calls) + \
                        (SELECT COUNT(*) FROM compactions) + \
                        (SELECT COUNT(*) FROM permissions)",
                [],
                |row| row.get(0),
            )?;
            Ok(count)
        })();

        result.unwrap_or(0)
    }

    // ---- Reads (throw rather than swallow) ----

    /// Sessions updated at or after `since`, newest first.
    pub fn sessions_since(&self, since: DateTime<Utc>) -> anyhow::Result<Vec<SessionRecord>> {
        let conn = self.connection()?;
        let mut stmt = conn.prepare(
            r#"SELECT agent_id, working_dir, model_id, mode, input_tokens, output_tokens,
                      sub_agent_tokens, turns, started_at, updated_at,
                      cached_input_tokens, cache_reported, cache_written_tokens, cost
               FROM sessions WHERE updated_at >= ? ORDER BY updated_at DESC"#,
        )?;

        let mut rows = stmt.query([Self::stamp(since)])?;
        let mut results = Vec::new();

        while let Some(row) = rows.next()? {
            let started_at_str: String = row.get(8)?;
            let updated_at_str: String = row.get(9)?;
            let started_at = DateTime::<Utc>::from_rfc3339(&started_at_str).unwrap_or_default();
            let updated_at = DateTime::<Utc>::from_rfc3339(&updated_at_str).unwrap_or_default();

            results.push(SessionRecord {
                agent_id: row.get(0)?,
                working_dir: row.get::<_, Option<String>>(1)?.filter(|s| !s.is_empty()),
                model_id: row.get::<_, Option<String>>(2)?.filter(|s| !s.is_empty()),
                mode: row.get(3)?,
                input_tokens: row.get(4)?,
                output_tokens: row.get(5)?,
                sub_agent_tokens: row.get(6)?,
                turns: row.get(7)?,
                started_at,
                updated_at,
                cached_input_tokens: row.get(10)?,
                cache_reported: row.get::<_, i32>(11)? != 0,
                cache_written_tokens: row.get(12)?,
                cost: row.get::<_, Option<f64>>(13)?,
            });
        }

        Ok(results)
    }

    /// Runs started at or after `since`.
    pub fn runs_since(&self, since: DateTime<Utc>) -> anyhow::Result<Vec<RunRecord>> {
        let conn = self.connection()?;
        let mut stmt = conn.prepare(
            r#"SELECT run_id, parent_agent_id, type_name, model_id, input_tokens, output_tokens,
                      turns, tool_calls, outcome, started_at, duration_ms, working_dir
               FROM runs WHERE started_at >= ? ORDER BY started_at DESC"#,
        )?;

        let mut rows = stmt.query([Self::stamp(since)])?;
        let mut results = Vec::new();

        while let Some(row) = rows.next()? {
            let started_at_str: String = row.get(9)?;
            let started_at = DateTime::<Utc>::from_rfc3339(&started_at_str).unwrap_or_default();

            results.push(RunRecord {
                run_id: row.get(0)?,
                parent_agent_id: row.get(1)?,
                type_name: row.get(2)?,
                model_id: row.get::<_, Option<String>>(3)?.filter(|s| !s.is_empty()),
                input_tokens: row.get(4)?,
                output_tokens: row.get(5)?,
                turns: row.get(6)?,
                tool_calls: row.get(7)?,
                outcome: row.get(8)?,
                started_at,
                duration_ms: row.get(10)?,
                working_dir: row.get::<_, Option<String>>(11)?.filter(|s| !s.is_empty()),
            });
        }

        Ok(results)
    }

    /// Tool calls started at or after `since`.
    pub fn tool_calls_since(&self, since: DateTime<Utc>) -> anyhow::Result<Vec<ToolCallRecord>> {
        let conn = self.connection()?;
        let mut stmt = conn.prepare(
            r#"SELECT call_id, agent_id, tool_name, plugin_type, outcome, duration_ms,
                      result_chars, started_at, working_dir
               FROM tool_calls WHERE started_at >= ? ORDER BY started_at DESC"#,
        )?;

        let mut rows = stmt.query([Self::stamp(since)])?;
        let mut results = Vec::new();

        while let Some(row) = rows.next()? {
            let started_at_str: String = row.get(7)?;
            let started_at = DateTime::<Utc>::from_rfc3339(&started_at_str).unwrap_or_default();

            results.push(ToolCallRecord {
                call_id: row.get(0)?,
                agent_id: row.get(1)?,
                tool_name: row.get(2)?,
                plugin_type: row.get::<_, Option<String>>(3)?.filter(|s| !s.is_empty()),
                outcome: row.get(4)?,
                duration_ms: row.get(5)?,
                result_chars: row.get(6)?,
                started_at,
                working_dir: row.get::<_, Option<String>>(8)?.filter(|s| !s.is_empty()),
            });
        }

        Ok(results)
    }

    /// Compactions at or after `since`.
    pub fn compactions_since(&self, since: DateTime<Utc>) -> anyhow::Result<Vec<CompactionRecord>> {
        let conn = self.connection()?;
        let mut stmt = conn.prepare(
            r#"SELECT agent_id, at, before_tokens, after_tokens, trigger, working_dir
               FROM compactions WHERE at >= ? ORDER BY at DESC"#,
        )?;

        let mut rows = stmt.query([Self::stamp(since)])?;
        let mut results = Vec::new();

        while let Some(row) = rows.next()? {
            let at_str: String = row.get(1)?;
            let at = DateTime::<Utc>::from_rfc3339(&at_str).unwrap_or_default();

            results.push(CompactionRecord {
                agent_id: row.get(0)?,
                at,
                before_tokens: row.get(2)?,
                after_tokens: row.get(3)?,
                trigger: row.get(4)?,
                working_dir: row.get::<_, Option<String>>(5)?.filter(|s| !s.is_empty()),
            });
        }

        Ok(results)
    }
}

// ============================================================================
// HistoryRecorder
// ============================================================================

/// Reads and writes history.jsonl files — one JSON object per line.
///
/// Equivalent to the C# `HistoryRecorder` class from `KodinnCli.Core.Storage`.
/// WHY A SECOND RECORD: `context.json` is rewritten whole on every save, so after a
/// compaction the tool calls, their results and the thinking before it exist nowhere.
/// This file only grows.
///
/// Failures are swallowed — a full disk costs the record, never the turn.
pub struct HistoryRecorder {
    path: PathBuf,
    current_seq: u64,
}

impl HistoryRecorder {
    /// Create a recorder for the given path, counting existing lines.
    /// Equivalent to `new(path: str)` which counts existing lines to preserve sequence.
    pub fn new(path: &Path) -> Self {
        let seq = Self::count_lines(path);
        Self {
            path: path.to_path_buf(),
            current_seq: seq,
        }
    }

    /// Count existing lines in the file for sequence continuity.
    fn count_lines(path: &Path) -> u64 {
        if !path.exists() {
            return 0;
        }
        match File::open(path) {
            Ok(file) => {
                let reader = BufReader::new(file);
                reader.lines().count() as u64
            }
            Err(_) => 0,
        }
    }

    /// Read all lines from a history file, skipping unreadable ones.
    /// Equivalent to `HistoryRecorder.Read(string path)`.
    /// An unreadable line (crash mid-append) is skipped.
    pub fn read_lines(path: &Path) -> Vec<HistoryLine> {
        let mut lines = Vec::new();

        if !path.exists() {
            return lines;
        }

        match File::open(path) {
            Ok(file) => {
                let reader = BufReader::new(file);
                for line_result in reader.lines() {
                    match line_result {
                        Ok(line) => {
                            if line.trim().is_empty() {
                                continue;
                            }
                            match serde_json::from_str::<HistoryLine>(&line) {
                                Ok(parsed) => lines.push(parsed),
                                Err(_) => {
                                    // Skip corrupt lines gracefully
                                    tracing::warn!("Skipping unreadable history line");
                                }
                            }
                        }
                        Err(_) => {
                            // I/O error, skip
                            tracing::warn!("Error reading history line");
                        }
                    }
                }
            }
            Err(_) => {
                tracing::warn!("Cannot open history file: {}", path.display());
            }
        }

        lines
    }

    /// Write lines to a history file, serialising each as JSON on its own line.
    /// Equivalent to the write portion of `HistoryRecorder.Record(...)`.
    pub fn write_lines(path: &Path, lines: &[HistoryLine]) -> anyhow::Result<()> {
        // Ensure parent directory exists
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let file = File::options()
            .create(true)
            .append(true)
            .open(path)?;
        let mut writer = BufWriter::new(file);

        for line in lines {
            let json = serde_json::to_string(line)?;
            writeln!(writer, "{}", json)?;
        }

        writer.flush()?;
        Ok(())
    }

    /// Get just the first line of a history file (for checking continuation metadata).
    /// Equivalent to `HistoryRecorder.First(string path)` — reads only the first line
    /// without loading the whole file.
    pub fn first_line(path: &Path) -> Option<HistoryLine> {
        if !path.exists() {
            return None;
        }

        let file = File::open(path).ok()?;
        let reader = BufReader::new(file);

        for line_result in reader.lines() {
            match line_result {
                Ok(line) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    return serde_json::from_str::<HistoryLine>(&line).ok();
                }
                Err(_) => return None,
            }
        }

        None
    }

    /// Return the path this recorder operates on.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

// ============================================================================
// LogRotation helpers
// ============================================================================

/// Rotate a log file if it exceeds a size limit.
///
/// Equivalent to `LogFileManager.RotateIfNeeded(max_bytes)` from the C# codebase.
/// If the current log exceeds max_bytes, rename with timestamp suffix.
pub fn rotate_if_needed(log_path: &Path, max_bytes: u64) -> anyhow::Result<()> {
    if !log_path.exists() {
        return Ok(());
    }

    let metadata = log_path.metadata()?;
    if metadata.len() <= max_bytes {
        return Ok(());
    }

    // Generate rotated filename with timestamp
    let timestamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let rotated_name = format!("{}.{}.log", log_path.file_stem().unwrap_or_default().to_str().unwrap_or("log"), timestamp);
    let rotated_path = log_path.with_file_name(rotated_name);

    // Rename current log to rotated name
    std::fs::rename(log_path, &rotated_path)?;

    // Create a new empty log file
    File::create(log_path)?;

    Ok(())
}

/// Write a single line to a log file, rotating if needed.
/// Convenience wrapper combining rotation check and append.
pub fn write_log_line(log_path: &Path, line: &str, max_bytes: u64) -> anyhow::Result<()> {
    rotate_if_needed(log_path, max_bytes)?;

    let file = File::options()
        .create(true)
        .append(true)
        .open(log_path)?;
    let mut writer = BufWriter::new(file);
    use std::io::Write;
    writeln!(writer, "{}", line)?;
    writer.flush()?;
    Ok(())
}

// ============================================================================
// UsageRecord (simple token usage snapshot)
// ============================================================================

/// Simple usage record for tracking tokens per session.
/// Equivalent to the C# UsageRecord concept embedded in SessionRecord.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageRecord {
    /// Session identifier.
    pub session_id: String,
    /// Tokens sent to the model.
    pub prompt_tokens: u32,
    /// Tokens generated by the model.
    pub completion_tokens: u32,
    /// Total tokens (prompt + completion).
    pub total_tokens: u32,
    /// Timestamp of this usage snapshot.
    pub timestamp: DateTime<Utc>,
}

impl UsageRecord {
    /// Calculate total tokens.
    pub fn total(&self) -> u32 {
        self.total_tokens
    }
}

