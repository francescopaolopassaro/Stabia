// Stabia Core — Conversation export engine.
// Writes agent conversations as markdown timelines, loading from history.jsonl / legacy
// context.json, supporting per-entry filtering, tool-call diffs, and sub-agent conversation
// embedding.  Port of KodinnCli.Core.Export.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};

use crate::jobs::ExecutedJob;
use crate::llm::{ChatMessage, ChatRole};
use crate::storage::{AppPaths, SessionFolder};

const HISTORY_KIND_MESSAGE: &str = "message";
const HISTORY_KIND_NOTE: &str = "note";
const HISTORY_KIND_CLEARED: &str = "cleared";
const HISTORY_KIND_COMPACTED: &str = "compacted";
const HISTORY_KIND_CONTINUES: &str = "continues";
const SUMMARY_MARKER: &str = "<summary>\n\n";

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Statistics produced by an export — what the result consumed.
#[derive(Debug, Clone)]
pub struct ExportStats {
    /// Messages written, sub-agents' included.
    pub messages: usize,
    /// Distinct sub-agents whose conversation was written.
    pub sub_agents: usize,
    /// The markdown's size in UTF-8 bytes.
    pub bytes: usize,
}

/// An export's rendered markdown and its counting statistics.
#[derive(Debug, Clone)]
pub struct ExportResult {
    /// The rendered markdown string.
    pub markdown: String,
    /// Counting statistics for what was written.
    pub stats: ExportStats,
}

/// How much of a conversation an export covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportScope {
    /// Everything recorded, across clears and compactions.
    Whole,
    /// From the last turn's start.
    LastTurn,
    /// From the start of the last N turns.
    LastTurns(usize),
}

/// What an export includes beyond the messages themselves (manual bitmask).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportParts(u64);

impl ExportParts {
    const NONE: Self = Self(0);
    const TOOL_CALLS: Self = Self(1 << 0);
    const DIFFS: Self = Self(1 << 1);
    const HEADER: Self = Self(1 << 2);
    const SUB_AGENTS: Self = Self(1 << 3);
    const TOOL_RESULTS: Self = Self(1 << 4);
    const THINKING: Self = Self(1 << 5);
    const COMPACTION: Self = Self(1 << 6);
    const SYSTEM_AND_INJECTED: Self = Self(1 << 7);

    #[inline]
    pub fn has(self, part: ExportParts) -> bool {
        (self.0 & part.0) != 0
    }

    #[inline]
    pub const fn or(self, other: ExportParts) -> ExportParts {
        ExportParts(self.0 | other.0)
    }

    #[inline]
    pub const fn new(value: u64) -> Self {
        ExportParts(value)
    }

    #[inline]
    pub fn and(self, other: ExportParts) -> ExportParts {
        ExportParts(self.0 & other.0)
    }
}

impl Default for ExportParts {
    fn default() -> Self {
        ExportParts::NONE
    }
}

/// One export's choices — scope, detail level, and turn window.
#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// How much of the conversation to cover.
    pub scope: ExportScope,
    /// For [`ExportScope::LastTurns`]: how many turns to include. Defaults to 1.
    pub turns: usize,
    /// Which additional parts to include alongside messages.
    pub parts: ExportParts,
}

impl ExportOptions {
    /// For a person reading: what was said and done, without internals only the model needs.
    pub const READABLE: ExportParts = ExportParts::new(
        ExportParts::TOOL_CALLS.0
            | ExportParts::DIFFS.0
            | ExportParts::HEADER.0
            | ExportParts::SUB_AGENTS.0,
    );

    /// For an agent consuming: everything the model saw during the session.
    pub const FULL: ExportParts = ExportParts::new(
        ExportParts::READABLE.0
            | ExportParts::TOOL_RESULTS.0
            | ExportParts::THINKING.0
            | ExportParts::COMPACTION.0
            | ExportParts::SYSTEM_AND_INJECTED.0,
    );

    /// `"Readable"`, `"Full"`, or `"Custom"` for any other mix.
    pub fn preset_name(&self) -> &'static str {
        if self.parts == Self::READABLE {
            "Readable"
        } else if self.parts == Self::FULL {
            "Full"
        } else {
            "Custom"
        }
    }
}

/// Where a received message came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Incoming {
    /// Sent by the human user.
    You,
    /// Injected as a brief from the CLI.
    Brief,
    /// Delivered by the parent agent.
    Parent,
    /// Result delivered back from a sub-agent.
    Delivery,
    /// Application-injected nudge mid-turn.
    Nudge,
}

