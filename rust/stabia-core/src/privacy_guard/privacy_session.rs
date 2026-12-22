// Thread-safe session that maps unique placeholders to original sensitive values.
// Use with PrivacyAnalyzer to mask PII before sending to AI, then restore original values client-side.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Represents a single placeholder-to-original mapping in a session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlaceholderEntry {
    pub original_value: String,
    pub category: String,
    pub placeholder: String,
}

/// Redacted view of a session entry: placeholder + category only — never the original value.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionSummaryItem {
    pub placeholder: String,
    pub category: String,
}

/// Result of a restore operation with the restored text and count of replaced placeholders.
#[derive(Debug, Clone, PartialEq)]
pub struct RestoreResult {
    pub text: String,
    pub restored_count: usize,
}

/// Read-only interface for a privacy session.
pub trait IReadOnlySession {
    fn count(&self) -> usize;
    fn get_entry(&self, placeholder: &str) -> Option<PlaceholderEntry>;
    fn get_all(&self) -> BTreeMap<String, PlaceholderEntry>;
    fn summary(&self) -> Vec<SessionSummaryItem>;
    fn restore(&self, text: &str) -> String;
    fn restore_detailed(&self, text: &str) -> RestoreResult;
}

/// Thread-safe session.
pub struct PrivacySession {
    inner: Arc<Mutex<PrivacySessionInner>>,
}

#[derive(Serialize, Deserialize)]
struct SessionJson {
    counter: i32,
    entries: Vec<EntryJson>,
}

#[derive(Serialize, Deserialize)]
struct EntryJson {
    placeholder: String,
    original_value: String,
    category: String,
}

struct PrivacySessionInner {
    map: HashMap<String, PlaceholderEntry>,
    value_index: HashMap<String, String>,
    counter: AtomicUsize,
}

impl PrivacySession {
    pub fn new() -> Self {
        PrivacySession {
            inner: Arc::new(Mutex::new(PrivacySessionInner {
                map: HashMap::new(),
                value_index: HashMap::new(),
                counter: AtomicUsize::new(0),
            })),
        }
    }

    /// Adds or retrieves a placeholder for the given value. Reuses the same placeholder for duplicate values.
    fn add_entry(&self, category: &str, original_value: &str) -> String {
        let mut inner = self.inner.lock().unwrap();
        if let Some(existing_placeholder) = inner.value_index.get(original_value) {
            return existing_placeholder.clone();
        }
        let id = inner.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let placeholder = format!("[PG_{}]", id);
        let entry = PlaceholderEntry {
            original_value: original_value.to_string(),
            category: category.to_string(),
            placeholder: placeholder.clone(),
        };
        inner.map.insert(placeholder.clone(), entry);
        inner.value_index.insert(original_value.to_string(), placeholder.clone());
        placeholder
    }

    pub fn add_or_get(&self, category: &str, original_value: &str) -> String {
        self.add_entry(category, original_value)
    }

    /// Replaces all placeholders in the given text with their original values.
    pub fn restore(&self, text: &str) -> String {
        let inner = self.inner.lock().unwrap();
        self.restore_simple(text, &inner)
    }

    fn restore_simple(&self, text: &str, inner: &PrivacySessionInner) -> String {
        if text.is_empty() || inner.map.is_empty() {
            return text.to_string();
        }
        let mut result = String::new();
        let bytes = text.as_bytes();
        let len = bytes.len();
        let mut i = 0;
        while i < len {
            if bytes[i] == b'[' && i + 4 < len && bytes[i+1..i+4].eq_ignore_ascii_case(b"pg_") {
                // Look for closing ]
                let mut j = i + 4;
                while j < len && bytes[j] != b']' {
                    j += 1;
                }
                if j < len {
                    let placeholder = &text[i..j+1];
                    if inner.map.contains_key(placeholder) {
                        result.push_str(&inner.map[placeholder].original_value);
                        i = j + 1;
                        continue;
                    }
                }
            }
            let Some(ch) = text[i..].chars().next() else { break };
            result.push(ch);
            i += ch.len_utf8();
        }
        result
    }

