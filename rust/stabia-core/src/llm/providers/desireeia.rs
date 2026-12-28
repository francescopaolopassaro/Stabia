//! Local inference through the DesireeIA engine.
//!
//! The model lives on its own thread: it is loaded at the first request and kept, so that the
//! engine can reuse the context between turns. Requests are served one at a time.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use std::path::{Path, PathBuf};
use std::sync::{mpsc as std_mpsc, Mutex};

use async_trait::async_trait;
use desireeia::{CancelHandle, GenerateOptions, LocalModel, SamplingOptions};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::tool_text::{runaway_start, tool_prompt, Piece, ReplySplitter};

/// Characters of reasoning after which a reply with no conclusion is stopped.
const THINK_LIMIT: usize = 8000;
use crate::llm::models::*;
use crate::llm::traits::{LlmProvider, LlmStream, ProviderError};

type Event = Result<LlmStreamChunk, ProviderError>;

struct Job {
    /// Tokens the model may spend thinking; `None` leaves it to the model.
    reasoning_budget: Option<i32>,
    turns: Vec<(&'static str, String)>,
    tool_names: Vec<String>,
    cancel: CancellationToken,
    /// Answered once the model is loaded and the prompt accepted, or with why not.
    ready: oneshot::Sender<Result<CancelHandle, ProviderError>>,
    events: mpsc::UnboundedSender<Event>,
    /// Dropped when the job ends.
    _done: oneshot::Sender<()>,
}

pub struct DesireeIaProvider {
    provider_id: String,
    display_name: String,
    model: String,
    path: PathBuf,
    max_tokens: Option<usize>,
    reasoning_budget: Option<i32>,
    worker: Mutex<Option<std_mpsc::Sender<Job>>>,
}

impl DesireeIaProvider {
    /// `model` is a GGUF file name inside `models_dir`, or an absolute path.
    pub fn new(
        provider_id: impl Into<String>,
        display_name: impl Into<String>,
        model: impl Into<String>,
        models_dir: impl AsRef<Path>,
        max_tokens: Option<usize>,
    ) -> Self {
        let model = model.into();
        Self {
            provider_id: provider_id.into(),
            display_name: display_name.into(),
            // `join` keeps an absolute path as it is.
            path: models_dir.as_ref().join(&model),
            model,
            max_tokens,
            reasoning_budget: None,
            worker: Mutex::new(None),
        }
    }

    /// As set with `/think`.
    pub fn with_reasoning_budget(mut self, tokens: Option<i32>) -> Self {
        self.reasoning_budget = tokens;
        self
    }

    fn submit(&self, mut job: Job) -> Result<(), ProviderError> {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sender) = worker.as_ref() {
            match sender.send(job) {
                Ok(()) => return Ok(()),
                // The thread is gone: start another.
                Err(std_mpsc::SendError(back)) => job = back,
            }
        }
        let (sender, jobs) = std_mpsc::channel();
        let (path, max_tokens) = (self.path.clone(), self.max_tokens);
        std::thread::Builder::new()
            .name("desireeia".into())
            .spawn(move || serve(&path, max_tokens, jobs))
            .map_err(|e| ProviderError::Unavailable(e.to_string()))?;
        sender
            .send(job)
            .map_err(|_| ProviderError::Unavailable("the engine thread stopped".into()))?;
        *worker = Some(sender);
        Ok(())
    }
}

fn engine_error(e: desireeia::Error) -> ProviderError {
    match e.code() {
        Some(desireeia::ErrorCode::Cancelled) => ProviderError::Cancelled,
        _ => ProviderError::Unavailable(e.to_string()),
    }
}

static UNLOADS: AtomicU64 = AtomicU64::new(0);

/// Frees the local models in memory; the next request loads them again.
pub fn unload() {
    UNLOADS.fetch_add(1, Ordering::Relaxed);
}

/// The engine's last log lines: its errors only say "see the log".
static LOG: Mutex<std::collections::VecDeque<String>> = Mutex::new(std::collections::VecDeque::new());