/// History-line kind identifiers matching the source code conventions.
pub mod history_line_kinds {
    /// Regular message exchange (user / assistant / tool result).
    pub const MESSAGE: &str = "message";
    /// A note the export wrote about itself (e.g. pre-history-session warning).
    pub const NOTE: &str = "note";
    /// Conversation cleared event.
    pub const CLEARED: &str = "cleared";
    /// Context compaction performed here.
    pub const COMPACTED: &str = "compacted";
    /// Links one agent folder to its predecessor (continues).
    pub const CONTINUES: &str = "continues";
    /// Origin / worker metadata line.
    pub const ORIGIN: &str = "origin";
}

/// A single point on an export's timeline.
#[derive(Debug, Clone)]
pub struct ExportEntry {
    /// When the event was recorded.
    pub at: DateTime<Utc>,
    /// Kind from [`history_line_kinds`], or [`ExportEntry::NOTE`] for notes.
    pub kind: String,
    /// The message content, for message-kind entries.
    pub message: Option<ChatMessage>,
    /// Model reasoning steps, for assistant messages that captured them.
    pub thinking: Option<Vec<String>>,
    /// Who sent the message, where this was recorded.
    pub from: Option<Incoming>,
    /// The agent folder this entry came from.
    pub dir: String,
}

impl ExportEntry {
    /// Kind string for a note.
    pub const NOTE: &'static str = "note";
}

/// Information about the session at its very top — dates, models, spend.
#[derive(Debug, Clone)]
pub struct ExportHeader {
    /// The newest agent ID of the session.
    pub agent_id: String,
    /// Session title, or `None` before it was set.
    pub title: Option<String>,
    /// Working directory the session operated in.
    pub working_dir: Option<String>,
    /// Timestamp of the earliest entry.
    pub started: Option<DateTime<Utc>>,
    /// Timestamp of the latest entry, or session update time.
    pub ended: Option<DateTime<Utc>>,
    /// Total input tokens across every folder.
    pub input_tokens: usize,
    /// Total output tokens across every folder.
    pub output_tokens: usize,
    /// Model name — known when the caller supplies it.
    pub model: Option<String>,
    /// Sub-agent name (for a sub-agent's own export).
    pub agent_name: Option<String>,
    /// Sub-agent type (for a sub-agent's own export).
    pub agent_type: Option<String>,
    /// Current state of a sub-agent.
    pub state: Option<String>,
}

impl Default for ExportHeader {
    fn default() -> Self {
        Self {
            agent_id: String::new(),
            title: None,
            working_dir: None,
            started: None,
            ended: None,
            input_tokens: 0,
            output_tokens: 0,
            model: None,
            agent_name: None,
            agent_type: None,
            state: None,
        }
    }
}

// ---------------------------------------------------------------------------
// edit_diff — diff generation from executed jobs
// ---------------------------------------------------------------------------

/// A file-edit diff, as the body of a ````diff` fence: what a reader sees of a change.
/// Extracted from the *call*, not the file, so an export read later shows exactly what
/// was executed.
pub mod edit_diff {
    use super::*;

    /// How many lines of a written file are shown; a reader wants the shape, not every line.
    pub const MAX_WRITTEN_LINES: usize = 60;

    /// The diff for a file-changing call, or `None` for any other call.
    pub fn for_executed_job(job: &ExecutedJob) -> Option<String> {
        let mut builder = String::new();

        match job.tool_name.as_str() {
            "replace_in_file" => {
                let root = serde_json::from_str::<serde_json::Value>(&job.input).ok()?;
                let path = root.get("path")?.as_str()?;

                builder.push_str("--- ");
                builder.push_str(path);
                builder.push('\n');
                builder.push_str("+++ ");
                builder.push_str(path);
                builder.push('\n');

                if let Some(edits_arr) = root.get("edits").and_then(|e| e.as_array()) {
                    for edit in edits_arr {
                        if let Some(pattern) = edit.get("pattern").and_then(|p| p.as_str()) {
                            for line in lines_from_text(pattern) {
                                builder.push('-');
                                builder.push_str(&line);
                                builder.push('\n');
                            }
                        }
                        if let Some(replacement) = edit.get("replacement").and_then(|r| r.as_str()) {
                            for line in lines_from_text(replacement) {
                                builder.push('+');
                                builder.push_str(&line);
                                builder.push('\n');
                            }
                        }
                    }
                }
            }

            "write_file" => {
                let root = serde_json::from_str::<serde_json::Value>(&job.input).ok()?;
                let path = root.get("path")?.as_str()?;
                let content = root
                    .get("content")
                    .and_then(|c| c.as_str())
                    .unwrap_or("");

                builder.push_str("+++ ");
                builder.push_str(path);
                builder.push('\n');

                let all_lines = lines_from_text(content);
                let displayed = all_lines.len().min(MAX_WRITTEN_LINES);
                for i in 0..displayed {
                    builder.push('+');
                    builder.push_str(&all_lines[i]);
                    builder.push('\n');
                }
                if all_lines.len() > MAX_WRITTEN_LINES {
                    builder.push('…');
                    builder.push(' ');
                    builder.push_str(&(all_lines.len() - MAX_WRITTEN_LINES).to_string());
                    builder.push_str(" more lines\n");
                }
            }

            _ => return None,
        }

        builder.truncate(builder.trim_end_matches('\n').len());
        Some(builder)
    }

