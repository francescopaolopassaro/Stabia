//! Which routes to try, in what order, what a failure costs, and how long to wait.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

use super::catalog::{ModelEntry, ProviderEntry};
use super::limits::{allowance_reset, Failure, LimitSnapshot, Rejection};
use super::state::{key_pause, model_pause};
use super::{FreeRouter, StoredKey};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RouteStrategy {
    #[default]
    Intelligence,
    Speed,
    Balanced,
}

impl RouteStrategy {
    pub fn name(self) -> &'static str {
        match self {
            Self::Intelligence => "Intelligence",
            Self::Speed => "Speed",
            Self::Balanced => "Balanced",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        Some(match word.to_lowercase().as_str() {
            "smart" | "intelligence" => Self::Intelligence,
            "fast" | "speed" => Self::Speed,
            "balanced" => Self::Balanced,
            _ => return None,
        })
    }

    fn score(self, m: &ModelEntry) -> i64 {
        match self {
            Self::Speed => m.speed_rank,
            Self::Balanced => m.intelligence_rank + m.speed_rank,
            Self::Intelligence => m.intelligence_rank,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RouteOptions {
    pub strategy: RouteStrategy,
    /// Only these providers; empty means all.
    pub providers: Vec<String>,
    /// `provider/model` or a model id; `None` for any.
    pub model: Option<String>,
    /// How long to wait for a quota before giving up.
    pub patience: Duration,
}

impl Default for RouteOptions {
    fn default() -> Self {
        Self {
            strategy: RouteStrategy::default(),
            providers: Vec::new(),
            model: None,
            patience: Duration::from_secs(600),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Needs {
    pub tools: bool,
    pub vision: bool,
    pub tokens: u64,
}

#[derive(Debug, Clone)]
pub struct Route {
    pub provider: ProviderEntry,
    /// Without the API key when the provider refused it and can do without.
    pub key: StoredKey,
    pub model: ModelEntry,
    pub base_url: String,
}

impl Route {
    pub fn name(&self) -> String {
        format!("{}/{}", self.provider.id, self.model.id)
    }

    pub fn shown(&self) -> String {
        format!("{} · {}", self.provider.name, self.model.id)
    }
}

/// Fills the `{name}` parts of the provider's address with the key's settings.
pub fn resolve_base_url(provider: &ProviderEntry, key: &StoredKey) -> Result<String, String> {
    let mut url = provider
        .base_url
        .clone()
        .ok_or_else(|| format!("{} has no address", provider.name))?;
    for (name, value) in &key.settings {
        let value: String = url::form_urlencoded::byte_serialize(value.trim().as_bytes()).collect();
        if !value.is_empty() {
            url = url.replace(&format!("{{{name}}}"), &value);
        }
    }
    if let Some(start) = url.find('{') {
        let name = url[start + 1..].split('}').next().unwrap_or_default();
        return Err(format!("setting '{name}' is missing for {}", provider.name));
    }
    Ok(url.trim_end_matches('/').to_string())
}

/// Attempts left when nothing states how long to wait.
#[derive(Default)]
pub(crate) struct RetryBudget {
    immediate: u32,
    offline: u32,
}

pub(crate) enum Wait {
    /// Plan again at once.
    Now,
    After(Duration),
    GiveUp,
}

impl FreeRouter {
    pub fn plan(&self, needs: Needs, options: &RouteOptions) -> Vec<Route> {
        self.pull(false);
        let snapshot = self.catalog();
        let keys = self.keys();
        let models: Vec<Vec<ModelEntry>> = keys.iter().map(|k| self.models_of(&k.provider)).collect();
        let now = Utc::now();
        let state = self.state();
        let wanted = options.model.as_deref();
        let (mut routes, mut estimate_only) = (Vec::new(), Vec::new());
        for (key, models) in keys.iter().zip(models) {
            if !key.enabled
                || (!options.providers.is_empty() && !options.providers.contains(&key.provider))
                || state.cooling_until(&key_pause(&key.id), now).is_some()
            {
                continue;
            }
            let Some(provider) = snapshot.provider(&key.provider).filter(|p| p.routable()) else {
                continue;
            };
            if provider.requires_key && key.api_key.trim().is_empty() {
                continue;
            }
            let mut used = key.clone();
            if !provider.requires_key && state.is_anonymous(&key.id) {
                used.api_key.clear();
            }
            let Ok(base_url) = resolve_base_url(provider, &used) else {
                continue;
            };
            for model in models {
                let asked = wanted.is_none_or(|w| {
                    w.eq_ignore_ascii_case(&model.id)
                        || w.eq_ignore_ascii_case(&format!("{}/{}", provider.id, model.id))
                });
                if !asked
                    || (!key.models.is_empty() && !key.models.contains(&model.id))
                    || (needs.tools && !model.tools)
                    || (needs.vision && !model.vision)
                    || model.context_window.is_some_and(|c| c > 0 && needs.tokens > c)
                    || state.route_cooling_until(&key.id, &model.id, now).is_some()
                {
                    continue;
                }
                let room = state.has_room(&key.id, &model, needs.tokens, now);
                let blocked = state.declared_block(&key.id, &model.id, needs.tokens, now).is_some();
                let route = Route {
                    provider: provider.clone(),
                    key: used.clone(),
                    model,
                    base_url: base_url.clone(),
                };
                if room {
                    routes.push(route);
                } else if !blocked {
                    estimate_only.push(route);
                }
            }
        }
        // Our own counting is an estimate: better to try than to stand still.
        if routes.is_empty() {
            routes = estimate_only;
        }
        let (last_key, last_provider) = state.recently_served(now);
        routes.sort_by_cached_key(|r| {
            let stickiness = if last_key == Some(r.key.id.as_str()) {
                0
            } else if last_provider == Some(r.provider.id.as_str()) {
                1
            } else {
                2
            };
            (
                stickiness,
                options.strategy.score(&r.model),
                needs.tools && r.model.tools_verified != Some(true),
                (state.daily_fraction(&r.key.id, &r.model, now) * 10.0).round() as i64,
                state.used(&r.key.id, &r.model.id, now).rpd,
                r.provider.id.clone(),
            )
        });
        routes
    }

    pub(crate) fn is_cooling(&self, route: &Route) -> bool {
        self.state()
            .route_cooling_until(&route.key.id, &route.model.id, Utc::now())
            .is_some()
    }

    pub(crate) fn observe(&self, key_id: &str, model: &str, limits: LimitSnapshot) {
        self.state().observe(key_id, model, limits, Utc::now());
    }

    pub(crate) fn report_success(&self, route: &Route, tokens: u64) {
        let now = Utc::now();
        let cleared = {
            let mut state = self.state();
            let cleared = state.success(&route.key.id, &route.model.id, tokens, now);
            state.served(&route.key.id, &route.provider.id, now);
            state.clear_network_failures();
            cleared
        };
        for id in cleared {
            let _ = self.store.delete_cooldown(&id);
        }
        if let Err(e) = self.store.append_usage(&self.origin, &route.key.id, &route.model.id, tokens, now) {
            tracing::warn!("free router: could not save usage: {e}");
        }
    }

    pub(crate) fn report_failure(&self, route: &Route, failure: &Failure) {
        let now = Utc::now();
        let (key, model) = (route.key.id.as_str(), route.model.id.as_str());
        let mut paused: Vec<(String, DateTime<Utc>)> = Vec::new();
        {
            let mut state = self.state();
            state.note_problem(key, format!("{model}: {}", failure.explain()), now);
            let mut pause = |state: &mut super::state::RouterState, id: String, stated| {
                let until = state.pause(id.clone(), stated, now);
                paused.push((id, until));
            };
            match failure.rejection {
                Rejection::Credential if !route.provider.requires_key => {
                    if route.key.api_key.is_empty() {
                        let stated = failure.retry_after.unwrap_or(TimeDelta::hours(1));
                        pause(&mut state, model_pause(key, model), Some(stated));
                    } else {
                        state.use_anonymous(key);
                    }
                }
                Rejection::Credential => pause(&mut state, key_pause(key), Some(TimeDelta::hours(6))),
                Rejection::Model => {
                    let stated = failure.retry_after.unwrap_or(TimeDelta::hours(6));
                    pause(&mut state, model_pause(key, model), Some(stated));
                }
                Rejection::Request => {}
                Rejection::Network => state.note_network_failure(now),
                Rejection::Upstream if failure.exhausted => {
                    let until = allowance_reset(now, failure.retry_after, &failure.message);
                    let mut ids = vec![model_pause(key, model)];
                    // Two models out of allowance: it is the account's.
                    if state.note_allowance(key, model, now) >= 2 {
                        ids.push(key_pause(key));
                    }
                    for id in ids {
                        state.set_cool(id.clone(), until);
                        paused.push((id, until));
                    }
                }
                Rejection::Upstream => pause(&mut state, model_pause(key, model), failure.retry_after),
            }
        }
        for (id, until) in paused {
            let _ = self.store.put_cooldown(&id, until);
        }
    }

    pub(crate) fn reset_key(&self, key_id: &str) {
        let cleared = self.state().reset(key_id);
        for id in cleared {
            let _ = self.store.delete_cooldown(&id);
        }
    }

    /// The shortest time after which some route may answer.
    pub fn soonest_capacity(&self, needs: Needs, options: &RouteOptions) -> Option<Duration> {
        self.pull(false);
        let keys = self.keys();
        let models: Vec<Vec<ModelEntry>> = keys.iter().map(|k| self.models_of(&k.provider)).collect();
        let now = Utc::now();
        let state = self.state();
        let mut soonest: Option<TimeDelta> = None;
        let mut offer = |wait: TimeDelta| soonest = Some(soonest.map_or(wait, |s| s.min(wait)));
        for (key, models) in keys.iter().zip(models) {
            if !key.enabled || (!options.providers.is_empty() && !options.providers.contains(&key.provider)) {
                continue;
            }
            if let Some(until) = state.cooling_until(&key_pause(&key.id), now) {
                offer(until - now);
                continue;
            }
            for m in models {
                if (!key.models.is_empty() && !key.models.contains(&m.id))
                    || (needs.tools && !m.tools)
                    || (needs.vision && !m.vision)
                {
                    continue;
                }
                if let Some(until) = state.route_cooling_until(&key.id, &m.id, now) {
                    offer(until - now);
                } else if let Some(room) = state.wait_for_room(&key.id, &m, needs.tokens, now) {
                    offer(room);
                }
            }
        }
        soonest.and_then(|d| d.to_std().ok())
    }

    async fn online(&self, options: &RouteOptions) -> bool {
        let snapshot = self.catalog();
        let mut hosts: Vec<String> = self
            .keys()
            .iter()
            .filter(|k| k.enabled && (options.providers.is_empty() || options.providers.contains(&k.provider)))
            .filter_map(|k| resolve_base_url(snapshot.provider(&k.provider)?, k).ok())
            .filter_map(|u| url::Url::parse(&u).ok()?.host_str().map(str::to_string))
            .collect();
        hosts.sort();
        hosts.dedup();
        for host in hosts.iter().take(3) {
            let connect = tokio::net::TcpStream::connect((host.as_str(), 443));
            if matches!(tokio::time::timeout(Duration::from_secs(3), connect).await, Ok(Ok(_))) {
                return true;
            }
        }
        false
    }

    /// What to do when every planned route has failed or none is free.
    pub(crate) async fn next_wait(
        &self,
        needs: Needs,
        options: &RouteOptions,
        left: Duration,
        budget: &mut RetryBudget,
    ) -> Wait {
        if options.patience.is_zero() {
            return Wait::GiveUp;
        }
        let failures = self.state().recent_network_failures(Utc::now());
        if failures >= 2 {
            if self.online(options).await {
                self.state().clear_network_failures();
                budget.immediate += 1;
                if budget.immediate <= 2 {
                    return Wait::Now;
                }
            } else {
                let pause = Duration::from_secs((1 << budget.offline.min(4)).min(10));
                budget.offline += 1;
                return if pause > left { Wait::GiveUp } else { Wait::After(pause) };
            }
        }
        if let Some(wait) = self.soonest_capacity(needs, options) {
            let wait = wait.max(Duration::from_millis(250));
            return if wait > left {
                Wait::GiveUp
            } else {
                Wait::After(wait + Duration::from_millis(100))
            };
        }
        budget.immediate += 1;
        if budget.immediate <= 2 && !self.plan(needs, options).is_empty() {
            return Wait::After(Duration::from_millis(100));
        }
        Wait::GiveUp
    }
}
