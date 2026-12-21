// Stabia Core — Storage stub for transcript recorder.
// Full implementation will mirror C# `FolderTranscriptStore` from KodinnCli.Core.Storage.
// Records what was shown during a session as JSON-lines append-only store.

use std::path::{Path, PathBuf};

use anyhow::Result;

/// Stub transcript recorder — captures assistant turns and user messages
/// in an append-only JSON-lines file (transcript.jsonl) for replay/front-end detachment.
/// When completed, this will:
/// - Coalesce assistant text token-by-token → aggregated on AssistantTurnEnded
/// - Write user messages immediately
/// - Use monotonic ChatMessageId sequence
/// - Exclude reasoning/tracking text
#[derive(Debug, Clone)]
pub struct TranscriptRecorder {
    transcript_path: PathBuf,
}

impl TranscriptRecorder {
    /// Create a new transcript recorder targeting the given path.
    pub fn new(transcript_path: &Path) -> Self {
        Self {
            transcript_path: transcript_path.to_path_buf(),
        }
    }

    /// Record a user message in the transcript.
    /// Stub: no-op. Full implementation appends JSON-line to transcript file.
    pub async fn record_user_message(
        &self,
        _message_id: u64,
        _content: &str,
    ) -> Result<()> {
        tracing::debug!("TranscriptRecorder::record_user_message — stub called");
        Ok(())
    }

    /// Buffer assistant text tokens, aggregate on turn end.
    /// Stub: no-op. Full implementation buffers tokens until TurnEnded event.
    pub async fn buffer_assistant_token(&self, _token: &str) -> Result<()> {
        tracing::debug!("TranscriptRecorder::buffer_assistant_token — stub called");
        Ok(())
    }

    /// Flush buffered assistant text and write aggregated result.
    /// Stub: no-op. Full implementation flushes buffer + increments sequence.
    pub async fn flush_assistant_text(&self, _message_id: u64) -> Result<()> {
        tracing::debug!("TranscriptRecorder::flush_assistant_text — stub called");
        Ok(())
    }

    /// Read transcript lines for replay.
    /// Stub: returns empty vec.
    pub async fn read_lines(&self) -> Result<Vec<String>> {
        tracing::debug!("TranscriptRecorder::read_lines — stub called");
        Ok(vec![])
    }

    /// Get the next available chat message ID (monotonic).
    /// Stub: always returns 1. Full implementation reads last line or uses counter.
    pub async fn next_message_id(&self) -> u64 {
        tracing::debug!("TranscriptRecorder::next_message_id — stub called");
        1
    }
}
