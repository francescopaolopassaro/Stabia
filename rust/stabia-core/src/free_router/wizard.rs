//! Choosing providers, adding keys, testing them, and the `/freerouter` command.
//! The questions themselves belong to the front end.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::catalog::{ProviderEntry, UpdateStatus};
use super::engine::{resolve_base_url, Needs, Route, RouteOptions, RouteStrategy};
use super::limits::{retry_from_body, Failure};
use super::{FreeRouter, ModelEntry, StoredKey};
use crate::llm::providers::{FreeRouterProvider, OpenAiCompatibleProvider, OpenAiOptions};
use crate::llm::{ChatMessage, LlmProvider};

#[derive(Debug, Clone)]
pub struct ProviderOption {
    pub id: String,
    pub name: String,
    pub signup_url: Option<String>,
    pub settings: Vec<String>,
    pub models: usize,
    pub keys: usize,
    pub note: Option<String>,
    pub no_signup: bool,
    pub has_guide: bool,
    pub agentic: usize,
    pub vision: usize,
    pub video: usize,
    /// An unofficial gateway.
    pub community: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    NoSignup,
    NoCard,
    HasGuide,
    Agentic,
    Vision,
    Video,
    BigContext,
    ManyModels,
    ToolsTested,
    NeedsPhone,
    NeedsCard,
    Community,
}

#[derive(Debug, Clone)]
pub struct Criteria {
    pub agentic: bool,
    pub vision: bool,
    pub video: bool,
    /// 0 no sign-up, 1 an email, 2 anything.
    pub max_effort: u8,
    pub take: usize,
    pub include_connected: bool,
}

impl Default for Criteria {
    fn default() -> Self {
        Self { agentic: false, vision: false, video: false, max_effort: 2, take: 5, include_connected: false }
    }
}

#[derive(Debug, Clone)]
pub struct Recommendation {
    pub option: ProviderOption,
    pub effort: u8,
    pub score: f64,
    pub reasons: Vec<Reason>,
}

