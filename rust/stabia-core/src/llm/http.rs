//! What the HTTP providers share: retry policy, error bodies, SSE reading, stream plumbing.

use std::future::Future;
use std::time::Duration;

use futures::StreamExt;
use reqwest::{RequestBuilder, Response};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::models::LlmStreamChunk;
use super::traits::{LlmStream, ProviderError};

/// Attempts and first delay; the delay doubles at each retry.
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub attempts: u32,
    pub base_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 4,
            base_delay: Duration::from_secs(1),
        }
    }
}

const MAX_RETRY_AFTER: u64 = 60;

/// No overall timeout: a generation can take minutes and cancellation is the bound.
pub(crate) fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

pub(crate) async fn send_with_retry(
    provider: &str,
    policy: RetryPolicy,
    cancel: &CancellationToken,
    request: impl Fn() -> RequestBuilder,
) -> Result<Response, ProviderError> {
    let mut delay = policy.base_delay;
    let mut attempt = 1;
    loop {
        let sent = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            r = request().send() => r,
        };
        let (error, retryable, asked) = match sent {
            Ok(r) if r.status().is_success() => return Ok(r),
            Ok(r) => {
                let status = r.status().as_u16();
                let error = api_error(provider, r).await;
                let asked = match &error {
                    ProviderError::Api { retry_after, .. } => *retry_after,
                    _ => None,
                };
                (error, status == 429 || status >= 500, asked)
            }
            Err(e) => (ProviderError::from(e), true, None),
        };
        // A wait longer than the cap is reported instead of being slept through.
        if !retryable || attempt >= policy.attempts || asked.is_some_and(|s| s > MAX_RETRY_AFTER) {
            return Err(error);
        }
        let wait = asked.map_or(delay, Duration::from_secs);
        tracing::warn!("{provider}: {error}; retrying in {wait:?}");
        tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            _ = tokio::time::sleep(wait) => {}
        }
        delay *= 2;
        attempt += 1;
    }
}

pub(crate) async fn api_error(provider: &str, response: Response) -> ProviderError {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok());
    let body = response.text().await.unwrap_or_default();
    let message = vendor_detail(&body);
    if matches!(status, 400 | 413) && is_context_overflow(&message) {
        return ProviderError::ContextExceeded(message);
    }
    ProviderError::Api {
        provider: provider.to_string(),
        status,
        message,
        retry_after,
    }
}

/// The server's own words, from `error.message` or `error`, capped.
pub(crate) fn vendor_detail(body: &str) -> String {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let detail = parsed
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(|e| e.get("message").and_then(Value::as_str).or_else(|| e.as_str()))
        .unwrap_or(body);
    detail.trim().chars().take(400).collect()
}

fn is_context_overflow(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    [
        "context length",
        "context_length",
        "context window",
        "maximum context",
        "prompt is too long",
        "too many tokens",
    ]
    .iter()
    .any(|k| m.contains(k))
}

/// Sends events into the stream handed to the caller.
pub(crate) struct Emitter(mpsc::Sender<Result<LlmStreamChunk, ProviderError>>);

impl Emitter {
    /// Fails with `Cancelled` once the caller has dropped the stream.
    pub async fn emit(&self, chunk: LlmStreamChunk) -> Result<(), ProviderError> {
        self.0
            .send(Ok(chunk))
            .await
            .map_err(|_| ProviderError::Cancelled)
    }
}

/// Runs `produce` on its own task and returns what it emits; its error ends the stream.
/// Cancelling the token or dropping the stream stops it.
pub(crate) fn spawn_stream<F, Fut>(cancel: CancellationToken, produce: F) -> LlmStream
where
    F: FnOnce(Emitter) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), ProviderError>> + Send + 'static,
{
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(async move {
        let emitter = Emitter(tx.clone());
        let result = tokio::select! {
            _ = cancel.cancelled() => Err(ProviderError::Cancelled),
            _ = tx.closed() => return,
            r = produce(emitter) => r,
        };
        if let Err(e) = result {
            let _ = tx.send(Err(e)).await;
        }
    });
    Box::pin(futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }))
}

/// The `data:` payloads of a server-sent event stream. Lines are split on bytes, so a character
/// cut across two network packets stays whole.
pub(crate) struct SseReader {
    bytes: futures::stream::BoxStream<'static, reqwest::Result<Vec<u8>>>,
    buffer: Vec<u8>,
    ended: bool,
}

impl SseReader {
    pub fn new(response: Response) -> Self {
        Self {
            bytes: response.bytes_stream().map(|r| r.map(|b| b.to_vec())).boxed(),
            buffer: Vec::new(),
            ended: false,
        }
    }

    pub async fn next_data(&mut self) -> Result<Option<String>, ProviderError> {
        loop {
            while let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line);
                if let Some(data) = line.trim_end().strip_prefix("data:") {
                    return Ok(Some(data.trim_start().to_string()));
                }
            }
            if self.ended {
                return Ok(None);
            }
            match self.bytes.next().await {
                Some(chunk) => self.buffer.extend_from_slice(&chunk?),
                None => {
                    self.ended = true;
                    self.buffer.push(b'\n');
                }
            }
        }
    }
}