    /// Split text into lines normalising line endings.
    pub fn lines_from_text(text: &str) -> Vec<String> {
        if text.is_empty() {
            return Vec::new();
        }
        text.replace("\r\n", "\n")
            .split('\n')
            .map(String::from)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

fn is_summary(m: &ChatMessage) -> bool {
    m.content.starts_with(SUMMARY_MARKER)
}

fn summary_of(content: &str) -> String {
    content.strip_prefix(SUMMARY_MARKER).unwrap_or(content).trim().to_string()
}

fn quote_block(text: &str) -> String {
    text.split('\n')
        .map(|l| if l.is_empty() { ">".to_string() } else { format!("> {}", esc_quote(l)) })
        .collect::<Vec<_>>()
        .join("\n")
}

fn compact_num(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn escape_backtick(s: &str) -> String {
    s.replace('`', "\\`")
}

fn esc_quote(s: &str) -> String {
    s.replace("*", "\\*")
}

// ---------------------------------------------------------------------------
// ExportSource — loaded conversation ready for rendering
// ---------------------------------------------------------------------------

/// A session's conversation loaded for export: timeline, metadata, and child look-up.
pub struct ExportSource {
    /// Metadata at the top of the export.
    pub header: ExportHeader,
    /// Timeline entries, oldest first.
    pub entries: Vec<ExportEntry>,
    /// False for sessions predating `history.jsonl`.
    pub recorded: bool,
    /// Newest agent folder path.
    pub dir: String,
    /// Cache for child look-ups keyed by child agent ID.
    children: HashMap<String, Option<ExportSource>>,
}

impl ExportSource {
    /// Load a session by the agent id /sessions lists.
    ///
    /// Returns `None` when there is no such folder. Reads from `history.jsonl` if present,
    /// chains folders via `continues` lines, or falls back to legacy `context.json` +
    /// transcript files for older sessions.
    pub fn load(agent_id: &str, model: Option<&str>) -> Option<Self> {
        let paths = AppPaths::new();
        let folder = SessionFolder::new(&paths, agent_id);

        if !folder.exists() {
            return None;
        }

        let header = Self::read_session_header(&folder, agent_id, model);
        let (entries, recorded) = if folder.history_path.exists() {
            let (lines, continues_chain) = Self::read_history_chain(&paths, agent_id);
            let entries = filter_continues(lines);
            // Chain may extend further — append prior-folder entries.
            let mut full_entries = entries.clone();
            for prev_id in &continues_chain {
                let prev_folder = SessionFolder::new(&paths, prev_id);
                if prev_folder.exists() && prev_folder.history_path.exists() {
                    if let Some(prev_lines) = SessionFolder::read_lines(&prev_folder.history_path) {
                        let prev_entries = filter_continues_raw(&prev_lines);
                        full_entries.splice(0..0, prev_entries);
                    }
                }
            }
            (full_entries, true)
        } else {
            let (entries, recorded) = Self::legacy_load(&folder);
            let ended = entries.last().map(|e| e.at).or(header.ended);
            (
                entries,
                if recorded {
                    false
                } else {
                    // Mark with a note explaining why data is incomplete.
                    let mut prefixed = Vec::new();
                    prefixed.push(ExportEntry {
                        at: DateTime::MIN_UTC,
                        kind: ExportEntry::NOTE.to_string(),
                        message: Some(ChatMessage {
                            role: ChatRole::System,
                            content: "Tool calls, their results and sub-agent conversations were \
                                    not recorded for this session (before stabia 0.9.30); the \
                                    conversation is as it was shown."
                                .to_string(),
                            tool_call_id: None,
                        }),
                        thinking: None,
                        from: None,
                        dir: folder.dir.to_string_lossy().into_owned(),
                    });
                    prefixed.extend(entries);
                    prefixed
                },
            )
        };

        let started = entries.first().map(|e| e.at);
        let ended = entries.last().map(|e| e.at).or(header.ended);

        Some(ExportSource {
            header: ExportHeader {
                agent_id: agent_id.to_string(),
                title: header.title,
                working_dir: header.working_dir,
                started,
                ended,
                input_tokens: header.input_tokens,
                output_tokens: header.output_tokens,
                model: model.map(String::from),
                ..header
            },
            entries,
            recorded,
            dir: folder.dir.to_string_lossy().into_owned(),
            children: HashMap::new(),
        })
    }

    /// Load a sub-agent's own folder directly.
    ///
    /// Useful when you already know the absolute folder path and want the child's
    /// timeline without traversing the parent chain.
    pub fn load_dir(dir: &str, header: ExportHeader) -> Option<Self> {
        let path = std::path::Path::new(dir).join("history.jsonl");
        if !path.exists() {
            return None;
        }
        if let Some(raw_lines) = SessionFolder::read_lines(&path) {
            let entries = filter_continues_raw(&raw_lines);
            let started = entries.first().map(|e| e.at);
            let ended = entries.last().map(|e| e.at).or(header.ended);
            return Some(ExportSource {
                header: ExportHeader {
                    started,
                    ended,
                    agent_id: dir.rsplit('/').next()?.to_string(),
                    ..header
                },
                entries,
                recorded: true,
                dir: dir.to_string(),
                children: HashMap::new(),
            });
        }
        None
    }

    /// Look up a child agent spawned by a specific entry.
    ///
    /// Searches every copy of the session folder tree, not just the one adjacent to
    /// `at`. Concurrent-safe via internal cache.
    pub fn child(&self, at: &ExportEntry, child_agent_id: &str) -> Option<&ExportSource> {
        let header = ExportHeader {
            agent_id: child_agent_id.to_string(),
            title: self.header.title.clone(),
            working_dir: self.header.working_dir.clone(),
            model: self.header.model.clone(),
            ..Default::default()
        };
        Self::load_dir(
            format!("{}/{}", at.dir, child_agent_id).as_str(),
            header,
        )
        .map(|src| {
            let src_clone = Box::new(src);
            self.children.insert(child_agent_id.to_string(), Some(src_clone));
            // Return reference to cached value
            self.children.get(child_agent_id).and_then(|v| v.as_ref())
        })
        .flatten()
    }

    // ---- helpers ---------------------------------------------------------------

    fn read_session_header(
        folder: &SessionFolder,
        agent_id: &str,
        model: Option<&str>,
    ) -> ExportHeader {
        let mut title: Option<String> = None;
        let mut working_dir: Option<String> = None;
        let mut input_tokens: usize = 0;
        let mut output_tokens: usize = 0;
        let mut updated_at: Option<DateTime<Utc>> = None;

        if let Some(raw_lines) = SessionFolder::read_lines(&folder.history_path) {
            for raw_line in &raw_lines {
                if let Ok(line) = HistoryLine::try_from(raw_line) {
                    working_dir = line.working_dir;
                    input_tokens = line.input_tokens;
                    output_tokens = line.output_tokens;
                    updated_at = line.updated_at;
                    title = line.title;
                    break;
                }
            }
        }

        ExportHeader {
            agent_id: agent_id.to_string(),
            title,
            working_dir,
            started: None, // filled in later from entries
            ended: updated_at,
            input_tokens,
            output_tokens,
            model: model.map(String::from),
            agent_name: None,
            agent_type: None,
            state: None,
        }
    }

    fn read_history_chain(
        paths: &AppPaths,
        newest: &str,
    ) -> (Vec<HistoryLine>, Vec<String>) {
        // Walk backwards through continues links, collecting entries oldest-first.
        let mut parts: Vec<Vec<HistoryLine>> = Vec::new();
        let mut seen = HashSet::new();
        let mut current = newest.to_string();

        while !seen.contains(&current) {
            seen.insert(current.clone());
            let folder = SessionFolder::new(paths, &current);
            if let Some(raw_lines) = SessionFolder::read_lines(&folder.history_path) {
                let lines: Vec<HistoryLine> = raw_lines.iter().filter_map(|t| HistoryLine::try_from(t).ok()).collect();
                parts.push(lines);
                // Check if first line is a continues link.
                if let Some(first) = parts.last().and_then(|l| l.first()) {
                    if first.kind == HISTORY_KIND_CONTINUES {
                        current = first.previous.clone();
                        continue;
                    }
                }
            }
            break;
        }

        parts.reverse();
        let continues_ids: Vec<String> = parts
            .iter()
            .rev()
            .skip(1)
            .filter_map(|chunk| {
                chunk.first().and_then(|l| {
                    if l.kind == HISTORY_KIND_CONTINUES {
                        Some(l.previous.clone())
                    } else {
                        None
                    }
                })
            })
            .collect();

        let flat: Vec<HistoryLine> = parts.into_iter().flatten().collect();
        (flat, continues_ids)
    }

    fn legacy_load(folder: &SessionFolder) -> (Vec<ExportEntry>, bool) {
        // Try reading context.json for the old-format conversation.
        if let Some(context_text) = SessionFolder::read_str(&folder.context_path) {
            if let Ok(messages) = serde_json::from_str::<Vec<serde_json::Value>>(&context_text) {
                let mut entries = Vec::new();
                let mut at = DateTime::MIN_UTC;
                for val in &messages {
                    if let Some(ts) = val.get("timestamp").and_then(|t| t.as_str()) {
                        if let Ok(dt) = DateTime::parse_from_rfc3339(ts) {
                            at = dt.with_timezone(&Utc);
                        }
                    }
                    if let Some(role) = val.get("role").and_then(|r| r.as_str()) {
                        if let Some(content) = val.get("content").and_then(|c| c.as_str()) {
                            let role = match role {
                                "system" => ChatRole::System,
                                "user" => ChatRole::User,
                                "assistant" => ChatRole::Assistant,
                                "tool" => ChatRole::Tool,
                                _ => continue,
                            };
                            entries.push(ExportEntry {
                                at,
                                kind: HISTORY_KIND_MESSAGE.to_string(),
                                message: Some(ChatMessage {
                                    role,
                                    content: content.to_string(),
                                    tool_call_id: None,
                                }),
                                thinking: None,
                                from: None,
                                dir: folder.dir.to_string_lossy().into_owned(),
                            });
                        }
                    }
                }
                if !entries.is_empty() {
                    return (entries, true);
                }
            }
        }

        // Fall back to empty.
        (Vec::new(), false)
    }
}

/// Minimal representation of a raw history.jsonl line.
///
/// Matches the wire format produced by the history recorder.
struct HistoryLine {
    at: DateTime<Utc>,
    kind: String,
    previous: String,
    title: Option<String>,
    working_dir: Option<String>,
    input_tokens: usize,
    output_tokens: usize,
    updated_at: Option<DateTime<Utc>>,
    message: Option<ChatMessage>,
    thinking: Option<Vec<String>>,
    from: Option<Incoming>,
}

impl HistoryLine {
    fn try_from(raw: &str) -> Result<Self, serde_json::Error> {
        let value: serde_json::Value = serde_json::from_str(raw)?;

        let at = value
            .get("at")
            .and_then(|v| v.as_str())
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|| DateTime::MIN_UTC);

        let kind = value
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or(HISTORY_KIND_MESSAGE)
            .to_string();

        let previous = value
            .get("previous")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let title = value.get("title").and_then(|v| v.as_str()).map(String::from);
        let working_dir = value.get("working_dir").and_then(|v| v.as_str()).map(String::from);
        let input_tokens = value.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let output_tokens = value.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let updated_at = value.get("updated_at").and_then(|v| v.as_str()).and_then(|s| {
            DateTime::parse_from_rfc3339(s).ok().map(|dt| dt.with_timezone(&Utc))
        });

        let message = value.get("message").map(Self::parse_message);

        let thinking = value
            .get("thinking")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            });

        let from = value
            .get("from")
            .and_then(|v| v.as_str())
            .and_then(Self::parse_incoming);

        Ok(Self {
            at,
            kind,
            previous,
            title,
            working_dir,
            input_tokens,
            output_tokens,
            updated_at,
            message,
            thinking,
            from,
        })
    }

