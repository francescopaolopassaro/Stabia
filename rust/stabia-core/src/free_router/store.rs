//! Keys, settings, usage and pauses, in a SQLite file shared by every session.
//! API keys are written encrypted (see `crate::secrets`).

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::discovery::DiscoveredSet;
use crate::secrets;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredKey {
    pub id: String,
    pub provider: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub api_key: String,
    /// Fills `{name}` placeholders of the provider's URL, e.g. `accountId`.
    #[serde(default)]
    pub settings: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub enabled: bool,
    /// Restricts the key to these models; empty means all.
    #[serde(default)]
    pub models: Vec<String>,
}

impl StoredKey {
    pub fn new(provider: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            provider: provider.into(),
            api_key: api_key.into(),
            enabled: true,
            ..Default::default()
        }
    }
}

pub struct UsageRow {
    pub id: i64,
    pub origin: String,
    pub key_id: String,
    pub model: String,
    pub tokens: u64,
    pub at: DateTime<Utc>,
}

pub struct Store {
    db: Mutex<Connection>,
}

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS keys (id TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (name TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS discovered (provider TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS cooldowns (id TEXT PRIMARY KEY, until INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS usage (id INTEGER PRIMARY KEY AUTOINCREMENT, origin TEXT NOT NULL,
    key_id TEXT NOT NULL, model TEXT NOT NULL, tokens INTEGER NOT NULL, at INTEGER NOT NULL);
";

fn day_ago() -> i64 {
    (Utc::now() - chrono::Duration::days(1)).timestamp_millis()
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(TABLES)?;
        let store = Self { db: Mutex::new(db) };
        store.seal_clear_keys()?;
        Ok(store)
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Encrypts keys written before encryption existed.
    fn seal_clear_keys(&self) -> rusqlite::Result<()> {
        for key in self.rows()? {
            if !key.api_key.is_empty() && !secrets::is_sealed(&key.api_key) {
                self.save_key(&key)?;
            }
        }
        Ok(())
    }

    pub fn keys(&self) -> rusqlite::Result<Vec<StoredKey>> {
        let mut keys = self.rows()?;
        for key in &mut keys {
            match secrets::open(&key.api_key) {
                Ok(clear) => key.api_key = clear,
                Err(e) => {
                    tracing::warn!("free router: {}: {e}", key.provider);
                    key.api_key.clear();
                    key.enabled = false;
                }
            }
        }
        Ok(keys)
    }

    /// The keys as they are on disk.
    fn rows(&self) -> rusqlite::Result<Vec<StoredKey>> {
        let db = self.db();
        let mut query = db.prepare("SELECT json FROM keys ORDER BY rowid")?;
        let rows = query.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| serde_json::from_str(&r.ok()?).ok()).collect())
    }

    pub fn save_key(&self, key: &StoredKey) -> rusqlite::Result<()> {
        let mut stored = key.clone();
        if !stored.api_key.is_empty() && !secrets::is_sealed(&stored.api_key) {
            // Better not saved at all than saved in clear.
            stored.api_key = secrets::seal(&stored.api_key)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        }
        let json = serde_json::to_string(&stored).unwrap_or_default();
        self.db().execute(
            "INSERT INTO keys (id, json) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET json = ?2",
            params![key.id, json],
        )?;
        Ok(())
    }

    pub fn remove_key(&self, id: &str) -> rusqlite::Result<()> {
        let db = self.db();
        db.execute("DELETE FROM keys WHERE id = ?1", [id])?;
        db.execute("DELETE FROM usage WHERE key_id = ?1", [id])?;
        Ok(())
    }

    pub fn setting(&self, name: &str) -> Option<String> {
        self.db()
            .query_row("SELECT value FROM settings WHERE name = ?1", [name], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, name: &str, value: &str) -> rusqlite::Result<()> {
        self.db().execute(
            "INSERT INTO settings (name, value) VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET value = ?2",
            params![name, value],
        )?;
        Ok(())
    }

    pub fn discovered(&self, provider: &str) -> Option<DiscoveredSet> {
        let json: String = self
            .db()
            .query_row("SELECT json FROM discovered WHERE provider = ?1", [provider], |r| r.get(0))
            .ok()?;
        serde_json::from_str(&json).ok()
    }

    pub fn put_discovered(&self, provider: &str, set: &DiscoveredSet) -> rusqlite::Result<()> {
        let json = serde_json::to_string(set).unwrap_or_default();
        self.db().execute(
            "INSERT INTO discovered (provider, json) VALUES (?1, ?2) ON CONFLICT(provider) DO UPDATE SET json = ?2",
            params![provider, json],
        )?;
        Ok(())
    }

    pub fn append_usage(&self, origin: &str, key_id: &str, model: &str, tokens: u64, at: DateTime<Utc>) -> rusqlite::Result<()> {
        let db = self.db();
        db.execute(
            "INSERT INTO usage (origin, key_id, model, tokens, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![origin, key_id, model, tokens as i64, at.timestamp_millis()],
        )?;
        db.execute("DELETE FROM usage WHERE at < ?1", [day_ago()])?;
        Ok(())
    }

    pub fn usage_after(&self, id: i64) -> rusqlite::Result<Vec<UsageRow>> {
        let db = self.db();
        let mut query = db.prepare(
            "SELECT id, origin, key_id, model, tokens, at FROM usage WHERE id > ?1 AND at >= ?2 ORDER BY id",
        )?;
        let rows = query.query_map([id, day_ago()], |r| {
            Ok(UsageRow {
                id: r.get(0)?,
                origin: r.get(1)?,
                key_id: r.get(2)?,
                model: r.get(3)?,
                tokens: r.get::<_, i64>(4)? as u64,
                at: Utc.timestamp_millis_opt(r.get(5)?).single().unwrap_or_else(Utc::now),
            })
        })?;
        rows.collect()
    }

    pub fn put_cooldown(&self, id: &str, until: DateTime<Utc>) -> rusqlite::Result<()> {
        self.db().execute(
            "INSERT INTO cooldowns (id, until) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET until = ?2",
            params![id, until.timestamp_millis()],
        )?;
        Ok(())
    }

    pub fn delete_cooldown(&self, id: &str) -> rusqlite::Result<()> {
        self.db().execute("DELETE FROM cooldowns WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn cooldowns(&self) -> rusqlite::Result<Vec<(String, DateTime<Utc>)>> {
        let db = self.db();
        db.execute("DELETE FROM cooldowns WHERE until <= ?1", [Utc::now().timestamp_millis()])?;
        let mut query = db.prepare("SELECT id, until FROM cooldowns")?;
        let rows = query.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows
            .filter_map(Result::ok)
            .filter_map(|(id, ms)| Some((id, Utc.timestamp_millis_opt(ms).single()?)))
            .collect())
    }
}
