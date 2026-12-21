/// Process-wide session management — creation, listing, persistence of sessions.
/// Equivalent to the C# `SessionManager` class from KodinnCli.Core.Sessions (1457 lines).

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension, Connection, Row};
use serde::{Deserialize, Serialize};

use super::session::{Session, SessionState};
use crate::permissions::PermissionPolicy;
use crate::config::ConfigStore;

/// Manages the lifecycle and persistence of all sessions in this process.
pub struct SessionManager {
    /// SQLite connection for session persistence (cross-platform, bundled driver).
    db_conn: Connection,
    /// Shared configuration store.
    config_store: ConfigStore,
}

impl SessionManager {
    pub fn new(data_dir: &std::path::Path) -> Result<Self> {
        let db_path = data_dir.join("sessions.db");
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(db_path)?;
        Self::init_schema(&conn)?;

        Ok(Self {
            db_conn: conn,
            config_store: ConfigStore::new(),
        })
    }

    /// Initialize the SQLite schema with required tables.
    fn init_schema(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL DEFAULT 'Untitled',
                current_provider_id TEXT,
                current_model_id TEXT,
                permission_policy INTEGER NOT NULL DEFAULT 0,
                is_persistent INTEGER NOT NULL DEFAULT 0,
                prompt_tokens INTEGER NOT NULL DEFAULT 0,
                completion_tokens INTEGER NOT NULL DEFAULT 0,
                total_tokens INTEGER NOT NULL DEFAULT 0,
                state INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                tool_call_id TEXT,
                timestamp TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id);
            ",
        )?;
        Ok(())
    }

    /// Create a new session and persist it to SQLite.
    pub fn create_session(&mut self, title: impl Into<String>) -> Result<Session> {
        let mut session = Session::new(title.into());
        self.save_session(&session)?;
        Ok(session)
    }

    /// List all sessions known to this manager, ordered by last update (newest first).
    pub fn list_sessions(&self) -> Result<Vec<Session>> {
        let mut stmt = self.db_conn.prepare(
            "SELECT id, title, current_provider_id, current_model_id, 
                    permission_policy, is_persistent, prompt_tokens, completion_tokens, total_tokens,
                    state, created_at, updated_at
             FROM sessions ORDER BY updated_at DESC"
        )?;

        let rows = stmt.query_map(params!(), |row| {
            Self::row_to_session(row).map_err(|e| anyhow::anyhow!("{}", e))
        })?;

        let mut sessions = Vec::new();
        for row in rows {
            sessions.push(row.map_err(|e| anyhow::anyhow!("{}", e))?);
        }
        Ok(sessions)
    }

    /// Load a specific session by its ID. Returns None if not found.
    pub fn get_session(&self, session_id: &str) -> Result<Option<Session>> {
        let mut stmt = self.db_conn.prepare(
            "SELECT id, title, current_provider_id, current_model_id,
                    permission_policy, is_persistent, prompt_tokens, completion_tokens, total_tokens,
                    state, created_at, updated_at
             FROM sessions WHERE id = ?1"
        )?;

        let opt = stmt.query_row(params![session_id], |row| {
            Self::row_to_session(row)
        }).optional()?;

        Ok(opt)
    }

    /// Save (upsert) a session into persistent storage.
    pub fn save_session(&self, session: &Session) -> Result<()> {
        self.db_conn.execute(
            "INSERT OR REPLACE INTO sessions 
             (id, title, current_provider_id, current_model_id, permission_policy, 
              is_persistent, prompt_tokens, completion_tokens, total_tokens, 
              state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                session.id,
                session.title,
                session.current_provider_id,
                session.current_model_id,
                session.permission_policy as i32,
                session.is_persistent as i32,
                session.usage.prompt_tokens,
                session.usage.completion_tokens,
                session.usage.total_tokens,
                session.state as i32,
                session.created_at.to_rfc3339(),
                session.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Append a message to the messages table.
    pub fn add_message(&self, session_id: &str, message: &crate::llm::ChatMessage) -> Result<()> {
        self.db_conn.execute(
            "INSERT INTO messages (session_id, role, content, tool_call_id, timestamp)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                session_id,
                format!("{}", message.role),
                &message.content,
                message.tool_call_id.as_deref(),
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Clear all messages for a session (keeps session metadata intact).
    pub fn clear_messages(&self, session_id: &str) -> Result<()> {
        self.db_conn.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )?;
        Ok(())
    }

    /// Restore previous messages from SQLite back into a session object.
    pub fn restore_messages(&self, session_id: &str) -> Result<Vec<crate::llm::ChatMessage>> {
        let mut stmt = self.db_conn.prepare(
            "SELECT role, content, tool_call_id FROM messages 
             WHERE session_id = ?1 ORDER BY id ASC"
        )?;

        let mut messages = Vec::new();
        for row_result in stmt.query_map(params![session_id], |row| {
            let role_str: String = row.get(0)?;
            let content: String = row.get(1)?;
            let tool_call_id: Option<String> = row.get(2)?;
            
            let role = match role_str.as_str() {
                "system" => crate::llm::ChatRole::System,
                "user" => crate::llm::ChatRole::User,
                "assistant" => crate::llm::ChatRole::Assistant,
                "tool" => crate::llm::ChatRole::Tool,
                _ => crate::llm::ChatRole::User,
            };

            Ok(crate::llm::ChatMessage {
                role,
                content,
                tool_call_id,
            })
        })? {
            messages.push(row_result?);
        }

        Ok(messages)
    }

    /// Delete a session entirely from persistent storage.
    pub fn delete_session(&self, session_id: &str) -> Result<()> {
        self.db_conn.execute(
            "DELETE FROM messages WHERE session_id = ?1; DELETE FROM sessions WHERE id = ?1",
            params![session_id],
        )?;
        Ok(())
    }

    /// Convert a database row into a Session object.
    fn row_to_session(row: &Row) -> Result<Session, rusqlite::Error> {
        use chrono::NaiveDateTime;

        let id: String = row.get(0)?;
        let title: String = row.get(1)?;
        let provider_id: Option<String> = row.get(2)?;
        let model_id: Option<String> = row.get(3)?;
        let perm_policy: PermissionPolicy = unsafe { std::mem::transmute(row.get::<_, i32>(4)?) };
        let is_persistent: bool = row.get(5)?;
        let prompt_tokens: u32 = row.get(6)?;
        let completion_tokens: u32 = row.get(7)?;
        let total_tokens: u32 = row.get(8)?;
        let state_int: i32 = row.get(9)?;
        let created_at_raw: String = row.get(10)?;
        let updated_at_raw: String = row.get(11)?;

        let created_at = DateTime::<Utc>::from_naive_utc_and_offset(
            NaiveDateTime::parse_from_rfc3339(&created_at_raw).unwrap_or_default().naive_utc(),
            Utc,
        );
        let updated_at = DateTime::<Utc>::from_naive_utc_and_offset(
            NaiveDateTime::parse_from_rfc3339(&updated_at_raw).unwrap_or_default().naive_utc(),
            Utc,
        );

        let state = match state_int {
            0 => SessionState::New,
            1 => SessionState::Active,
            2 => SessionState::Suspended,
            3 => SessionState::Ended,
            _ => SessionState::New,
        };

        Ok(Session {
            id,
            title,
            current_provider_id: provider_id,
            current_model_id: model_id,
            messages: Vec::new(), // populated via restore_messages later
            permission_policy: perm_policy,
            created_at,
            updated_at,
            is_persistent,
            usage: crate::llm::UsageStats {
                prompt_tokens,
                completion_tokens,
                total_tokens,
            },
            state,
        })
    }
}