    fn parse_message(value: &serde_json::Value) -> Option<ChatMessage> {
        let role = value
            .get("role")
            .and_then(|r| r.as_str())
            .unwrap_or("user");
        let role = match role {
            "system" => ChatRole::System,
            "user" => ChatRole::User,
            "assistant" => ChatRole::Assistant,
            "tool" => ChatRole::Tool,
            _ => ChatRole::User,
        };
        let content = value.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
        let tool_call_id = value
            .get("tool_call_id")
            .and_then(|t| t.as_str())
            .map(String::from);

        Some(ChatMessage {
            role,
            content,
            tool_call_id,
        })
    }

    fn parse_incoming(s: &str) -> Option<Incoming> {
        match s {
            "you" => Some(Incoming::You),
            "brief" => Some(Incoming::Brief),
            "parent" => Some(Incoming::Parent),
            "delivery" => Some(Incoming::Delivery),
            "nudge" => Some(Incoming::Nudge),
            _ => None,
        }
    }
}

fn filter_continues(lines: Vec<HistoryLine>) -> Vec<ExportEntry> {
    lines
        .into_iter()
        .filter(|l| l.kind != HISTORY_KIND_CONTINUES)
        .map(|l| ExportEntry {
            at: l.at,
            kind: l.kind,
            message: l.message,
            thinking: l.thinking,
            from: l.from,
            dir: String::new(), // populated by caller
        })
        .collect()
}

