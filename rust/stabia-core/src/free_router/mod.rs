//! Free tiers of many providers behind one provider that does not stop. Ported from
//! `Kodinn.FreeRouter`: `engine` chooses the routes, `wizard` sets up keys and answers
//! `/freerouter`.
//!
//! Not ported: the per-key concurrency gate (Kodinn CLI does not use it). Keys saved by
//! Kodinn CLI are in a LiteDB file, which is not read: they are added again.

pub mod catalog;
pub mod discovery;
mod engine;
pub mod limits;
pub mod state;
pub mod store;
pub mod wizard;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant, SystemTime};

use chrono::Utc;

pub use catalog::{ModelEntry, ProviderEntry, Snapshot, UpdateStatus};
pub use engine::{resolve_base_url, Needs, Route, RouteOptions, RouteStrategy};
pub(crate) use engine::Wait;
pub use store::StoredKey;

use discovery::DiscoveredSet;
use state::RouterState;
use store::Store;

pub const DB_FILE: &str = "freerouter.sqlite";
const MODELS_MAX_AGE_HOURS: i64 = 12;
const PULL_EVERY: Duration = Duration::from_secs(1);
const FALLBACK_WINDOW: u64 = 64_000;

pub struct FreeRouter {
    store: Store,
    catalog_dirs: Vec<PathBuf>,
    catalog_stamp: Mutex<Vec<Option<(SystemTime, u64)>>>,
    catalog_url: String,
    catalog: RwLock<Arc<Snapshot>>,
    state: Mutex<RouterState>,
    discovered: Mutex<HashMap<String, Option<DiscoveredSet>>>,
    /// Marks this process's usage rows, so that only others' are read back.
    origin: String,
    last_usage: AtomicI64,
    pulled: Mutex<Option<Instant>>,
    client: reqwest::Client,
    /// The last provider and model that answered, for the hand-over note.
    pub(crate) last_served: Mutex<Option<(String, String)>>,
}

impl FreeRouter {
    pub fn open(dir: &Path) -> Result<Self, String> {
        let store = Store::open(&dir.join(DB_FILE)).map_err(|e| e.to_string())?;
        let catalog_dirs = catalog::folders(dir);
        let catalog_stamp = catalog::stamp(&catalog_dirs);
        // Without a catalog the router still opens: the download can bring one.
        let snapshot = Snapshot::load(&catalog_dirs).unwrap_or_else(|e| {
            tracing::warn!("free router: {e}");
            Snapshot::default()
        });
        let router = Self {
            catalog: RwLock::new(Arc::new(snapshot)),
            catalog_dirs,
            catalog_stamp: Mutex::new(catalog_stamp),
            catalog_url: std::env::var("KODINN_FREEROUTER_CATALOG_URL")
                .unwrap_or_else(|_| catalog::DEFAULT_CATALOG_URL.into()),
            store,
            state: Mutex::default(),
            discovered: Mutex::default(),
            origin: uuid::Uuid::new_v4().to_string(),
            last_usage: AtomicI64::new(0),
            pulled: Mutex::default(),
            client: crate::llm::http::client(),
            last_served: Mutex::default(),
        };
        router.pull(true);
        Ok(router)
    }

    /// Like `open`, setting aside a database that cannot be read.
    pub fn open_or_recover(dir: &Path) -> Result<Self, String> {
        Self::open(dir).or_else(|first| {
            let db = dir.join(DB_FILE);
            if !db.is_file() {
                return Err(first);
            }
            let aside = dir.join(format!("{DB_FILE}.unreadable-{}", Utc::now().format("%Y%m%d-%H%M%S")));
            std::fs::rename(&db, aside).map_err(|_| first)?;
            Self::open(dir)
        })
    }

    pub fn default_dir() -> PathBuf {
        dirs::home_dir().unwrap_or_default().join(".stabia").join("freerouter")
    }

    pub fn catalog(&self) -> Arc<Snapshot> {
        self.catalog.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn state(&self) -> MutexGuard<'_, RouterState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn keys(&self) -> Vec<StoredKey> {
        self.store.keys().unwrap_or_default()
    }

    pub fn enabled(&self) -> bool {
        self.store.setting("enabled").as_deref() != Some("false")
    }

    pub fn set_enabled(&self, on: bool) -> Result<(), String> {
        self.store
            .set_setting("enabled", if on { "true" } else { "false" })
            .map_err(|e| e.to_string())
    }

    pub fn strategy(&self) -> RouteStrategy {
        self.store
            .setting("strategy")
            .and_then(|s| RouteStrategy::parse(&s))
            .unwrap_or_default()
    }

    pub fn set_strategy(&self, strategy: RouteStrategy) -> Result<(), String> {
        self.store
            .set_setting("strategy", strategy.name())
            .map_err(|e| e.to_string())
    }

    /// Reads the catalog files again. A broken file leaves the current catalog in use.
    pub fn reload_catalog(&self) -> Result<String, String> {
        let snapshot = Snapshot::load(&self.catalog_dirs)?;
        let version = snapshot.version.clone();
        *self.catalog.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(snapshot);
        Ok(version)
    }

    fn reload_if_changed(&self) {
        let stamp = catalog::stamp(&self.catalog_dirs);
        {
            let mut last = self.catalog_stamp.lock().unwrap_or_else(|e| e.into_inner());
            if *last == stamp {
                return;
            }
            *last = stamp;
        }
        if let Err(e) = self.reload_catalog() {
            tracing::warn!("free router: {e}");
        }
    }

