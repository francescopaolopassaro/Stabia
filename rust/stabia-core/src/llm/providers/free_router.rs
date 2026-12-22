//! Routes each request to one of the free tiers the user has keys for, and falls back to the next
//! when one refuses.
//!
//! A reduced port of `Kodinn.FreeRouter`: it uses the same catalog and cools down the routes that
//! fail. It does not count quotas, update the catalog, store keys or wait for a quota to reset.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::openai::{OpenAiCompatibleProvider, OpenAiOptions};
use crate::llm::http::{self, RetryPolicy};
use crate::llm::models::*;
use crate::llm::traits::{LlmProvider, LlmStream, ProviderError};

const PROVIDERS: &str = include_str!("../../../assets/free-router/providers.json");
const MODELS: &str = include_str!("../../../assets/free-router/models.json");

const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const STALL_TIMEOUT: Duration = Duration::from_secs(45);

/// A provider the user enabled. Providers that need no key are used only when listed, with an
/// empty key: nothing is sent to a service the user did not choose.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FreeRouterKey {
    pub provider: String,
    #[serde(default)]
    pub api_key: String,
    /// Fills `{name}` placeholders of the provider's URL, e.g. `accountId`.
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    /// Restricts the provider to these models; empty means all.
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RouteStrategy {
    #[default]
    Intelligence,
    Speed,
    Balanced,
}