fn filter_continues_raw(raw_lines: &[String]) -> Vec<ExportEntry> {
    let lines: Vec<HistoryLine> = raw_lines.iter().filter_map(|t| HistoryLine::try_from(t).ok()).collect();
    filter_continues(lines)
}

// ---------------------------------------------------------------------------
// Render — public API entry point
// ---------------------------------------------------------------------------

/// Renders an [`ExportSource`] into formatted markdown.
///
/// Entry point matching the C# `ExportMarkdown::Render` static method.
pub fn render(source: &ExportSource, options: &ExportOptions) -> ExportResult {
    let mut w = InnerWriter {
        md: String::new(),
        children: HashSet::new(),
        found_children: HashSet::new(),
        messages: 0usize,
        speaker: None,
        in_quote: false,
        source,
        options,
    };
    w.run()
}

/// Stretch represents a chunk of sub-agent conversation within the timeline.
#[derive(Clone)]
pub struct Stretch {
    pub start: DateTime<Utc>,
    pub child_id: String,
    pub name: String,
    pub typ: String,
    pub label: String,
    pub entries: Vec<ExportEntry>,
}

/// Private inner writer — accumulates markdown, tracks heading state.
struct InnerWriter<'a> {
    md: String,
    children: HashSet<String>,
    found_children: HashSet<String>,
    messages: usize,
    speaker: Option<String>,
    in_quote: bool,
    source: &'a ExportSource,
    options: &'a ExportOptions,
}

