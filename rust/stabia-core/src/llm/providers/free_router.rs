//! The Free Router as one provider: every request takes the best free route, falls back when
//! one refuses and waits when all are resting. Ported from the C# `FreeRouterLlmProvider`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt;
use tokio_util::sync::CancellationToken;

use super::openai::{OpenAiCompatibleProvider, OpenAiOptions, ResponseHook};
use crate::free_router::limits::{Failure, LimitSnapshot, Rejection};
use crate::free_router::{FreeRouter, Needs, Route, RouteOptions};
use crate::llm::http::{self, Emitter, RetryPolicy};
use crate::llm::models::*;
use crate::llm::traits::{LlmProvider, LlmStream, ProviderError};

const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const STALL_TIMEOUT: Duration = Duration::from_secs(45);
/// With another provider to turn to, a longer rest is not sat through.
const MAX_WAIT_WITH_BACKUP: Duration = Duration::from_secs(90);
const WAIT_NOTICE_EVERY: Duration = Duration::from_secs(30);

pub struct FreeRouterProvider {
    provider_id: String,
    display_name: String,
    /// `auto`, `provider/model` or a model id.
    model: String,
    router: Arc<FreeRouter>,
    patience: Option<Duration>,
    has_backup: bool,
    last_route: Arc<Mutex<Option<String>>>,
}