#[derive(Deserialize)]
struct Providers {
    providers: Vec<CatalogProvider>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogProvider {
    id: String,
    transport: Option<String>,
    kind: Option<String>,
    base_url: Option<String>,
    requires_key: Option<bool>,
    chat: Option<bool>,
}

#[derive(Deserialize)]
struct Models {
    models: Vec<CatalogModel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    provider: String,
    /// Missing in part of the catalog's entries, which are then unusable.
    #[serde(default)]
    id: String,
    intelligence_rank: Option<i64>,
    speed_rank: Option<i64>,
    context_window: Option<u64>,
    vision: Option<bool>,
    tools: Option<bool>,
    tools_verified: Option<bool>,
}

#[derive(Clone)]
struct Route {
    provider: String,
    model: String,
    base_url: String,
    api_key: String,
    score: i64,
    tools_verified: bool,
}

impl Route {
    fn name(&self) -> String {
        format!("{}/{}", self.provider, self.model)
    }
}

#[derive(Default)]
struct State {
    /// Keyed by (provider, model); an empty model pauses the whole provider.
    cooling: HashMap<(String, String), Instant>,
    last_served: Option<(String, String)>,
}

pub struct FreeRouterProvider {
    provider_id: String,
    display_name: String,
    /// `auto`, `provider/model` or `model`.
    model: String,
    keys: Vec<FreeRouterKey>,
    strategy: RouteStrategy,
    providers: Vec<CatalogProvider>,
    models: Vec<CatalogModel>,
    state: Mutex<State>,
}

impl FreeRouterProvider {
    pub fn new(
        provider_id: impl Into<String>,
        display_name: impl Into<String>,
        model: impl Into<String>,
        keys: Vec<FreeRouterKey>,
        strategy: RouteStrategy,
    ) -> Result<Self, ProviderError> {
        let bad = |e: serde_json::Error| ProviderError::Other(format!("free router catalog: {e}"));
        Ok(Self {
            provider_id: provider_id.into(),
            display_name: display_name.into(),
            model: model.into(),
            keys,
            strategy,
            providers: serde_json::from_str::<Providers>(PROVIDERS).map_err(bad)?.providers,
            models: serde_json::from_str::<Models>(MODELS).map_err(bad)?.models,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The usable routes, best first.
    fn plan(&self, needs_tools: bool, needs_vision: bool, tokens: u64) -> Vec<Route> {
        let wanted = Some(self.model.as_str()).filter(|m| !m.is_empty() && *m != "auto");
        let state = self.state();
        let now = Instant::now();
        let cooling = |provider: &str, model: &str| {
            state
                .cooling
                .get(&(provider.to_string(), model.to_string()))
                .is_some_and(|until| *until > now)
        };
        let mut routes = Vec::new();
        for key in &self.keys {
            let Some(p) = self.providers.iter().find(|p| p.id == key.provider) else {
                continue;
            };
            let routable = p.chat.unwrap_or(true)
                && p.kind.as_deref().unwrap_or("chat") == "chat"
                && p.transport.as_deref().unwrap_or("openai") == "openai";
            if !routable || (p.requires_key.unwrap_or(true) && key.api_key.trim().is_empty()) {
                continue;
            }
            let mut base_url = p.base_url.clone().unwrap_or_default();
            for (name, value) in &key.settings {
                base_url = base_url.replace(&format!("{{{name}}}"), value);
            }
            if base_url.is_empty() || base_url.contains('{') || cooling(&p.id, "") {
                continue;
            }
            for m in self.models.iter().filter(|m| m.provider == p.id && !m.id.is_empty()) {
                if wanted.is_some_and(|w| {
                    !w.eq_ignore_ascii_case(&m.id) && !w.eq_ignore_ascii_case(&format!("{}/{}", p.id, m.id))
                }) || (!key.models.is_empty() && !key.models.contains(&m.id))
                    || (needs_tools && !m.tools.unwrap_or(false))
                    || (needs_vision && !m.vision.unwrap_or(false))
                    || m.context_window.is_some_and(|c| c > 0 && tokens > c)
                    || cooling(&p.id, &m.id)
                {
                    continue;
                }
                let intelligence = m.intelligence_rank.unwrap_or(i64::from(u16::MAX));
                let speed = m.speed_rank.unwrap_or(i64::from(u16::MAX));
                routes.push(Route {
                    provider: p.id.clone(),
                    model: m.id.clone(),
                    base_url: base_url.clone(),
                    api_key: key.api_key.clone(),
                    score: match self.strategy {
                        RouteStrategy::Intelligence => intelligence,
                        RouteStrategy::Speed => speed,
                        RouteStrategy::Balanced => intelligence + speed,
                    },
                    tools_verified: m.tools_verified == Some(true),
                });
            }
        }
        let last = state.last_served.clone();
        routes.sort_by_key(|r| {
            let stickiness = match &last {
                Some((p, m)) if *p == r.provider && *m == r.model => 0,
                Some((p, _)) if *p == r.provider => 1,
                _ => 2,
            };
            (stickiness, r.score, needs_tools && !r.tools_verified, r.provider.clone())
        });
        routes
    }

    fn cool_down(&self, route: &Route, error: &ProviderError) {
        let (model, seconds) = match error {
            ProviderError::Api { status: 401 | 403, .. } => ("", 3600),
            ProviderError::Api { status: 429, retry_after, .. } => (route.model.as_str(), retry_after.unwrap_or(60)),
            ProviderError::Api { status: 404, .. } => (route.model.as_str(), 3600),
            _ => (route.model.as_str(), 30),
        };
        self.state().cooling.insert(
            (route.provider.clone(), model.to_string()),
            Instant::now() + Duration::from_secs(seconds.min(86_400)),
        );
    }
}

#[async_trait]
impl LlmProvider for FreeRouterProvider {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn model_id(&self) -> &str {
        &self.model
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        let characters: usize = messages.iter().map(|m| m.content.len()).sum::<usize>()
            + tools.iter().map(|t| t.description.len() + t.parameters.to_string().len()).sum::<usize>();
        let needs_vision = messages.iter().any(|m| !m.images.is_empty());
        let routes = self.plan(!tools.is_empty(), needs_vision, characters as u64 / 4);

        let mut failures = Vec::new();
        for route in routes {
            // A rejected key pauses its whole provider, also for the rest of this plan.
            if self
                .state()
                .cooling
                .get(&(route.provider.clone(), String::new()))
                .is_some_and(|until| *until > Instant::now())
            {
                continue;
            }
            let provider = OpenAiCompatibleProvider::new(OpenAiOptions {
                provider_id: route.provider.clone(),
                display_name: route.provider.clone(),
                model: route.model.clone(),
                base_url: route.base_url.clone(),
                api_key: Some(route.api_key.clone()),
                retry: RetryPolicy { attempts: 1, ..Default::default() },
                ..Default::default()
            });
            // A child token, so that giving up on a slow route does not cancel the request.
            let attempt = cancel.child_token();
            let started = tokio::time::timeout(HEADER_TIMEOUT, provider.chat_stream(messages, tools, attempt)).await;
            let stream = match started {
                Ok(Ok(stream)) => stream,
                Ok(Err(ProviderError::Cancelled)) => return Err(ProviderError::Cancelled),
                Ok(Err(e)) => {
                    self.cool_down(&route, &e);
                    failures.push(format!("{}: {e}", route.name()));
                    continue;
                }
                Err(_) => {
                    let e = ProviderError::Network("no answer in time".into());
                    self.cool_down(&route, &e);
                    failures.push(format!("{}: {e}", route.name()));
                    continue;
                }
            };

            let previous = self.state().last_served.replace((route.provider.clone(), route.model.clone()));
            let changed = previous.is_some_and(|(p, m)| p != route.provider || m != route.model);
            let notice = (changed || !failures.is_empty()).then(|| format!("answering with {}", route.name()));
            return Ok(with_stall_limit(cancel, stream, notice));
        }
        Err(ProviderError::Unavailable(if failures.is_empty() {
            "no free route: add a key, or wait for the paused routes to resume".into()
        } else {
            http::vendor_detail(&failures.join("; "))
        }))
    }
}

/// Fails a stream that goes silent.
fn with_stall_limit(cancel: CancellationToken, mut stream: LlmStream, notice: Option<String>) -> LlmStream {
    http::spawn_stream(cancel, move |out| async move {
        if let Some(n) = notice {
            out.emit(LlmStreamChunk::Notice(n)).await?;
        }
        loop {
            match tokio::time::timeout(STALL_TIMEOUT, stream.next()).await {
                Ok(Some(item)) => out.emit(item?).await?,
                Ok(None) => return Ok(()),
                Err(_) => return Err(ProviderError::Network("the answer stalled".into())),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router(keys: Vec<FreeRouterKey>) -> FreeRouterProvider {
        FreeRouterProvider::new("f", "f", "auto", keys, RouteStrategy::Intelligence).unwrap()
    }

    #[test]
    fn only_configured_providers_are_used() {
        assert!(router(Vec::new()).plan(false, false, 10).is_empty());
        let r = router(vec![FreeRouterKey { provider: "google".into(), api_key: "k".into(), ..Default::default() }]);
        let routes = r.plan(true, false, 10);
        assert!(!routes.is_empty() && routes.iter().all(|x| x.provider == "google"));
    }

    #[test]
    fn a_rejected_key_pauses_the_provider() {
        let r = router(vec![FreeRouterKey { provider: "google".into(), api_key: "k".into(), ..Default::default() }]);
        let first = r.plan(false, false, 10).remove(0);
        let refused = ProviderError::Api { provider: "google".into(), status: 401, message: String::new(), retry_after: None };
        r.cool_down(&first, &refused);
        assert!(r.plan(false, false, 10).is_empty());
    }
}
