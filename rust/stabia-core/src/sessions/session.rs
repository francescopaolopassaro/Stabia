/// A single agent conversation session — its state, messages, and metadata.
/// Equivalent to the C# `Session` class from KodinnCli.Core.Sessions.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::super::llm::{ChatMessage, UsageStats};
use super::super::permissions::PermissionPolicy;

/// State of a session lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Copy)]
pub enum SessionState {
    /// Initial state before first turn.
    New,
    /// Active conversation in progress.
    Active,
    /// Paused/suspended but restored later.
    Suspended,
    /// Completed or ended.
    Ended,
}

/// A single session with all its context and metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    /// Unique session identifier (ULID-based).
    pub id: String,
    /// Human-readable title derived from first user message.
    pub title: String,
    /// Current active provider/model for this session.
    pub current_provider_id: Option<String>,
    /// Current model identifier for this session.
    pub current_model_id: Option<String>,
    /// Messages exchanged in this session (truncated for memory efficiency).
    pub messages: Vec<ChatMessage>,
    /// Permission policy applied during this session.
    pub permission_policy: PermissionPolicy,
    /// When the session was created.
    pub created_at: DateTime<Utc>,
    /// When the session was last active.
    pub updated_at: DateTime<Utc>,
    /// Whether this session has been saved/restored.
    pub is_persistent: bool,
    /// Current usage stats for this session.
    pub usage: UsageStats,
    /// Current state of the session.
    pub state: SessionState,
}

impl Session {
    /// Create a new session with default settings.
    pub fn new(title: impl Into<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            title: title.into(),
            current_provider_id: None,
            current_model_id: None,
            messages: Vec::new(),
            permission_policy: PermissionPolicy::default(),
            created_at: now,
            updated_at: now,
            is_persistent: false,
            usage: UsageStats::default(),
            state: SessionState::New,
        }
    }

    /// Add a message to this session's history.
    pub fn add_message(&mut self, message: ChatMessage) {
        self.messages.push(message);
        self.updated_at = Utc::now();
        if self.state == SessionState::New {
            self.state = SessionState::Active;
        }
    }

    /// Update the token usage statistics.
    pub fn update_usage(&mut self, stats: UsageStats) {
        self.usage.prompt_tokens += stats.prompt_tokens;
        self.usage.completion_tokens += stats.completion_tokens;
        self.usage.total_tokens = self.usage.prompt_tokens + self.usage.completion_tokens;
    }

    /// Set the active provider and model.
    pub fn set_active_provider(&mut self, provider_id: &str, model_id: &str) {
        self.current_provider_id = Some(provider_id.to_string());
        self.current_model_id = Some(model_id.to_string());
    }
}