#[derive(Debug, Clone)]
pub struct RegistrationHelp {
    pub provider: String,
    pub no_signup: bool,
    pub signup_url: Option<String>,
    pub key_url: Option<String>,
    pub needs_card: Option<bool>,
    pub needs_phone: Option<bool>,
    pub free_note: Option<String>,
    pub steps: Vec<String>,
    pub settings: Vec<String>,
    pub search_url: String,
    pub warning: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TestResult {
    pub model: String,
    pub reply: String,
    pub elapsed: Duration,
}

fn effort(p: &ProviderEntry) -> u8 {
    match &p.signup {
        Some(s) if s.no_signup => 0,
        Some(s) if s.needs_card == Some(true) || s.needs_phone == Some(true) => 2,
        _ => 1,
    }
}

/// The site behind a technical address such as `api.example.com`.
fn site_of(base_url: Option<&str>) -> Option<String> {
    const TECHNICAL: [&str; 12] = [
        "api", "gen", "integrate", "oai", "router", "inference", "gateway", "llm", "openai", "chat",
        "text", "ai-api",
    ];
    let host = url::Url::parse(base_url?).ok()?.host_str()?.to_string();
    let host = match host.split_once('.') {
        Some((first, rest)) if rest.contains('.') && TECHNICAL.contains(&first) => rest.to_string(),
        _ => host,
    };
    Some(format!("https://{host}"))
}

fn generic_steps(p: &ProviderEntry, site: Option<&str>, italian: bool) -> Vec<String> {
    let name = &p.name;
    let extra = p.settings.as_deref().filter(|s| !s.is_empty()).map(|s| s.join(", "));
    let mut steps: Vec<String> = if italian {
        vec![
            site.map_or(format!("Cerca il sito di {name} e apri la pagina di registrazione."), |s| {
                format!("Apri {s} e crea un account (di solito bastano email e password, o l'accesso con Google/GitHub).")
            }),
            "Conferma l'email se te la chiede.".into(),
            "Nel pannello cerca la voce \"API keys\" (o \"Chiavi API\", \"Tokens\") e crea una nuova chiave.".into(),
            "Copia la chiave subito: molti siti la mostrano una volta sola.".into(),
        ]
    } else {
        vec![
            site.map_or(format!("Find {name}'s website and open its sign-up page."), |s| {
                format!("Open {s} and create an account (usually email and password, or Google/GitHub sign-in).")
            }),
            "Confirm your email if asked.".into(),
            "In the dashboard look for \"API keys\" (or \"Tokens\") and create a new key.".into(),
            "Copy the key right away: many sites show it only once.".into(),
        ]
    };
    if let Some(extra) = extra {
        steps.push(if italian {
            format!("Servono anche: {extra}. Li trovi nello stesso pannello.")
        } else {
            format!("You also need: {extra}. They are in the same dashboard.")
        });
    }
    steps.push(if italian {
        "Incolla qui la chiave: la verifico e la salvo.".into()
    } else {
        "Paste the key here: I verify and save it.".into()
    });
    steps
}

impl FreeRouter {
    /// The providers that can be connected, the easiest first.
    pub fn providers(&self, search: Option<&str>) -> Vec<ProviderOption> {
        self.pull(false);
        let keys = self.keys();
        let snapshot = self.catalog();
        let search = search.map(str::to_lowercase).filter(|s| !s.trim().is_empty());
        let mut options: Vec<ProviderOption> = snapshot
            .providers
            .iter()
            .filter(|p| p.routable())
            .filter(|p| {
                search.as_deref().is_none_or(|s| {
                    p.name.to_lowercase().contains(s) || p.id.to_lowercase().contains(s)
                })
            })
            .map(|p| {
                let models = self.models_of(&p.id);
                ProviderOption {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    signup_url: p.signup_url.clone(),
                    settings: p.settings.clone().unwrap_or_default(),
                    models: models.len(),
                    keys: keys.iter().filter(|k| k.provider == p.id).count(),
                    note: p.note.clone(),
                    no_signup: p.signup.as_ref().is_some_and(|s| s.no_signup),
                    has_guide: p.signup.as_ref().is_some_and(|s| !s.steps.is_empty()),
                    agentic: models.iter().filter(|m| m.class() == "agentic").count(),
                    vision: models.iter().filter(|m| m.vision).count(),
                    video: models.iter().filter(|m| m.video).count(),
                    community: p.trust.as_deref() == Some("community"),
                }
            })
            .collect();
        options.sort_by_cached_key(|o| (!o.no_signup, !o.has_guide, o.models == 0, o.name.to_lowercase()));
        options
    }

