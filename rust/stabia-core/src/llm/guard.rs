//! What stands between the agent and a model, after Kodinn CLI's `ProviderGuard`, `TpmService`
//! and `WatchdogService`: a per-provider rate limit, a watchdog on silent requests, and patient
//! retries when a provider is unreachable.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::models::*;
use super::traits::{LlmProvider, LlmStream, ProviderError};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// ─── TPM ────────────────────────────────────────────────────────────────────────────────────

/// The limit of one provider within a window; 0 takes the general value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limit {
    pub enabled: bool,
    pub calls: u32,
    pub tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TpmConfig {
    pub enabled: bool,
    pub max_per_minute: u32,
    pub window_seconds: u64,
    pub max_tokens_per_window: u64,
    pub providers: BTreeMap<String, Limit>,
}

impl Default for TpmConfig {
    fn default() -> Self {
        Self { enabled: true, max_per_minute: 40, window_seconds: 59, max_tokens_per_window: 8000, providers: BTreeMap::new() }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Usage {
    pub provider: String,
    pub calls_in_window: u32,
    pub tokens_in_window: u64,
    pub total_calls: u64,
    pub total_tokens: u64,
    pub waiting: u32,
}

struct Window {
    started: Instant,
    usage: Usage,
}

/// Calls and tokens a minute. Only a provider with its limit switched on is ever held back.
#[derive(Default)]
pub struct Tpm {
    config: Mutex<TpmConfig>,
    windows: Mutex<BTreeMap<String, Window>>,
    file: Option<PathBuf>,
}

impl Tpm {
    pub fn load(file: PathBuf) -> Self {
        let config = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { config: Mutex::new(config), windows: Mutex::default(), file: Some(file) }
    }

    pub fn config(&self) -> TpmConfig {
        lock(&self.config).clone()
    }

    pub fn change(&self, edit: impl FnOnce(&mut TpmConfig)) -> Result<(), String> {
        let mut config = lock(&self.config);
        edit(&mut config);
        config.max_per_minute = config.max_per_minute.max(1);
        config.window_seconds = config.window_seconds.clamp(10, 300);
        config.max_tokens_per_window = config.max_tokens_per_window.max(100);
        let Some(file) = &self.file else {
            return Ok(());
        };
        let text = serde_json::to_string_pretty(&*config).map_err(|e| e.to_string())?;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(file, text).map_err(|e| format!("{}: {e}", file.display()))
    }

    pub fn reset(&self) {
        for window in lock(&self.windows).values_mut() {
            window.usage.calls_in_window = 0;
            window.usage.tokens_in_window = 0;
        }
    }

    pub fn usage(&self) -> Vec<Usage> {
        let length = Duration::from_secs(lock(&self.config).window_seconds);
        lock(&self.windows)
            .values()
            .map(|w| {
                let mut usage = w.usage.clone();
                if w.started.elapsed() >= length {
                    usage.calls_in_window = 0;
                    usage.tokens_in_window = 0;
                }
                usage
            })
            .collect()
    }

    fn with_window<T>(&self, provider: &str, length: Duration, f: impl FnOnce(&mut Window) -> T) -> T {
        let mut windows = lock(&self.windows);
        let window = windows.entry(provider.to_string()).or_insert_with(|| Window {
            started: Instant::now(),
            usage: Usage { provider: provider.to_string(), ..Default::default() },
        });
        if window.started.elapsed() >= length {
            window.started = Instant::now();
            window.usage.calls_in_window = 0;
            window.usage.tokens_in_window = 0;
        }
        f(window)
    }

    /// Takes a place in the window, or says how long until the next one.
    fn admit(&self, provider: &str) -> Result<(), Duration> {
        let config = self.config();
        let limit = config.providers.get(provider).copied().unwrap_or_default();
        let length = Duration::from_secs(config.window_seconds);
        let calls = if limit.calls > 0 { limit.calls } else { config.max_per_minute };
        let tokens = if limit.tokens > 0 { limit.tokens } else { config.max_tokens_per_window };
        // Room left for an answer, so a request is not sent into a window already spent.
        let reserve = if tokens >= 4000 { 1000 } else { (tokens / 4).max(1) };
        self.with_window(provider, length, |w| {
            let held = config.enabled
                && limit.enabled
                && (w.usage.calls_in_window >= calls || tokens.saturating_sub(w.usage.tokens_in_window) < reserve);
            if held {
                return Err(length.saturating_sub(w.started.elapsed()));
            }
            w.usage.calls_in_window += 1;
            w.usage.total_calls += 1;
            Ok(())
        })
    }

    fn spent(&self, provider: &str, tokens: u64) {
        let length = Duration::from_secs(lock(&self.config).window_seconds);
        self.with_window(provider, length, |w| {
            w.usage.tokens_in_window += tokens;
            w.usage.total_tokens += tokens;
        });
    }

    fn waiting(&self, provider: &str, by: i32) {
        let length = Duration::from_secs(lock(&self.config).window_seconds);
        self.with_window(provider, length, |w| w.usage.waiting = w.usage.waiting.saturating_add_signed(by));
    }
}

// ─── Watchdog ───────────────────────────────────────────────────────────────────────────────

/// One request being watched.
#[derive(Debug, Clone)]
pub struct Monitor {
    pub id: u64,
    pub label: String,
    /// "header", "stream", "retry" or "rate limit".
    pub phase: String,
    pub started: Instant,
    pub last_activity: Instant,
    pub deadline: Instant,
    pub attempt: u32,
    /// "active", "done", "timeout", "error", "cancelled".
    pub status: &'static str,
}

#[derive(Default)]
pub struct Watchdog {
    state: Mutex<(u64, Vec<Monitor>, Vec<Monitor>)>,
}

impl Watchdog {
    pub fn active(&self) -> Vec<Monitor> {
        lock(&self.state).1.clone()
    }

    /// The last requests that ended, newest first.
    pub fn recent(&self) -> Vec<Monitor> {
        lock(&self.state).2.clone()
    }

    fn begin(&self, label: &str, phase: &str, limit: Duration) -> Watched<'_> {
        let mut state = lock(&self.state);
        state.0 += 1;
        let id = state.0;
        let now = Instant::now();
        state.1.push(Monitor {
            id,
            label: label.to_string(),
            phase: phase.to_string(),
            started: now,
            last_activity: now,
            deadline: now + limit,
            attempt: 1,
            status: "active",
        });
        Watched { dog: self, id, status: "cancelled" }
    }
}

/// Ends its monitor when dropped, whatever ends the request.
struct Watched<'a> {
    dog: &'a Watchdog,
    id: u64,
    status: &'static str,
}