    /// Replaces all placeholders and returns both the restored text and count.
    pub fn restore_detailed(&self, text: &str) -> RestoreResult {
        let inner = self.inner.lock().unwrap();
        if text.is_empty() || inner.map.is_empty() {
            return RestoreResult { text: text.to_string(), restored_count: 0 };
        }
        let mut count = 0usize;
        let mut result = String::new();
        let bytes = text.as_bytes();
        let len = bytes.len();
        let mut i = 0;
        while i < len {
            if bytes[i] == b'[' && i + 4 < len && bytes[i+1..i+4].eq_ignore_ascii_case(b"pg_") {
                let mut j = i + 4;
                while j < len && bytes[j] != b']' {
                    j += 1;
                }
                if j < len {
                    let placeholder = &text[i..j+1];
                    if let Some(entry) = inner.map.get(placeholder) {
                        result.push_str(&entry.original_value);
                        count += 1;
                        i = j + 1;
                        continue;
                    }
                }
            }
            let Some(ch) = text[i..].chars().next() else { break };
            result.push(ch);
            i += ch.len_utf8();
        }
        RestoreResult { text: result, restored_count: count }
    }

    pub fn get_entry(&self, placeholder: &str) -> Option<PlaceholderEntry> {
        let inner = self.inner.lock().unwrap();
        inner.map.get(placeholder).cloned()
    }

    pub fn get_all(&self) -> BTreeMap<String, PlaceholderEntry> {
        let inner = self.inner.lock().unwrap();
        inner.map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub fn summary(&self) -> Vec<SessionSummaryItem> {
        let inner = self.inner.lock().unwrap();
        inner.map.iter().map(|(k, v)| SessionSummaryItem {
            placeholder: k.clone(),
            category: v.category.clone(),
        }).collect()
    }

    pub fn merge_from(&self, other: &PrivacySession) {
        let mut inner_self = self.inner.lock().unwrap();
        let other_inner = other.inner.lock().unwrap();
        for (value, placeholder) in &other_inner.value_index {
            if !inner_self.value_index.contains_key(value) {
                if let Some(entry) = other_inner.map.get(placeholder) {
                    inner_self.map.insert(placeholder.clone(), entry.clone());
                    inner_self.value_index.insert(value.clone(), placeholder.clone());
                }
            }
        }
    }

    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.map.clear();
        inner.value_index.clear();
        inner.counter.store(0, Ordering::Relaxed);
    }

    pub fn to_json(&self) -> String {
        let inner = self.inner.lock().unwrap();
        let json = SessionJson {
            counter: inner.counter.load(Ordering::Relaxed) as i32,
            entries: inner.map.values().map(|e| EntryJson {
                placeholder: e.placeholder.clone(),
                original_value: e.original_value.clone(),
                category: e.category.clone(),
            }).collect(),
        };
        serde_json::to_string(&json).unwrap_or_default()
    }

    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        let session_data: SessionJson = serde_json::from_str(json)?;
        let inner = PrivacySessionInner {
            map: session_data.entries.iter().map(|e| {
                (e.placeholder.clone(), PlaceholderEntry {
                    original_value: e.original_value.clone(),
                    category: e.category.clone(),
                    placeholder: e.placeholder.clone(),
                })
            }).collect(),
            value_index: session_data.entries.iter().map(|e| {
                (e.original_value.clone(), e.placeholder.clone())
            }).collect(),
            counter: AtomicUsize::new(session_data.counter.max(0) as usize),
        };
        Ok(PrivacySession { inner: Arc::new(Mutex::new(inner)) })
    }

    pub fn import_from_json(&self, json: &str) -> Result<(), serde_json::Error> {
        let other = Self::from_json(json)?;
        self.merge_from(&other);
        Ok(())
    }
}

impl Default for PrivacySession {
    fn default() -> Self {
        Self::new()
    }
}

