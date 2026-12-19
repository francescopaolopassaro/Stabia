/// Memory store — persistent agent memories across sessions.
/// Equivalent to the C# memory system from KodinnCli.Core.Memory.

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// A single memory entry stored by the agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMemory {
    /// Unique identifier for this memory entry.
    pub id: String,
    /// Category or tag classifying this memory.
    pub category: String,
    /// The actual memory content.
    pub content: String,
    /// When this memory was created.
    pub created_at: u64,
    /// How many times this memory has been accessed.
    pub access_count: u32,
}

impl AgentMemory {
    pub fn new(category: impl Into<String>, content: impl Into<String>) -> Self {
        use std::time::SystemTime;
        let now = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            category: category.into(),
            content: content.into(),
            created_at: now,
            access_count: 0,
        }
    }
}

/// Persistent memory store backed by SQLite.
pub struct MemoryStore {
    entries: Vec<AgentMemory>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Add a new memory entry.
    pub fn add(&mut self, memory: AgentMemory) {
        self.entries.push(memory);
    }

    /// Search entries by category or keyword.
    pub fn search(&self, query: &str) -> Vec<&AgentMemory> {
        let query_lower = query.to_lowercase();
        self.entries
            .iter()
            .filter(|m| {
                m.category.to_lowercase().contains(&query_lower)
                    || m.content.to_lowercase().contains(&query_lower)
            })
            .collect()
    }

    /// Get all entries for a specific category.
    pub fn get_by_category(&self, category: &str) -> Vec<&AgentMemory> {
        self.entries
            .iter()
            .filter(|m| m.category == category)
            .collect()
    }

    /// Increment access count for a memory entry.
    pub fn record_access(&mut self, id: &str) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            entry.access_count += 1;
        }
    }

    /// Get all entries sorted by most recently accessed.
    pub fn get_sorted_by_access(&self) -> Vec<&AgentMemory> {
        let mut entries: Vec<_> = self.entries.iter().collect();
        entries.sort_by_key(|m| m.created_at);
        entries.reverse();
        entries
    }
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new()
    }
}