impl Watched<'_> {
    fn beat(&self, phase: &str, limit: Duration, attempt: u32) {
        let mut state = lock(&self.dog.state);
        if let Some(m) = state.1.iter_mut().find(|m| m.id == self.id) {
            if m.phase != phase {
                m.phase = phase.to_string();
            }
            m.attempt = attempt;
            m.last_activity = Instant::now();
            m.deadline = m.last_activity + limit;
        }
    }
}

impl Drop for Watched<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.dog.state);
        if let Some(at) = state.1.iter().position(|m| m.id == self.id) {
            let mut m = state.1.remove(at);
            m.status = self.status;
            state.2.insert(0, m);
            state.2.truncate(20);
        }
    }
}

// ─── The guard ──────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Timeouts {
    /// Until the first part of an answer.
    pub header: Duration,
    /// Between one part and the next.
    pub stall: Duration,
    /// Both, for a model running on this machine.
    pub local: Duration,
    /// The waits before each retry of an unreachable provider.
    pub retries: Vec<Duration>,
}

impl Default for Timeouts {
    fn default() -> Self {
        let minutes = |m: u64| Duration::from_secs(60 * m);
        Self {
            header: Duration::from_secs(90),
            stall: Duration::from_secs(60),
            local: minutes(5),
            retries: [1, 3, 5, 5, 5, 5, 5, 5, 5, 5].into_iter().map(minutes).collect(),
        }
    }
}

/// What every guarded provider of a program shares.
#[derive(Default)]
pub struct Guard {
    pub tpm: Tpm,
    pub watchdog: Watchdog,
    pub timeouts: Timeouts,
}

pub struct Guarded {
    inner: Arc<dyn LlmProvider>,
    guard: Arc<Guard>,
    local: bool,
}

impl Guarded {
    /// `local` for a model on this machine: it has no rate limit and is not retried.
    pub fn new(inner: Arc<dyn LlmProvider>, guard: Arc<Guard>, local: bool) -> Self {
        Self { inner, guard, local }
    }
}

fn transient(error: &ProviderError) -> bool {
    match error {
        ProviderError::Network(_) | ProviderError::Unavailable(_) => true,
        ProviderError::Api { status, .. } => matches!(status, 408 | 425 | 429) || *status >= 500,
        _ => false,
    }
}