fn listen() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = desireeia::set_logger(Some(std::sync::Arc::new(|line: &str| {
            tracing::debug!("desireeia: {line}");
            let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
            if log.len() == 8 {
                log.pop_front();
            }
            log.push_back(line.trim().to_string());
        })));
    });
}

/// `e` with what the engine had written before it.
fn explained(e: desireeia::Error) -> ProviderError {
    match engine_error(e) {
        ProviderError::Unavailable(text) => {
            let log = LOG.lock().unwrap_or_else(|e| e.into_inner());
            let lines: Vec<&str> = log.iter().map(String::as_str).filter(|l| !l.is_empty()).collect();
            ProviderError::Unavailable(format!("{text}\n{}", lines.join("\n")))
        }
        other => other,
    }
}

/// The least a reply may take when the provider sets no limit. The engine's automatic one is a quarter
/// of the context it aims for: 512 tokens for a model larger than the card, too few to write a file.
const REPLY_TOKENS: usize = 8192;

/// The longest guess of speculative decoding.
const GUESSES: i32 = 15;

/// Makes the engine guess what follows from the text itself and check the guesses together: several
/// times faster where an answer repeats what was read, as quoted code does. It only guesses when
/// tokens are not sampled, so the choice becomes greedy; `STABIA_SPECULATION=0` keeps the sampling.
/// It does not guess inside a tool call held to its shape, and the shape is kept: without it a large
/// call can come out in a mix of formats that nothing reads.
fn speculate(model: &mut LocalModel, sampling: &SamplingOptions) {
    if std::env::var("STABIA_SPECULATION").is_ok_and(|v| v == "0") {
        return;
    }
    let greedy = SamplingOptions { temperature: 0.0, ..sampling.clone() };
    if let Err(e) = model.set_speculation(GUESSES).and_then(|()| model.set_sampling(&greedy)) {
        tracing::debug!("no speculative decoding: {e}");
    }
}