    pub fn recommend(&self, criteria: &Criteria) -> Vec<Recommendation> {
        let snapshot = self.catalog();
        let mut found: Vec<Recommendation> = self
            .providers(None)
            .into_iter()
            .filter(|o| o.keys == 0 || criteria.include_connected)
            .filter_map(|o| {
                let p = snapshot.provider(&o.id)?;
                let effort = effort(p);
                if effort > criteria.max_effort
                    || (criteria.agentic && o.agentic == 0)
                    || (criteria.vision && o.vision == 0)
                    || (criteria.video && o.video == 0)
                {
                    return None;
                }
                let models = self.models_of(&o.id);
                let signup = p.signup.clone().unwrap_or_default();
                let mut reasons = Vec::new();
                let mut score = f64::from(2 - effort) * 3.0;
                let mut add = |yes: bool, reason: Reason, value: f64| {
                    if yes {
                        reasons.push(reason);
                        score += value;
                    }
                };
                add(effort == 0, Reason::NoSignup, 0.0);
                add(signup.needs_card == Some(false), Reason::NoCard, 0.5);
                add(signup.needs_card == Some(true), Reason::NeedsCard, 0.0);
                add(signup.needs_phone == Some(true), Reason::NeedsPhone, 0.0);
                add(o.has_guide, Reason::HasGuide, 1.0);
                add(o.agentic > 0, Reason::Agentic, o.agentic.min(10) as f64 * 0.5);
                add(o.vision > 0, Reason::Vision, 0.5);
                add(o.video > 0, Reason::Video, 1.0);
                add(models.iter().any(|m| m.context_window >= Some(500_000)), Reason::BigContext, 1.0);
                add(models.len() >= 5, Reason::ManyModels, models.len().min(12) as f64 * 0.3);
                add(models.iter().any(|m| m.tools_verified == Some(true)), Reason::ToolsTested, 1.0);
                add(o.community, Reason::Community, -4.0);
                // Another key of a connected provider is worth less than a new one.
                if o.keys > 0 {
                    score -= 2.0;
                }
                Some(Recommendation { option: o, effort, score, reasons })
            })
            .collect();
        found.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.option.name.to_lowercase().cmp(&b.option.name.to_lowercase()))
        });
        found.truncate(criteria.take.max(1));
        found
    }

    pub fn registration_help(&self, provider: &str, culture: &str) -> Option<RegistrationHelp> {
        let snapshot = self.catalog();
        let p = snapshot.provider(provider)?;
        let guide = p.signup.clone().unwrap_or_default();
        let site = guide.url.clone().or_else(|| p.signup_url.clone()).or_else(|| site_of(p.base_url.as_deref()));
        let steps: Vec<String> = if guide.steps.is_empty() {
            generic_steps(p, site.as_deref(), culture.to_lowercase().starts_with("it"))
        } else {
            guide.steps.iter().map(|s| s.get(culture).to_string()).filter(|s| !s.is_empty()).collect()
        };
        let query: String =
            url::form_urlencoded::byte_serialize(format!("{} API key free tier sign up", p.name).as_bytes()).collect();
        let text = |t: &Option<super::catalog::LocalizedText>| {
            t.as_ref().map(|t| t.get(culture).to_string()).filter(|s| !s.is_empty())
        };
        Some(RegistrationHelp {
            provider: p.name.clone(),
            no_signup: guide.no_signup,
            key_url: guide.key_url.clone().or_else(|| site.clone()),
            signup_url: site,
            needs_card: guide.needs_card,
            needs_phone: guide.needs_phone,
            free_note: text(&guide.free),
            steps,
            settings: p.settings.clone().unwrap_or_default(),
            search_url: format!("https://duckduckgo.com/?q={query}"),
            warning: text(&p.warning),
        })
    }

    /// Asks the provider whether it accepts the key.
    pub async fn validate_key(&self, provider: &ProviderEntry, key: &StoredKey) -> Result<(), String> {
        let url = format!("{}/models", resolve_base_url(provider, key)?);
        let mut request = self.client.get(url).timeout(Duration::from_secs(30));
        if !key.api_key.is_empty() {
            request = request.bearer_auth(&key.api_key);
        }
        let response = request.send().await.map_err(|e| {
            if e.is_timeout() {
                "the provider does not answer: check the network and retry".to_string()
            } else {
                format!("the network cannot be reached: {}", e.without_url())
            }
        })?;
        let status = response.status().as_u16();
        // Not every provider lists its models.
        if response.status().is_success() || matches!(status, 404 | 405) {
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        let mut message = format!("HTTP {status}: {}", crate::llm::http::vendor_detail(&body));
        if status == 429 || status >= 500 {
            let wait = retry_from_body(&body).map_or_else(String::new, |d| format!(" in {} s", d.num_seconds()));
            message.push_str(&format!(" — the provider is busy, retry{wait}"));
        }
        Err(message)
    }

    /// Verifies the key with the provider and saves it.
    pub async fn add_key(
        &self,
        provider: &str,
        api_key: &str,
        settings: BTreeMap<String, String>,
        label: Option<&str>,
    ) -> Result<StoredKey, String> {
        let snapshot = self.catalog();
        let p = snapshot
            .provider(provider)
            .filter(|p| p.routable())
            .ok_or("unsupported provider")?;
        let mut api_key = api_key.trim().to_string();
        if api_key.is_empty() && p.requires_key && p.signup.as_ref().is_some_and(|s| s.no_signup) {
            api_key = "unused".into();
        }
        if p.requires_key && api_key.is_empty() {
            return Err("the key is missing".into());
        }
        let mut key = StoredKey::new(provider, api_key);
        key.settings = settings;
        for field in p.settings.iter().flatten() {
            if key.settings.get(field).is_none_or(|v| v.trim().is_empty()) {
                return Err(format!("the field '{field}' is missing"));
            }
        }
        key.label = match label.map(str::trim).filter(|l| !l.is_empty()) {
            Some(label) => label.to_string(),
            None => format!("{} #{}", p.name, self.keys().iter().filter(|k| k.provider == provider).count() + 1),
        };
        self.validate_key(p, &key).await?;
        self.store.save_key(&key).map_err(|e| e.to_string())?;
        self.refresh_models(Some(provider), true).await;
        Ok(key)
    }

    /// A key that already worked elsewhere: sealed and kept without trying it. `false` when it
    /// was already here.
    pub fn import_key(
        &self,
        provider: &str,
        api_key: &str,
        settings: BTreeMap<String, String>,
        label: &str,
        enabled: bool,
        models: Vec<String>,
    ) -> Result<bool, String> {
        if provider.is_empty() || api_key.is_empty() {
            return Ok(false);
        }
        if self.keys().iter().any(|k| k.provider == provider && k.label == label) {
            return Ok(false);
        }
        let mut key = StoredKey::new(provider, api_key.to_string());
        key.settings = settings;
        key.label = label.to_string();
        key.enabled = enabled;
        key.models = models;
        self.store.save_key(&key).map_err(|e| e.to_string())?;
        Ok(true)
    }

    fn key(&self, id: &str) -> Result<StoredKey, String> {
        self.keys().into_iter().find(|k| k.id == id).ok_or_else(|| "unknown key".to_string())
    }

    /// The models a key can be restricted to, best first.
    pub fn models_for(&self, provider: &str) -> Vec<ModelEntry> {
        let mut models = self.models_of(provider);
        models.sort_by_key(|m| m.intelligence_rank);
        models
    }

    pub fn set_key_models(&self, key_id: &str, models: &[String]) -> Result<(), String> {
        let mut key = self.key(key_id)?;
        let valid: Vec<String> = self.models_of(&key.provider).into_iter().map(|m| m.id).collect();
        key.models = models.iter().filter(|m| valid.contains(m)).cloned().collect();
        key.models.dedup();
        self.store.save_key(&key).map_err(|e| e.to_string())
    }

    pub fn set_key_enabled(&self, key_id: &str, enabled: bool) -> Result<(), String> {
        let mut key = self.key(key_id)?;
        key.enabled = enabled;
        self.store.save_key(&key).map_err(|e| e.to_string())?;
        if enabled {
            self.reset_key(key_id);
        }
        Ok(())
    }

    pub fn remove_key(&self, key_id: &str) -> Result<(), String> {
        self.store.remove_key(key_id).map_err(|e| e.to_string())?;
        self.reset_key(key_id);
        Ok(())
    }

    /// A short real chat through one key, on up to three of its routes.
    pub async fn test_key(&self, key_id: &str) -> Result<TestResult, String> {
        let key = self.key(key_id)?;
        let options = RouteOptions { providers: vec![key.provider.clone()], ..Default::default() };
        let needs = Needs { tokens: 16, ..Default::default() };
        let routes: Vec<Route> =
            self.plan(needs, &options).into_iter().filter(|r| r.key.id == key_id).take(3).collect();
        let started = Instant::now();
        let mut last = "no usable model for this key".to_string();
        for route in routes {
            let provider = OpenAiCompatibleProvider::new(OpenAiOptions {
                provider_id: route.provider.id.clone(),
                model: route.model.id.clone(),
                base_url: route.base_url.clone(),
                api_key: Some(route.key.api_key.clone()),
                extra_body: [("max_tokens".to_string(), 16.into())].into_iter().collect(),
                ..Default::default()
            });
            let ask = [ChatMessage::user("Reply with just the word: ok")];
            let chat = provider.chat(&ask, &[], CancellationToken::new());
            match tokio::time::timeout(Duration::from_secs(120), chat).await {
                Ok(Ok(response)) => {
                    self.report_success(&route, 0);
                    return Ok(TestResult {
                        model: route.model.id,
                        reply: response.text,
                        elapsed: started.elapsed(),
                    });
                }
                Ok(Err(e)) => last = e.to_string(),
                Err(_) => last = "no answer in time".into(),
            }
        }
        Err(last)
    }

    /// Re-verifies every enabled key, lifting the pauses of those that work.
    pub async fn check_keys(&self) -> Vec<(StoredKey, Result<(), String>)> {
        let snapshot = self.catalog();
        let mut results = Vec::new();
        for key in self.keys().into_iter().filter(|k| k.enabled) {
            let result = match snapshot.provider(&key.provider) {
                None => Err("provider not in the catalog".to_string()),
                Some(p) => self.validate_key(p, &key).await,
            };
            match &result {
                Ok(()) => self.reset_key(&key.id),
                Err(e) => self.state().note_problem(&key.id, e.clone(), chrono::Utc::now()),
            }
            results.push((key, result));
        }
        results
    }

    pub fn status_text(&self) -> String {
        self.pull(false);
        let keys = self.keys();
        let snapshot = self.catalog();
        let mut lines = vec![format!(
            "Free Router: {} · strategy {} · catalog {}",
            if self.enabled() { "on" } else { "off" },
            self.strategy().name(),
            snapshot.version
        )];
        if keys.is_empty() {
            lines.push("No provider connected yet. Run /freerouter to add one.".into());
        }
        for (i, k) in keys.iter().enumerate() {
            let name = snapshot.provider(&k.provider).map_or(k.provider.as_str(), |p| &p.name);
            let models = if k.models.is_empty() { self.models_of(&k.provider).len() } else { k.models.len() };
            let now = chrono::Utc::now();
            let state = self.state();
            let status = if !k.enabled {
                "disabled".to_string()
            } else if let Some(until) = state.cooling_until(&super::state::key_pause(&k.id), now) {
                let until = until.with_timezone(&chrono::Local).format("%H:%M:%S");
                match state.last_problem(&k.id) {
                    Some((why, _)) => format!("paused until {until} ({why})"),
                    None => format!("paused until {until}"),
                }
            } else {
                "ready".to_string()
            };
            let (requests, tokens) = state.today(&k.id, now);
            lines.push(format!(
                "  {}. {name} — {} · {models} models · {status} · last 24 h: {requests} requests, {tokens} tokens",
                i + 1,
                k.label
            ));
        }
        lines.join("\n")
    }

    /// `/freerouter` without the wizard, which the front end drives.
    pub async fn command(self: &Arc<Self>, arguments: &str) -> Result<String, String> {
        const USAGE: &str = "Use /freerouter for the wizard, or: status · test [TEXT] · on · off · \
                             update · strategy smart|balanced|fast · remove N";
        let (verb, rest) = arguments.trim().split_once(' ').unwrap_or((arguments.trim(), ""));
        let rest = rest.trim();
        Ok(match verb.to_lowercase().as_str() {
            "status" => self.status_text(),
            "on" => {
                self.set_enabled(true)?;
                "Free Router on.".into()
            }
            "off" => {
                self.set_enabled(false)?;
                "Free Router off: chats will not use it until you turn it on.".into()
            }
            "update" => match self.update_catalog().await {
                UpdateStatus::Updated(v) => format!("Provider list updated to version {v}."),
                UpdateStatus::UpToDate(v) => format!("Provider list already up to date ({v})."),
                UpdateStatus::Failed(e) => return Err(format!("Update failed: {e}")),
            },
            "strategy" => match RouteStrategy::parse(rest) {
                Some(strategy) => {
                    self.set_strategy(strategy)?;
                    format!("Strategy: {}.", strategy.name())
                }
                None => format!("Strategy is {}. Use: /freerouter strategy smart | balanced | fast", self.strategy().name()),
            },
            "remove" => {
                let key = rest
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| self.keys().into_iter().nth(n.checked_sub(1)?))
                    .ok_or("Use: /freerouter remove N (the number from /freerouter status).")?;
                self.remove_key(&key.id)?;
                format!("Removed {}.", key.label)
            }
            "test" => {
                let text = if rest.is_empty() { "Say hello in one short sentence." } else { rest };
                let provider = FreeRouterProvider::new("free-router", "Free Router", "auto", Arc::clone(self))
                    .with_patience(Duration::from_secs(60));
                let response = provider
                    .chat(&[ChatMessage::user(text)], &[], CancellationToken::new())
                    .await
                    .map_err(|e| Failure::from_error(&e).message)?;
                let by = provider.last_route().unwrap_or_default();
                format!("{}\n— answered by {by}", response.text.trim())
            }
            _ => USAGE.into(),
        })
    }
}