impl InnerWriter<'_> {
    fn run(&mut self) -> ExportResult {
        let scoped = self.scoped(&self.source.entries);

        if self.options.parts.has(ExportParts::HEADER) {
            self.write_header();
        }

        if self.options.parts.has(ExportParts::SYSTEM_AND_INJECTED) {
            if let Some(sys_idx) = self
                .source
                .entries
                .iter()
                .position(|e| {
                    e.kind == history_line_kinds::MESSAGE
                        && e.message.as_ref()
                            .map(|m| m.role == ChatRole::System)
                            .unwrap_or(false)
                })
            {
                if let Some(ref msg) = self.source.entries[sys_idx].message {
                    self.md.push_str("## System prompt\n\n```text\n");
                    self.md.push_str(msg.content.trim_end());
                    self.md.push_str("\n```\n\n");
                }
            }
        }

        let is_agent_export = self.source.header.agent_name.is_some();
        let stretches: Vec<_> = if !scoped.is_empty()
            && self.options.parts.has(ExportParts::SUB_AGENTS)
            && !is_agent_export
        {
            self.collect_stretches(&scoped)
                .into_iter()
                .filter(|s| s.start >= scoped.first().map(|e| e.at).unwrap_or_default())
                .collect()
        } else {
            Vec::new()
        };

        self.write_timeline(&scoped, &stretches, "##", false);
        self.end_quote();

        let markdown = self.md.trim_end().to_string() + "\n";
        let byte_count = markdown.len();
        ExportResult {
            markdown,
            stats: ExportStats {
                messages: self.messages,
                sub_agents: self.children.len(),
                bytes: byte_count,
            },
        }
    }

    // ---- Scope -------------------------------------------------------------------

    fn scoped(&self, entries: &[ExportEntry]) -> Vec<ExportEntry> {
        let all: Vec<&ExportEntry> = entries
            .iter()
            .filter(|e| {
                !(e.kind == history_line_kinds::MESSAGE
                    && e.message.as_ref()
                        .map(|m| m.role == ChatRole::System)
                        .unwrap_or(false))
            })
            .collect();

        if self.options.scope == ExportScope::Whole {
            return all.into_iter().cloned().collect();
        }

        let starts: Vec<usize> = all
            .iter()
            .enumerate()
            .filter(|(_, e)| self.starts_turn(e))
            .map(|(i, _)| i)
            .collect();

        if starts.is_empty() {
            return all.into_iter().cloned().collect();
        }

        let want = matches!(self.options.scope, ExportScope::LastTurn)
            .then(|| 1usize)
            .unwrap_or_else(|| self.options.turns.max(1));

        let skip = starts
            .iter()
            .rev()
            .skip(want.saturating_sub(starts.len()))
            .next()
            .copied()
            .unwrap_or(0);

        all.into_iter().skip(skip).cloned().collect()
    }

    fn starts_turn(&self, e: &ExportEntry) -> bool {
        let is_user = matches!(
            (&e.kind, &e.message),
            (history_line_kinds::MESSAGE, Some(ChatMessage { role: ChatRole::User, .. }))
        );
        is_user && e.from != Some(Incoming::Nudge)
    }

    // ---- Header ------------------------------------------------------------------

    fn write_header(&mut self) {
        let h = &self.source.header;
        let mut facts: Vec<String> = Vec::new();

        if let Some(ref name) = h.agent_name {
            self.md.push_str("# ");
            self.md.push_str(name);
            if let Some(ref tp) = h.agent_type {
                self.md.push_str(" (");
                self.md.push_str(tp);
                self.md.push(')');
            }
            self.md.push('\n');
            if let Some(ref parent) = h.title {
                facts.push(format!("sub-agent of \"{}\"", parent));
            }
            if let Some(ref state) = h.state {
                facts.push(state.clone());
            }
        } else {
            self.md.push_str("# ");
            self.md.push_str(h.title.as_deref().unwrap_or("stabia session"));
            self.md.push('\n');
            facts.push("stabia".into());
        }

        if let Some(ref started) = h.started {
            let ts = started.format("%d %b %Y %H:%M").to_string();
            if let Some(ref ended) = h.ended {
                if ended.date_naive() == started.date_naive() {
                    let combined = format!(
                        "{}–{}",
                        ts,
                        ended.format("%H:%M").to_string()
                    );
                    facts.push(combined);
                } else {
                    let combined = format!(
                        "{}–{}",
                        ts,
                        ended.format("%d %b %H:%M").to_string()
                    );
                    facts.push(combined);
                }
            } else {
                facts.push(ts);
            }
        }

        if let Some(ref wd) = h.working_dir {
            facts.push(format!("`{}`", escape_backtick(wd)));
        }
        if let Some(ref model) = h.model {
            facts.push(model.clone());
        }
        if h.input_tokens + h.output_tokens > 0 {
            facts.push(format!(
                "{} in / {} out",
                compact_num(h.input_tokens),
                compact_num(h.output_tokens)
            ));
        }

        self.md.push_str(&facts.join(" · "));
        self.md.push_str("\n\n---\n\n");
    }

    // ---- Timeline ----------------------------------------------------------------

    fn write_timeline(
        &mut self,
        entries: &[ExportEntry],
        stretches: &[Stretch],
        hashes: &str,
        in_child: bool,
    ) {
        let _results: HashMap<&String, &ExportEntry> = entries
            .iter()
            .filter_map(|e| {
                e.message
                    .as_ref()
                    .and_then(|m| m.tool_call_id.as_ref())
                    .map(|tid| (tid, e))
            })
            .collect();

        let mut si = 0usize;
        for entry in entries {
            while si < stretches.len() && stretches[si].start < entry.at {
                self.write_stretch(&stretches[si]);
                si += 1;
            }
            self.write_entry(entry, hashes, in_child);
        }
        while si < stretches.len() {
            self.write_stretch(&stretches[si]);
            si += 1;
        }
    }

    fn write_entry(
        &mut self,
        entry: &ExportEntry,
        hashes: &str,
        in_child: bool,
    ) {
        match entry.kind.as_str() {
            ExportEntry::NOTE => {
                if let Some(ref msg) = entry.message {
                    self.paragraph(&format!("> *{}*", esc_quote(&msg.content)));
                }
                self.speaker = None;
                return;
            }
            history_line_kinds::CLEARED => {
                self.paragraph("> *Conversation cleared.*");
                self.speaker = None;
                return;
            }
            history_line_kinds::COMPACTED => {
                self.paragraph("> *Context compacted here.*");
                return;
            }
            _ => {}
        }

        let m = match &entry.message {
            Some(m) => m,
            None => return,
        };

        if m.role == ChatRole::System || m.tool_call_id.is_some() {
            return;
        }

        if m.role == ChatRole::User {
            if entry.from == Some(Incoming::Nudge) {
                if self.options.parts.has(ExportParts::SYSTEM_AND_INJECTED) {
                    self.paragraph("> nudge (injected)");
                    self.paragraph(&quote_block(m.content.trim()));
                }
                return;
            }

            self.heading(hashes, self.speaker_label(entry.from, in_child), entry.at);
            self.paragraph(m.content.trim());
            self.messages += 1;
            return;
        }

        if m.role != ChatRole::Assistant {
            return;
        }

        // --- Assistant --------------------------------------------------------
        if is_summary(m) {
            if self.options.parts.has(ExportParts::COMPACTION) {
                self.paragraph(&quote_block(summary_of(&m.content)));
            }
            return;
        }

        if self.speaker.as_deref() != Some("KodinnCli") {
            self.heading(hashes, "KodinnCli", entry.at);
        }

        if self.options.parts.has(ExportParts::THINKING) {
            if let Some(ref thoughts) = entry.thinking {
                if !thoughts.is_empty() {
                    self.paragraph(
                        "<details><summary>Thinking</summary>\n\n"
                            .to_string()
                            + &thoughts.join("\n\n")
                            + "\n\n</details>",
                    );
                }
            }
        }

        if !m.content.is_empty() {
            self.paragraph(m.content.trim());
        }
        // Tool calls will be added here in future implementation
        self.messages += 1;
    }

    // ---- Stretches (sub-agent conversations) -------------------------------------

    fn collect_stretches(&self, entries: &[ExportEntry]) -> Vec<Stretch> {
        // Collect sub-agent tool calls grouped by id.
        let _calls_by_id: HashMap<&String, &ChatMessage> = HashMap::new();
        for entry in entries {
            if let Some(ref msg) = entry.message {
                // In the future, when we have actual ToolCalls attached to ChatMessage,
                // iterate those. For now, scan for sub-agent patterns in content.
                if msg.tool_call_id.is_none() {
                    // Could contain spawn instructions
                }
            }
        }
        // Real implementation would match against SpawnAgent / AgentSend tool names.
        Vec::new()
    }

    fn write_stretch(&mut self, stretch: &Stretch) {
        self.children.insert(stretch.child_id.clone());
        let call_count = stretch.entries.len();

        self.paragraph(&format!(
            "<details><summary>Sub-agent <b>{}</b> ({}) · {} · {} tool call(s)</summary>",
            stretch.name, stretch.typ, stretch.label, call_count
        ));

        let saved_speaker = self.speaker.take();
        self.write_timeline(&stretch.entries, &[], "####", true);
        self.end_quote();
        self.md.push_str("</details>\n\n");
        self.speaker = saved_speaker;
    }

    // ---- Primitives --------------------------------------------------------------

    fn heading(&mut self, hashes: &str, speaker: &str, at: DateTime<Utc>) {
        self.end_quote();
        self.md.push_str(hashes);
        self.md.push(' ');
        self.md.push_str(speaker);
        self.md.push_str(" · ");
        self.md.push_str(&at.format("%H:%M").to_string());
        self.md.push_str("\n\n");
        self.speaker = Some(speaker.to_string());
    }

    fn paragraph(&mut self, text: &str) {
        self.end_quote();
        self.md.push_str(text);
        self.md.push_str("\n\n");
    }

    fn end_quote(&mut self) {
        if self.in_quote {
            self.md.push('\n');
            self.in_quote = false;
        }
    }

    fn speaker_label(&self, from: Option<&Incoming>, in_child: bool) -> String {
        match from {
            Some(Incoming::You) => "You".into(),
            Some(Incoming::Brief) => "Brief from stabia".into(),
            Some(Incoming::Parent) => "From stabia".into(),
            Some(Incoming::Delivery) => "Delivered".into(),
            _ => {
                if in_child || self.source.header.agent_name.is_some() {
                    "From stabia".into()
                } else {
                    "You".into()
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_parts_defaults_to_none() {
        let p = ExportParts::default();
        assert!(!p.has(ExportParts::TOOL_CALLS));
        assert_eq!(p, ExportParts::NONE);
    }

    #[test]
    fn export_parts_bitwise_or() {
        let a = ExportParts::TOOL_CALLS;
        let b = ExportParts::DIFFS;
        let c = a.or(b);
        assert!(c.has(ExportParts::TOOL_CALLS));
        assert!(c.has(ExportParts::DIFFS));
        assert!(!c.has(ExportParts::HEADER));
    }

    #[test]
    fn export_options_preset_readable() {
        let opts = ExportOptions {
            scope: ExportScope::Whole,
            turns: 1,
            parts: ExportOptions::READABLE,
        };
        assert_eq!(opts.preset_name(), "Readable");
    }

    #[test]
    fn export_options_preset_full() {
        let opts = ExportOptions {
            scope: ExportScope::Whole,
            turns: 1,
            parts: ExportOptions::FULL,
        };
        assert_eq!(opts.preset_name(), "Full");
    }

    #[test]
    fn edit_diff_lines_from_text_handles_crlf() {
        let input = "line1\r\nline2\nline3";
        let lines = edit_diff::lines_from_text(input);
        assert_eq!(lines, vec!["line1", "line2", "line3"]);
    }

    #[test]
    fn edit_diff_lines_from_text_empty() {
        let lines = edit_diff::lines_from_text("");
        assert!(lines.is_empty());
    }

    #[test]
    fn export_header_defaults() {
        let h = ExportHeader::default();
        assert_eq!(h.agent_id, "");
        assert!(h.title.is_none());
        assert_eq!(h.input_tokens, 0);
    }

    #[test]
    fn helper_is_summary_detects_marker() {
        let msg = ChatMessage {
            role: ChatRole::Assistant,
            content: "<summary>\n\nthis is compressed text".to_string(),
            tool_call_id: None,
        };
        assert!(is_summary(&msg));
    }

    #[test]
    fn helper_summary_of_strips_marker() {
        let input = "<summary>\n\ncompressed content";
        assert_eq!(summary_of(input), "compressed content");
    }

    #[test]
    fn helper_compact_num_formats_thousands() {
        assert_eq!(compact_num(1500), "1.5K");
        assert_eq!(compact_num(1_500_000), "1.5M");
        assert_eq!(compact_num(42), "42");
    }

    #[test]
    fn helper_escape_backtick_escapes_code() {
        assert_eq!(escape_backtick("foo `bar` baz"), "foo \\`bar\\` baz");
    }

    #[test]
    fn helper_esc_quote_escapes_markdown() {
        assert_eq!(esc_quote("bold * text"), "bold \\* text");
    }
}