fn serve(path: &Path, max_tokens: Option<usize>, jobs: std_mpsc::Receiver<Job>) {
    let mut loaded: Option<(LocalModel, usize)> = None;
    let mut seen = UNLOADS.load(Ordering::Relaxed);
    loop {
        let next = jobs.recv_timeout(Duration::from_millis(500));
        let asked = UNLOADS.load(Ordering::Relaxed);
        if asked != seen {
            (seen, loaded) = (asked, None);
        }
        let job = match next {
            Ok(job) => job,
            Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if job.cancel.is_cancelled() {
            let _ = job.ready.send(Err(ProviderError::Cancelled));
            continue;
        }
        if loaded.is_none() {
            listen();
            match LocalModel::load_auto(path, None) {
                Ok((mut model, config)) => {
                    speculate(&mut model, &config.sampling);
                    let limit = max_tokens.unwrap_or_else(|| (config.max_tokens as usize).max(REPLY_TOKENS));
                    loaded = Some((model, limit));
                }
                Err(e) => {
                    let _ = job.ready.send(Err(explained(e)));
                    continue;
                }
            }
        }
        if let Some((model, limit)) = loaded.as_mut() {
            run(model, *limit, job);
        }
    }
}

fn run(model: &mut LocalModel, max_tokens: usize, job: Job) {
    let prepared = (|| {
        let turns: Vec<(&str, &str)> = job.turns.iter().map(|(r, c)| (*r, c.as_str())).collect();
        let prompt = model.apply_chat_template(&turns, true).map_err(engine_error)?;
        let ids = model.tokenize(&prompt, true).map_err(engine_error)?;
        let window = model.context_size();
        if window > 0 && ids.len() >= window {
            return Err(ProviderError::ContextExceeded(format!(
                "the prompt is {} tokens and the context holds {window}",
                ids.len()
            )));
        }
        if job.tool_names.is_empty() {
            model.clear_tool_constraint().map_err(engine_error)?;
        } else {
            let names: Vec<&str> = job.tool_names.iter().map(String::as_str).collect();
            // Best effort: without it the calls are still parsed, only less strictly formed.
            if let Err(e) = model.set_tool_constraint(&names, "<tool_call>", "</tool_call>") {
                tracing::debug!("tool constraint not set: {e}");
            }
        }
        if let Some(budget) = job.reasoning_budget {
            // Best effort: an older engine ignores the request.
            if let Err(e) = model.set_reasoning_budget(budget, "<think>", "</think>") {
                tracing::debug!("reasoning budget not set: {e}");
            }
        }
        Ok((prompt, ids))
    })();
    let (prompt, ids) = match prepared {
        Ok(p) => p,
        Err(e) => {
            let _ = job.ready.send(Err(e));
            return;
        }
    };
    if job.ready.send(Ok(model.cancel_handle())).is_err() {
        return;
    }

    // Never past the end of the context.
    let max_tokens = match model.context_size() {
        0 => max_tokens,
        window => max_tokens.min(window.saturating_sub(ids.len())),
    };
    let options = GenerateOptions {
        max_tokens,
        ..Default::default()
    };
    let mut splitter = ReplySplitter::new(prompt.trim_end().ends_with("<think>"), !job.tool_names.is_empty());
    let mut raw = String::new();
    let mut thought = 0usize;
    let mut stopped = None;
    let mut written = Written::default();
    let emit = |piece: Piece| {
        let chunk = match piece {
            Piece::Text(t) => LlmStreamChunk::TextDelta(t),
            Piece::Thinking(t) => LlmStreamChunk::ThinkingDelta(t),
        };
        job.events.send(Ok(chunk)).is_ok()
    };
    let result = model.stream(&ids, &options, |piece| {
        written.now();
        raw.push_str(piece);
        if runaway_start(&raw).is_some() {
            stopped = Some("[generation stopped: the reply was counting instead of answering]");
            return false;
        }
        let pieces = splitter.push(piece);
        for piece in &pieces {
            match piece {
                Piece::Thinking(t) => thought += t.len(),
                Piece::Text(_) => thought = 0,
            }
        }
        if thought > THINK_LIMIT {
            stopped = Some("[generation stopped: the reasoning ran too long without a conclusion]");
            return false;
        }
        !job.cancel.is_cancelled() && pieces.into_iter().all(&emit)
    });
    if job.cancel.is_cancelled() {
        let _ = job.events.send(Err(ProviderError::Cancelled));
        return;
    }
    // Stopping it on purpose may be reported by the engine as an error.
    if let Err(e) = result {
        if stopped.is_none() {
            let _ = job.events.send(Err(engine_error(e)));
            return;
        }
    }

    let (rest, calls) = splitter.finish();
    if !rest.into_iter().all(&emit) {
        return;
    }
    if let Some(marker) = stopped {
        let _ = job.events.send(Ok(LlmStreamChunk::TextDelta(format!("\n{marker}"))));
    }
    let output_tokens = model.tokenize(&raw, false).map_or(0, |t| t.len());
    if let Ok(spec) = model.speculation_info() {
        let speed = written.pace(output_tokens as u64).rounded().unwrap_or_default();
        tracing::debug!(
            "desireeia: {output_tokens} tokens at {speed} tok/s; guessed so far {}, kept {}",
            spec.proposed,
            spec.accepted
        );
    }
    let stop_reason = if !calls.is_empty() {
        StopReason::ToolUse
    } else if output_tokens + 1 >= max_tokens {
        StopReason::MaxTokens
    } else {
        StopReason::EndTurn
    };
    for call in calls {
        let _ = job.events.send(Ok(LlmStreamChunk::ToolCall(call)));
    }
    let usage = LlmUsage {
        input_tokens: ids.len() as u64,
        output_tokens: output_tokens as u64,
        cached_input_tokens: model.last_reused_tokens() as u64,
        cache_reported: true,
        pace: written.pace(output_tokens as u64),
        ..Default::default()
    };
    let _ = job.events.send(Ok(LlmStreamChunk::Done { stop_reason, usage }));
}

/// The conversation as the alternating turns local chat templates accept, with the tools
/// described in the system turn.
fn conversation(messages: &[ChatMessage], tools: &[ToolDefinition]) -> Vec<(&'static str, String)> {
    let mut system = Vec::new();
    let mut turns: Vec<(&'static str, String)> = Vec::new();
    for m in messages {
        let (role, content) = if m.role == ChatRole::System {
            system.push(m.content.clone());
            continue;
        } else if let Some(id) = &m.tool_call_id {
            ("user", format!("<tool_response id=\"{id}\">\n{}\n</tool_response>", m.content))
        } else if m.role == ChatRole::Assistant {
            let mut text = m.content.clone();
            for c in &m.tool_calls {
                let call = serde_json::json!({"name": c.name, "arguments": c.arguments});
                text.push_str(&format!("\n<tool_call>{call}</tool_call>"));
            }
            ("assistant", text.trim().to_string())
        } else {
            let notes = "\n[image not sent: images are not supported by the local provider]".repeat(m.images.len());
            ("user", format!("{}{notes}", m.content))
        };
        match turns.last_mut() {
            Some((last, text)) if *last == role => {
                text.push_str("\n\n");
                text.push_str(&content);
            }
            _ => turns.push((role, content)),
        }
    }
    if turns.is_empty() {
        turns.push(("user", String::new()));
    }
    if !tools.is_empty() {
        system.push(tool_prompt(tools));
    }
    if !system.is_empty() {
        turns.insert(0, ("system", system.join("\n\n")));
    }
    for turn in &mut turns {
        turn.1.retain(|c| c != '\0');
    }
    turns
}

#[async_trait]
impl LlmProvider for DesireeIaProvider {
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
        if !self.path.is_file() {
            return Err(ProviderError::Unavailable(format!(
                "model file not found: {}",
                self.path.display()
            )));
        }
        let (ready, wait_ready) = oneshot::channel();
        let (events, rx) = mpsc::unbounded_channel();
        let (done, wait_done) = oneshot::channel::<()>();
        self.submit(Job {
            turns: conversation(messages, tools),
            tool_names: tools.iter().map(|t| t.name.clone()).collect(),
            cancel: cancel.clone(),
            reasoning_budget: self.reasoning_budget,
            ready,
            events: events.clone(),
            _done: done,
        })?;
        let handle = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            r = wait_ready => r.map_err(|_| ProviderError::Unavailable("the engine thread stopped".into()))??,
        };
        // Stops a prefill running on the engine thread.
        tokio::spawn(async move {
            tokio::select! {
                _ = wait_done => {}
                _ = cancel.cancelled() => handle.cancel(),
                _ = events.closed() => handle.cancel(),
            }
        });
        Ok(Box::pin(futures::stream::unfold((rx, false), |(mut rx, ended)| async move {
            if ended {
                return None;
            }
            let item = rx.recv().await?;
            let ended = matches!(item, Err(_) | Ok(LlmStreamChunk::Done { .. }));
            Some((item, (rx, ended)))
        })))
    }

    /// The GGUF files next to the configured one.
    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        let Some(dir) = self.path.parent() else {
            return Ok(Vec::new());
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(Vec::new());
        };
        let mut models: Vec<String> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("gguf")))
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        models.sort();
        Ok(models)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_and_calls_are_written_as_text() {
        let mut assistant = ChatMessage::assistant("");
        assistant.tool_calls.push(ToolCall { id: "a".into(), name: "t".into(), arguments: serde_json::json!({}) });
        let turns = conversation(
            &[ChatMessage::user("go"), assistant, ChatMessage::tool_result("1", "a"), ChatMessage::user("next")],
            &[],
        );
        let roles: Vec<_> = turns.iter().map(|t| t.0).collect();
        assert_eq!(roles, ["user", "assistant", "user"]);
        assert!(turns[1].1.contains("<tool_call>") && turns[2].1.ends_with("next"));
    }

    #[tokio::test]
    async fn a_missing_model_fails_before_the_engine_is_touched() {
        let provider = DesireeIaProvider::new("d", "d", "none.gguf", ".", None);
        let result = provider.chat_stream(&[], &[], CancellationToken::new()).await;
        assert!(matches!(result, Err(ProviderError::Unavailable(_))));
    }
}