impl FreeRouterProvider {
    pub fn new(
        provider_id: impl Into<String>,
        display_name: impl Into<String>,
        model: impl Into<String>,
        router: Arc<FreeRouter>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            display_name: display_name.into(),
            model: model.into(),
            router,
            patience: None,
            has_backup: false,
            last_route: Arc::default(),
        }
    }

    /// How long to wait for a quota; after it, without a backup, the router keeps watching.
    pub fn with_patience(mut self, patience: Duration) -> Self {
        self.patience = Some(patience);
        self.has_backup = true;
        self
    }

    /// Fail instead of waiting long, so that the next provider can answer.
    pub fn with_backup(mut self) -> Self {
        self.has_backup = true;
        self
    }

    pub fn last_route(&self) -> Option<String> {
        self.last_route.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn estimate(messages: &[ChatMessage], tools: &[ToolDefinition]) -> u64 {
    let messages: usize = messages
        .iter()
        .map(|m| {
            m.content.len()
                + m.tool_calls.iter().map(|c| c.name.len() + c.arguments.to_string().len()).sum::<usize>()
        })
        .sum();
    let tools: usize = tools.iter().map(|t| t.description.len() + t.parameters.to_string().len()).sum();
    ((messages + tools) as u64 / 4).max(1)
}

fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// Tells a model taking over a conversation where it stands.
fn with_handoff(messages: &[ChatMessage], from: Option<(String, String)>, route: &Route) -> Vec<ChatMessage> {
    let mut out = messages.to_vec();
    if from.as_ref().is_some_and(|(p, m)| *p == route.provider.name && *m == route.model.id)
        || messages.iter().filter(|m| m.role != ChatRole::System).count() < 2
    {
        return out;
    }
    let from = from.map_or("another model".to_string(), |(p, m)| format!("{p} · {m}"));
    let mut note = format!(
        "[Route handoff] This conversation was being answered by {from}; you ({}) continue it from \
         here. The messages below are the whole history: do not start over and do not re-explore \
         what was already done; carry on from the last step.\n",
        route.shown()
    );
    if let Some(request) = messages.iter().rev().find(|m| m.role == ChatRole::User) {
        note.push_str(&format!("Current request: {}\n", clip(&request.content, 700)));
    }
    let steps: Vec<&str> = messages.iter().flat_map(|m| &m.tool_calls).map(|c| c.name.as_str()).collect();
    if !steps.is_empty() {
        note.push_str(&format!("Last steps: {}\n", steps[steps.len().saturating_sub(6)..].join(" → ")));
    }
    let said = messages.iter().rev().find(|m| m.role == ChatRole::Assistant && !m.content.trim().is_empty());
    if let Some(said) = said {
        note.push_str(&format!("Last said: {}\n", clip(&said.content, 500)));
    }
    let at = out.iter().take_while(|m| m.role == ChatRole::System).count();
    out.insert(at, ChatMessage::system(note.trim_end()));
    out
}

struct Run {
    router: Arc<FreeRouter>,
    messages: Vec<ChatMessage>,
    tools: Vec<ToolDefinition>,
    needs: Needs,
    options: RouteOptions,
    has_backup: bool,
    cancel: CancellationToken,
    last_route: Arc<Mutex<Option<String>>>,
}

enum Outcome {
    Answered,
    Failed(Failure),
}

impl Run {
    fn driver(&self, route: &Route) -> OpenAiCompatibleProvider {
        let (router, key, model) = (Arc::clone(&self.router), route.key.id.clone(), route.model.id.clone());
        OpenAiCompatibleProvider::new(OpenAiOptions {
            provider_id: route.provider.id.clone(),
            display_name: route.shown(),
            model: route.model.id.clone(),
            base_url: route.base_url.clone(),
            api_key: Some(route.key.api_key.clone()),
            retry: RetryPolicy { attempts: 1, ..Default::default() },
            on_response: Some(ResponseHook::new(move |headers| {
                if let Some(limits) = LimitSnapshot::from_headers(headers) {
                    router.observe(&key, &model, limits);
                }
            })),
            ..Default::default()
        })
    }

    /// One attempt. `Err` ends the whole request: part of an answer was already passed on.
    async fn attempt(&self, route: &Route, out: &Emitter) -> Result<Outcome, ProviderError> {
        let driver = self.driver(route);
        let served = self.router.last_served.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let messages = with_handoff(&self.messages, served, route);
        // A child token, so that giving up on a slow route does not cancel the request.
        let cancel = self.cancel.child_token();
        let started = tokio::time::timeout(HEADER_TIMEOUT, async {
            let mut stream = driver.chat_stream(&messages, &self.tools, cancel.clone()).await?;
            let first = stream.next().await;
            Ok::<_, ProviderError>((stream, first))
        })
        .await;
        let (mut stream, mut item) = match started {
            Ok(Ok((stream, Some(Ok(first))))) => (stream, Some(Ok(first))),
            Ok(Ok((_, Some(Err(e))))) | Ok(Err(e)) => {
                return match e {
                    ProviderError::Cancelled => Err(e),
                    e => Ok(Outcome::Failed(Failure::from_error(&e))),
                }
            }
            Ok(Ok((_, None))) => {
                let e = ProviderError::InvalidResponse("an empty answer".into());
                return Ok(Outcome::Failed(Failure::from_error(&e)));
            }
            Err(_) => {
                cancel.cancel();
                out.emit(LlmStreamChunk::Notice(format!(
                    "Free Router: {} did not answer in {} s — trying the next route.",
                    route.shown(),
                    HEADER_TIMEOUT.as_secs()
                )))
                .await?;
                return Ok(Outcome::Failed(Failure {
                    status: 504,
                    message: format!("no answer in {} s", HEADER_TIMEOUT.as_secs()),
                    retry_after: Some(chrono::Duration::minutes(3)),
                    rejection: Rejection::Upstream,
                    exhausted: false,
                }));
            }
        };

        let now = (route.provider.name.clone(), route.model.id.clone());
        let previous = self.router.last_served.lock().unwrap_or_else(|e| e.into_inner()).replace(now.clone());
        *self.last_route.lock().unwrap_or_else(|e| e.into_inner()) = Some(route.shown());
        if previous.as_ref() != Some(&now) {
            out.emit(LlmStreamChunk::Notice(format!("Free Router → {}", route.shown()))).await?;
        }
        let mut tokens = self.needs.tokens;
        loop {
            match item {
                Some(Ok(chunk)) => {
                    if let LlmStreamChunk::Done { usage, .. } = &chunk {
                        let used = usage.input_tokens + usage.output_tokens;
                        if used > 0 {
                            tokens = used;
                        }
                        self.router.report_success(route, tokens);
                        out.emit(chunk).await?;
                        return Ok(Outcome::Answered);
                    }
                    out.emit(chunk).await?;
                }
                Some(Err(e)) => {
                    self.router.report_failure(route, &Failure::from_error(&e));
                    return Err(e);
                }
                None => {
                    return Err(ProviderError::InvalidResponse("the answer ended early".into()));
                }
            }
            item = match tokio::time::timeout(STALL_TIMEOUT, stream.next()).await {
                Ok(item) => item,
                Err(_) => Some(Err(ProviderError::Network(format!("{}: the answer stalled", route.shown())))),
            };
        }
    }

    async fn run(self, out: Emitter) -> Result<(), ProviderError> {
        if !self.router.enabled() {
            return Err(ProviderError::Unavailable("the Free Router is off: /freerouter on".into()));
        }
        let mut deadline = Instant::now() + self.options.patience;
        let mut errors: Vec<String> = Vec::new();
        let mut budget = Default::default();
        let exhausted = |errors: &[String], reason: Option<String>| {
            ProviderError::Unavailable(match reason {
                Some(r) => format!("no free route available: {r}"),
                None if errors.is_empty() => "no free provider is available: add a key with /freerouter".into(),
                None => format!("all free providers failed: {}", errors[errors.len().saturating_sub(6)..].join("; ")),
            })
        };
        loop {
            for route in self.router.plan(self.needs, &self.options) {
                if self.router.is_cooling(&route) {
                    continue; // rested by a failure that just happened
                }
                for tries in 1.. {
                    match self.attempt(&route, &out).await? {
                        Outcome::Answered => return Ok(()),
                        Outcome::Failed(f) => {
                            let allowed = if f.rejection == Rejection::Network { 2 } else { 1 };
                            if f.is_transient() && tries <= allowed {
                                tokio::time::sleep(Duration::from_millis(300 << (tries - 1))).await;
                                continue;
                            }
                            self.router.report_failure(&route, &f);
                            errors.push(format!("{}: {}", route.name(), f.message));
                            break;
                        }
                    }
                }
            }
            let soonest = self.router.soonest_capacity(self.needs, &self.options);
            if self.has_backup && soonest.is_some_and(|s| s > MAX_WAIT_WITH_BACKUP) {
                return Err(exhausted(&errors, Some("every free route is resting (daily or monthly allowance)".into())));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            use crate::free_router::Wait;
            let pause = match self.router.next_wait(self.needs, &self.options, left, &mut budget).await {
                Wait::Now => continue,
                Wait::After(pause) => pause,
                Wait::GiveUp => match soonest {
                    // The agent does not stop: the router keeps its own watch.
                    Some(soonest) if !self.has_backup && !self.options.patience.is_zero() => {
                        deadline = Instant::now() + soonest.max(self.options.patience);
                        soonest.max(Duration::from_secs(5))
                    }
                    _ => return Err(exhausted(&errors, None)),
                },
            };
            let until = Instant::now() + pause;
            loop {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                if left > Duration::from_secs(2) {
                    out.emit(LlmStreamChunk::Notice(format!(
                        "Free Router: every route is resting — going on by itself in {}:{:02}",
                        left.as_secs() / 60,
                        left.as_secs() % 60
                    )))
                    .await?;
                }
                tokio::time::sleep(left.min(WAIT_NOTICE_EVERY)).await;
            }
        }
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
        let mut options = RouteOptions {
            strategy: self.router.strategy(),
            model: Some(self.model.clone()).filter(|m| !m.is_empty() && m != "auto"),
            ..Default::default()
        };
        if let Some(patience) = self.patience {
            options.patience = patience;
        }
        let run = Run {
            router: Arc::clone(&self.router),
            messages: messages.to_vec(),
            tools: tools.to_vec(),
            needs: Needs {
                tools: !tools.is_empty(),
                vision: messages.iter().any(|m| !m.images.is_empty()),
                tokens: estimate(messages, tools),
            },
            options,
            has_backup: self.has_backup,
            cancel: cancel.clone(),
            last_route: Arc::clone(&self.last_route),
        };
        let mut stream = http::spawn_stream(cancel, move |out| run.run(out));
        // A request that fails before saying anything is an error of the call, for failover.
        match stream.next().await {
            Some(Err(e)) => Err(e),
            first => Ok(Box::pin(futures::stream::iter(first).chain(stream))),
        }
    }
}