impl IReadOnlySession for PrivacySession {
    fn count(&self) -> usize {
        let inner = self.inner.lock().unwrap();
        inner.map.len()
    }
    fn get_entry(&self, placeholder: &str) -> Option<PlaceholderEntry> {
        let inner = self.inner.lock().unwrap();
        inner.map.get(placeholder).cloned()
    }
    fn get_all(&self) -> BTreeMap<String, PlaceholderEntry> {
        let inner = self.inner.lock().unwrap();
        inner.map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
    fn summary(&self) -> Vec<SessionSummaryItem> {
        let inner = self.inner.lock().unwrap();
        inner.map.iter().map(|(k, v)| SessionSummaryItem {
            placeholder: k.clone(),
            category: v.category.clone(),
        }).collect()
    }
    fn restore(&self, text: &str) -> String {
        let inner = self.inner.lock().unwrap();
        self.restore_simple(text, &inner)
    }
    fn restore_detailed(&self, text: &str) -> RestoreResult {
        let inner = self.inner.lock().unwrap();
        if text.is_empty() || inner.map.is_empty() {
            return RestoreResult { text: text.to_string(), restored_count: 0 };
        }
        let mut count = 0usize;
        let mut result = String::new();
        let bytes = text.as_bytes();
        let len = bytes.len();
        let mut i = 0;
        while i < len {
            if bytes[i] == b'[' && i + 4 < len && bytes[i+1..i+4].eq_ignore_ascii_case(b"pg_") {
                let mut j = i + 4;
                while j < len && bytes[j] != b']' {
                    j += 1;
                }
                if j < len {
                    let placeholder = &text[i..j+1];
                    if let Some(entry) = inner.map.get(placeholder) {
                        result.push_str(&entry.original_value);
                        count += 1;
                        i = j + 1;
                        continue;
                    }
                }
            }
            let Some(ch) = text[i..].chars().next() else { break };
            result.push(ch);
            i += ch.len_utf8();
        }
        RestoreResult { text: result, restored_count: count }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_add_and_restore() {
        let session = PrivacySession::new();
        let placeholder = session.add_or_get("Email", "test@example.com");
        assert_eq!(placeholder, "[PG_1]");

        let masked = "Contact [PG_1] for info";
        let restored = session.restore(masked);
        assert_eq!(restored, "Contact test@example.com for info");
    }

    #[test]
    fn test_duplicate_values_reuse_placeholder() {
        let session = PrivacySession::new();
        let p1 = session.add_or_get("Email", "dup@test.com");
        let p2 = session.add_or_get("Phone", "dup@test.com");
        assert_eq!(p1, p2);
    }

    #[test]
    fn test_restore_detailed_counts() {
        let session = PrivacySession::new();
        session.add_or_get("Email", "alice@test.com");
        session.add_or_get("Phone", "+1234567890");
        
        let text = "[PG_1][PG_2][PG_1]";
        let result = session.restore_detailed(text);
        assert_eq!(result.restored_count, 3);
        assert_eq!(result.text, "alice@test.com+1234567890alice@test.com");
    }

    #[test]
    fn test_summary_no_leaks() {
        let session = PrivacySession::new();
        session.add_or_get("Email", "secret@example.com");
        
        let summary = session.summary();
        assert_eq!(summary.len(), 1);
        // Verify original value is NOT in summary
        let s = &summary[0];
        assert_eq!(s.placeholder, "[PG_1]");
        assert_eq!(s.category, "Email");
        assert!(!s.placeholder.contains("secret"));
    }

    #[test]
    fn test_to_json_roundtrip() {
        let session = PrivacySession::new();
        session.add_or_get("Email", "json@test.com");
        
        let json = session.to_json();
        let restored_session = PrivacySession::from_json(&json).expect("Failed to parse JSON");
        
        let result = restored_session.restore("[PG_1]");
        assert_eq!(result, "json@test.com");
    }

    #[test]
    fn test_clear() {
        let session = PrivacySession::new();
        session.add_or_get("Email", "clear@test.com");
        assert_eq!(session.count(), 1);
        session.clear();
        assert_eq!(session.count(), 0);
        assert_eq!(session.restore("[PG_1]"), "[PG_1]");
    }

    #[test]
    fn test_merge() {
        let s1 = PrivacySession::new();
        let s2 = PrivacySession::new();
        s2.add_or_get("Email", "merge@test.com");
        s2.add_or_get("Phone", "+000");
        
        s1.merge_from(&s2);
        assert_eq!(s1.count(), 2);
        assert_eq!(s1.restore("[PG_1]"), "merge@test.com");
        assert_eq!(s1.restore("[PG_2]"), "+000");
    }

    #[test]
    fn test_iro_session_interface() {
        let session = PrivacySession::new();
        session.add_or_get("CategoryA", "value1");
        
        let read_only: &dyn IReadOnlySession = &session;
        assert_eq!(read_only.count(), 1);
        assert!(read_only.get_entry("[PG_1]").is_some());
        assert_eq!(read_only.restore("[PG_1]"), "value1");
    }

    #[test]
    fn test_restore_handles_missing_placeholders() {
        let session = PrivacySession::new();
        session.add_or_get("Name", "Zoë");
        assert_eq!(session.restore("città: [PG_1] è qui"), "città: Zoë è qui");
        assert_eq!(session.restore_detailed("perché [PG_1]").text, "perché Zoë");
        session.clear();
        // Only PG_1 was added, try restoring PG_99
        assert_eq!(session.restore("[PG_99]"), "[PG_99]");
    }
}