type Sender = mpsc::Sender<Result<LlmStreamChunk, ProviderError>>;

/// One request, from the rate limit to its last part.
async fn drive(
    inner: Arc<dyn LlmProvider>,
    guard: Arc<Guard>,
    local: bool,
    messages: Vec<ChatMessage>,
    tools: Vec<ToolDefinition>,
    cancel: CancellationToken,
    tx: Sender,
) -> Result<(), ProviderError> {
    let id = inner.provider_id().to_string();
    let label = format!("{id} · {}", inner.model_id());
    let t = &guard.timeouts;
    let (header, stall) = if local { (t.local, t.local) } else { (t.header, t.stall) };
    let note = |text: String| tx.send(Ok(LlmStreamChunk::Notice(text)));
    let mut watched = guard.watchdog.begin(&label, "header", header);
    let mut attempt = 0u32;
    loop {
        if !local {
            let mut told = false;
            while let Err(wait) = guard.tpm.admit(&id) {
                if !told {
                    told = true;
                    let _ = note(format!("TPM: {id} reached its limit, waiting {} s.", wait.as_secs() + 1)).await;
                }
                watched.beat("rate limit", wait + Duration::from_secs(1), attempt + 1);
                guard.tpm.waiting(&id, 1);
                let waited = tokio::select! {
                    () = cancel.cancelled() => Err(ProviderError::Cancelled),
                    () = tokio::time::sleep(wait.min(Duration::from_secs(1)).max(Duration::from_millis(10))) => Ok(()),
                };
                guard.tpm.waiting(&id, -1);
                waited?;
            }
        }
        watched.beat("header", header, attempt + 1);
        let mut answered = false;
        let failure = {
            let request = async {
                let mut stream = tokio::time::timeout(header, inner.chat_stream(&messages, &tools, cancel.clone()))
                    .await
                    .map_err(|_| silent(&label, header, false))??;
                loop {
                    let limit = if answered { stall } else { header };
                    let chunk = tokio::time::timeout(limit, stream.next()).await.map_err(|_| silent(&label, limit, answered))?;
                    let Some(chunk) = chunk else {
                        return Ok(());
                    };
                    let chunk = chunk?;
                    if !matches!(chunk, LlmStreamChunk::Notice(_)) {
                        answered = true;
                        watched.beat("stream", stall, attempt + 1);
                    }
                    if let LlmStreamChunk::Done { usage, .. } = &chunk {
                        guard.tpm.spent(&id, usage.input_tokens + usage.output_tokens);
                    }
                    if tx.send(Ok(chunk)).await.is_err() {
                        return Ok(());
                    }
                }
            };
            tokio::select! {
                () = cancel.cancelled() => return Err(ProviderError::Cancelled),
                () = tx.closed() => return Ok(()),
                result = request => result,
            }
        };
        let Err(error) = failure else {
            watched.status = "done";
            return Ok(());
        };
        watched.status = if matches!(error, ProviderError::Network(ref m) if m.ends_with("(watchdog)")) { "timeout" } else { "error" };
        // Half an answer is never silently replaced.
        if local || answered || !transient(&error) || attempt as usize >= t.retries.len() {
            return Err(error);
        }
        let wait = t.retries[attempt as usize];
        attempt += 1;
        let until = Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let secs = left.as_secs_f64().ceil() as u64;
            watched.beat("retry", wait + Duration::from_secs(30), attempt);
            let _ = note(format!(
                "{label} not answering ({error}) — retrying in {}:{:02} (attempt {attempt}/{}). Esc to stop.",
                secs / 60,
                secs % 60,
                t.retries.len()
            ))
            .await;
            tokio::select! {
                () = cancel.cancelled() => return Err(ProviderError::Cancelled),
                () = tx.closed() => return Ok(()),
                () = tokio::time::sleep(left.min(Duration::from_secs(15))) => {}
            }
        }
    }
}

fn silent(label: &str, limit: Duration, started: bool) -> ProviderError {
    let what = if started { "the stream stalled for" } else { "no answer within" };
    ProviderError::Network(format!("{label}: {what} {} s (watchdog)", limit.as_secs()))
}

#[async_trait]
impl LlmProvider for Guarded {
    fn provider_id(&self) -> &str {
        self.inner.provider_id()
    }

    fn display_name(&self) -> &str {
        self.inner.display_name()
    }