    /// Takes in what other sessions used and paused.
    fn pull(&self, force: bool) {
        {
            let mut pulled = self.pulled.lock().unwrap_or_else(|e| e.into_inner());
            if !force && pulled.is_some_and(|at| at.elapsed() < PULL_EVERY) {
                return;
            }
            *pulled = Some(Instant::now());
        }
        self.reload_if_changed();
        let rows = self.store.usage_after(self.last_usage.load(Ordering::Relaxed));
        let pauses = self.store.cooldowns().unwrap_or_default();
        let mut state = self.state();
        for row in rows.unwrap_or_default() {
            self.last_usage.fetch_max(row.id, Ordering::Relaxed);
            // On the first pull nothing is in memory yet, our own rows included.
            if force || row.origin != self.origin {
                state.record_usage(&row.key_id, &row.model, row.tokens, row.at);
            }
        }
        for (id, until) in pauses {
            state.import_cool(id, until);
        }
    }

    fn discovered(&self, provider: &str) -> Option<DiscoveredSet> {
        self.discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(provider.to_string())
            .or_insert_with(|| self.store.discovered(provider))
            .clone()
    }

    fn put_discovered(&self, provider: &str, set: DiscoveredSet) {
        if let Err(e) = self.store.put_discovered(provider, &set) {
            tracing::warn!("free router: could not save the models of {provider}: {e}");
        }
        self.discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(provider.to_string(), Some(set));
    }

    /// The catalog's models of a provider, corrected by what it last listed.
    pub fn models_of(&self, provider: &str) -> Vec<ModelEntry> {
        let baseline: Vec<ModelEntry> = self.catalog().models_of(provider).cloned().collect();
        match self.discovered(provider) {
            Some(set) if !set.models.is_empty() => discovery::merge(provider, baseline, &set),
            _ => baseline,
        }
    }

    async fn fetch_models(&self, provider: &ProviderEntry, key: &StoredKey) -> Option<DiscoveredSet> {
        let url = format!("{}/models", resolve_base_url(provider, key).ok()?);
        let mut request = self.client.get(url).timeout(Duration::from_secs(30));
        if !key.api_key.is_empty() {
            request = request.bearer_auth(&key.api_key);
        }
        let text = request.send().await.ok()?.error_for_status().ok()?.text().await.ok()?;
        discovery::parse_model_list(&text)
    }

    /// Re-reads `/models` of the providers with a key, and of those that publish their list
    /// to anyone. Returns how many were read.
    pub async fn refresh_models(&self, only: Option<&str>, force: bool) -> usize {
        let snapshot = self.catalog();
        let keys = self.keys();
        let wanted = |p: &ProviderEntry| {
            p.routable()
                && only.is_none_or(|o| o == p.id)
                && (force
                    || self.discovered(&p.id).is_none_or(|s| {
                        (Utc::now() - s.at).num_hours() >= MODELS_MAX_AGE_HOURS
                    }))
        };
        let jobs: Vec<(ProviderEntry, Vec<StoredKey>)> = snapshot
            .providers
            .iter()
            .filter(|p| wanted(p))
            .filter_map(|p| {
                let own: Vec<StoredKey> =
                    keys.iter().filter(|k| k.enabled && k.provider == p.id).cloned().collect();
                let public = p.access.as_deref().is_some_and(|a| a.eq_ignore_ascii_case("public-list"))
                    && p.base_url.as_deref().is_some_and(|u| !u.contains('{'));
                let tries = match (own.is_empty(), public) {
                    (false, _) => own,
                    (true, true) => vec![StoredKey::new(p.id.clone(), "")],
                    (true, false) => return None,
                };
                Some((p.clone(), tries))
            })
            .collect();
        let reads: Vec<_> = jobs.into_iter().map(|(p, tries)| self.read_models(p, tries)).collect();
        use futures::StreamExt;
        futures::stream::iter(reads)
            .buffer_unordered(8)
            .filter(|read| std::future::ready(*read))
            .count()
            .await
    }

    /// The first key that answers is enough: the list is the same for all.
    async fn read_models(&self, provider: ProviderEntry, keys: Vec<StoredKey>) -> bool {
        for key in &keys {
            if let Some(set) = self.fetch_models(&provider, key).await {
                self.put_discovered(&provider.id, set);
                return true;
            }
        }
        false
    }

    pub async fn update_catalog(&self) -> UpdateStatus {
        let current = self.catalog().version.clone();
        match catalog::download(&self.client, &self.catalog_url, &self.catalog_dirs[0], &current).await {
            Ok(Some(snapshot)) => {
                let version = snapshot.version.clone();
                *self.catalog.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(snapshot);
                UpdateStatus::Updated(version)
            }
            Ok(None) => UpdateStatus::UpToDate(current),
            Err(e) => UpdateStatus::Failed(e),
        }
    }

    /// Updates the catalog and the model lists now and every twelve hours, while the router lives.
    pub fn start_auto_update(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let router = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(router) = router.upgrade() {
                router.update_catalog().await;
                router.refresh_models(None, false).await;
                drop(router);
                tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
            }
        })
    }

    pub fn has_keys(&self) -> bool {
        self.keys().iter().any(|k| k.enabled)
    }

    /// The context window to assume: the median of the connected models that use tools.
    pub fn suggested_window(&self) -> u64 {
        let mut providers: Vec<String> =
            self.keys().into_iter().filter(|k| k.enabled).map(|k| k.provider).collect();
        providers.sort();
        providers.dedup();
        let mut windows: Vec<u64> = providers
            .iter()
            .flat_map(|p| self.models_of(p))
            .filter(|m| m.tools)
            .filter_map(|m| m.context_window.filter(|w| *w > 0))
            .collect();
        windows.sort_unstable();
        windows
            .get(windows.len() / 2)
            .map_or(FALLBACK_WINDOW, |w| (*w).clamp(32_000, 128_000))
    }
}