    fn model_id(&self) -> &str {
        self.inner.model_id()
    }

    fn supports_tool_calling(&self) -> bool {
        self.inner.supports_tool_calling()
    }

    fn supports_streaming(&self) -> bool {
        self.inner.supports_streaming()
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        let (tx, rx) = mpsc::channel(64);
        let (inner, guard, local) = (Arc::clone(&self.inner), Arc::clone(&self.guard), self.local);
        let (messages, tools) = (messages.to_vec(), tools.to_vec());
        tokio::spawn(async move {
            let done = tx.clone();
            if let Err(e) = drive(inner, guard, local, messages, tools, cancel, tx).await {
                let _ = done.send(Err(e)).await;
            }
        });
        Ok(Box::pin(futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|item| (item, rx)) })))
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        self.inner.list_models().await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::llm::traits::collect;

    /// Fails the first `fail` requests, or says nothing at all.
    struct Flaky {
        fail: u32,
        silent: bool,
        asked: AtomicU32,
    }

    #[async_trait]
    impl LlmProvider for Flaky {
        fn provider_id(&self) -> &str {
            "flaky"
        }
        fn display_name(&self) -> &str {
            "Flaky"
        }
        fn model_id(&self) -> &str {
            "m"
        }
        async fn chat_stream(
            &self,
            _: &[ChatMessage],
            _: &[ToolDefinition],
            _: CancellationToken,
        ) -> Result<LlmStream, ProviderError> {
            if self.asked.fetch_add(1, Ordering::SeqCst) < self.fail {
                return Err(ProviderError::Network("down".into()));
            }
            if self.silent {
                return Ok(Box::pin(futures::stream::pending()));
            }
            let usage = LlmUsage { input_tokens: 10, output_tokens: 5, ..Default::default() };
            Ok(Box::pin(futures::stream::iter([
                Ok(LlmStreamChunk::TextDelta("ok".into())),
                Ok(LlmStreamChunk::Done { stop_reason: StopReason::default(), usage }),
            ])))
        }
    }

    fn guarded(fail: u32, silent: bool, guard: Guard) -> (Guarded, Arc<Guard>) {
        let guard = Arc::new(guard);
        let flaky = Arc::new(Flaky { fail, silent, asked: AtomicU32::new(0) });
        (Guarded::new(flaky, Arc::clone(&guard), false), guard)
    }

    fn quick(retries: usize) -> Guard {
        let ms = Duration::from_millis(20);
        Guard {
            timeouts: Timeouts { header: ms, stall: ms, local: ms, retries: vec![ms; retries] },
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn an_unreachable_provider_is_retried_and_counted() {
        let (provider, guard) = guarded(2, false, quick(3));
        let answer = provider.chat(&[], &[], CancellationToken::new()).await.unwrap();
        assert_eq!(answer.text, "ok");
        assert_eq!(guard.tpm.usage()[0].total_tokens, 15);
        assert_eq!(guard.watchdog.recent()[0].status, "done");
        assert!(guard.watchdog.active().is_empty());
    }

    #[tokio::test]
    async fn a_silent_model_is_cut_off() {
        let (provider, guard) = guarded(0, true, quick(1));
        let stream = provider.chat_stream(&[], &[], CancellationToken::new()).await.unwrap();
        let error = collect(stream).await.unwrap_err().to_string();
        assert!(error.contains("watchdog"), "{error}");
        assert_eq!(guard.watchdog.recent()[0].status, "timeout");
    }

    #[tokio::test]
    async fn only_a_limited_provider_waits_for_its_window() {
        let (provider, guard) = guarded(0, false, quick(0));
        guard.tpm.change(|c| {
            c.providers.insert("flaky".into(), Limit { enabled: true, calls: 1, tokens: 0 });
        }).unwrap();
        provider.chat(&[], &[], CancellationToken::new()).await.unwrap();
        let cancel = CancellationToken::new();
        let mut stream = provider.chat_stream(&[], &[], cancel.clone()).await.unwrap();
        assert!(matches!(stream.next().await, Some(Ok(LlmStreamChunk::Notice(n))) if n.starts_with("TPM")));
        cancel.cancel();
        assert!(matches!(stream.next().await, Some(Err(ProviderError::Cancelled))));
        guard.tpm.change(|c| c.enabled = false).unwrap();
        assert!(provider.chat(&[], &[], CancellationToken::new()).await.is_ok());
    }
}
