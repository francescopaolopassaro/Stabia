//! The state of the interface and what changes it: keys, agent events, permission requests.
//! Each tab is a `Chat` with its own agent; `App` stands for the one in front.

use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event, EventStream, KeyCode,
    KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use futures::StreamExt;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use stabia_core::agents::extensions::{find_skills, Host, SkillTool};
use stabia_core::agents::background::Jobs;
use stabia_core::agents::checkpoints::Checkpoints;
use stabia_core::agents::memory::Memory;
use stabia_core::agents::types::agent_types;
use stabia_core::llm::thinking;
use stabia_core::llm::guard::{Guard, Guarded, Tpm};
use stabia_core::agents::team::Board;
use stabia_core::browser::BrowserTool;
use crate::remote;
use crate::roles;
use crate::overrides;
use crate::orchestra;
use crate::vim;
use stabia_core::agents::cron::Cron;
use stabia_core::llm::failover::FailoverRouter;
use std::collections::HashMap;
use crate::local;
use stabia_core::agents::cognition::Cognition;
use stabia_core::decision::Decisions;
use stabia_core::peers::Peers;
use crate::{admin, usage, work};
use stabia_core::agents::{Agent, AgentEvent, AgentSink, SendOutcome, SendResult, Inbox};
use stabia_core::compressor::squeeze::{CodeMode, Squeezer, TERSE};
use stabia_core::privacy_guard::shield::{Shield, Shielded};
use stabia_core::free_router::FreeRouter;
use stabia_core::jobs::builtin_tools::{register_builtins, shell_program};
use stabia_core::jobs::ToolRegistry;
use stabia_core::llm::catalog::{create_provider, presets, ProviderConfig, ProviderKind};
use stabia_core::llm::providers::FreeRouterProvider;
use stabia_core::llm::{ChatMessage, LlmProvider, ProviderError};
use stabia_core::permissions::{
    Approver, EditMode, PermissionChoice, PermissionGate, PermissionKind, PermissionPolicy, PermissionRequest,
    PermissionRulesStore, TrustState,
};

use crate::dock::{Stats, Tab};
use crate::settings::{self, Settings};
use crate::{commands, sessions, update, view};

/// How long an approval ignores the keyboard, so that typing does not answer it by accident.
const PROMPT_GUARD: Duration = Duration::from_millis(400);
const MAX_ENTRIES: usize = 2000;
const MAX_TABS: usize = 9;
const DEFAULT_WINDOW: u64 = 128_000;
/// Keys this early belong to the command that started the program, not to the entrance.
const INTRO_GRACE: Duration = Duration::from_millis(800);

#[derive(Default)]
pub struct Options {
    /// `None`: the default of the settings, else the Free Router.
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub intro: bool,
    /// Take up the last conversation of this folder.
    pub resume_last: bool,
    /// Take up this conversation, by id.
    pub resume: Option<String>,
    /// With `resume`: go on in a copy, leaving the original as it was.
    pub fork: bool,
}

pub(crate) enum Msg {
    /// A `/shell` command ended: tab, command, status, output.
    Shell(u64, String, String, String),
    /// A git command that talked to a server is over.
    Git(Result<String, String>),
    /// What a native plugin of a tab said on its own.
    Plugin(u64, stabia_core::plugins::Said),
    /// From work away from the screen: tab, what to say.
    Note(u64, Result<String, String>),
    /// Text from `stabia send`, and where to say what became of it.
    Remote(String, oneshot::Sender<Result<String, String>>),
    Agent(u64, AgentEvent),
    Ask(u64, PermissionRequest, bool, oneshot::Sender<PermissionChoice>),
    /// The agent wants to be told something.
    Question(u64, String, Vec<String>, oneshot::Sender<Option<String>>),
    Done(u64, Box<Agent>, Result<SendResult, ProviderError>),
    Info(String),
    Error(String),
    /// A background command is over, possibly leaving the wizard at another question.
    Finished(Mode),
}

pub(crate) enum Entry {
    User(String),
    Assistant(String),
    Thinking(String),
    /// `diff` holds the lines an edit removes (`-`) and adds (`+`).
    Tool { id: String, name: String, title: String, ok: Option<bool>, output: String, diff: Vec<String> },
    Notice(String),
    Info(String),
    Error(String),
}

/// What the input line is for.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) enum Mode {
    #[default]
    Chat,
    /// Free Router wizard: choosing a provider among these ids.
    Pick(Vec<String>),
    /// Free Router wizard: asking for the settings in `left`, then for the key.
    Field { provider: String, left: Vec<String>, settings: Vec<(String, String)> },
    /// The key of this saved provider.
    Key(String),
    /// The Free Router has a key that works: whether to answer with it.
    UseRouter,
}

impl Mode {
    pub fn is_secret(&self) -> bool {
        matches!(self, Mode::Key(_)) || matches!(self, Mode::Field { left, .. } if left.is_empty())
    }
}

/// Whose output.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Out {
    Agent(usize),
    Command(usize),
}

/// What a click or Enter on a button does.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Action {
    Output(Out),
    Dock(Tab),
    Chat(usize),
    Key(u8),
    Mode(EditMode),
    Trust(bool),
    Allow(PermissionKind),
    Forget(PermissionKind, String),
    Privacy,
    PrivacyRule(String),
    Compression,
    Terse,
    Code,
    Compact,
    GitPanel,
    FilesPanel,
    OpenFile(PathBuf),
    Folder(PathBuf),
    Model(String),
}

/// A question of the agent waiting in front of the composer.
pub(crate) struct Question {
    pub chat: u64,
    pub text: String,
    pub options: Vec<String>,
    pub selected: usize,
    reply: oneshot::Sender<Option<String>>,
}

pub(crate) struct Ask {
    pub chat: u64,
    pub request: PermissionRequest,
    pub offer_trust: bool,
    reply: oneshot::Sender<PermissionChoice>,
    since: Instant,
    pub scroll: u16,
    pub selected: usize,
}

impl Ask {
    /// The answers on offer, in the order they are numbered.
    pub fn choices(&self) -> Vec<(String, PermissionChoice)> {
        let mut choices = vec![("Yes".to_string(), PermissionChoice::Once)];
        if let Some(rule) = &self.request.always_rule {
            choices.push((format!("Yes, and don't ask again for: {rule}"), PermissionChoice::Always));
        }
        if self.offer_trust {
            choices.push(("Yes, and trust this folder".to_string(), PermissionChoice::TrustFolder));
        }
        choices.push(("No (esc)".to_string(), PermissionChoice::Deny));
        choices
    }
}

#[derive(Default)]
pub(crate) struct Input {
    pub text: String,
    /// Byte position, always on a character.
    pub cursor: usize,
    history: Vec<String>,
    at: usize,
    /// Large pastes, shown in the line as `[Pasted text #N +L lines]`.
    pastes: Vec<(String, String)>,
}

/// A row of the menu above the input.
#[derive(Clone, Debug)]
pub(crate) struct Completion {
    /// Where in the line it goes.
    from: usize,
    text: String,
    pub shown: String,
    /// A folder: the menu stays open.
    goes_on: bool,
    command: bool,
}

/// From this size a paste is shown by its name.
const PASTE_LINES: usize = 8;
const PASTE_CHARS: usize = 800;

impl Input {
    /// Showing a line brought back from the history.
    pub fn recalled(&self) -> bool {
        self.at < self.history.len()
    }

    /// Text pasted: a large one stands in the line as its name until it is sent.
    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines = text.lines().count();
        if lines < PASTE_LINES && text.chars().count() < PASTE_CHARS {
            return self.insert(&text);
        }
        let name = crate::lang::pasted(crate::lang::current(), self.pastes.len() + 1, lines);
        self.insert(&name);
        self.pastes.push((name, text));
    }

    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    fn previous(&self) -> usize {
        self.text[..self.cursor].chars().next_back().map_or(0, |c| self.cursor - c.len_utf8())
    }

    fn next(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    fn set(&mut self, text: String) {
        self.cursor = text.len();
        self.text = text;
    }

    pub fn take(&mut self, remember: bool) -> String {
        let mut text = std::mem::take(&mut self.text);
        for (name, pasted) in std::mem::take(&mut self.pastes) {
            text = text.replacen(&name, &pasted, 1);
        }
        self.cursor = 0;
        if remember && !text.trim().is_empty() {
            self.history.push(text.clone());
        }
        self.at = self.history.len();
        text
    }

    pub fn key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('j') if control => self.insert("\n"),
            KeyCode::Char('u') if control => self.set(String::new()),
            KeyCode::Char(c) if !control => self.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace => {
                let from = self.previous();
                self.text.replace_range(from..self.cursor, "");
                self.cursor = from;
            }
            KeyCode::Delete => {
                let to = self.next();
                self.text.replace_range(self.cursor..to, "");
            }
            KeyCode::Left => self.cursor = self.previous(),
            KeyCode::Right => self.cursor = self.next(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Up if self.at > 0 => {
                self.at -= 1;
                self.set(self.history[self.at].clone());
            }
            KeyCode::Down if self.at < self.history.len() => {
                self.at += 1;
                self.set(self.history.get(self.at).cloned().unwrap_or_default());
            }
            _ => {}
        }
    }
}

struct Sink(u64, mpsc::UnboundedSender<Msg>);

impl AgentSink for Sink {
    fn event(&self, event: AgentEvent) {
        let _ = self.1.send(Msg::Agent(self.0, event));
    }
}

struct Asker(u64, mpsc::UnboundedSender<Msg>);

#[async_trait]
impl Host for Asker {
    async fn ask(&self, question: &str, options: &[String]) -> Option<String> {
        let (reply, answer) = oneshot::channel();
        self.1.send(Msg::Question(self.0, question.to_string(), options.to_vec(), reply)).ok()?;
        answer.await.ok().flatten()
    }
}

#[async_trait]
impl Approver for Asker {
    async fn ask(&self, request: &PermissionRequest, offer_trust: bool) -> PermissionChoice {
        let (reply, answer) = oneshot::channel();
        if self.1.send(Msg::Ask(self.0, request.clone(), offer_trust, reply)).is_err() {
            return PermissionChoice::Deny;
        }
        answer.await.unwrap_or(PermissionChoice::Deny)
    }
}

/// One tab.
pub(crate) struct Chat {
    pub id: u64,
    /// Notified by Ctrl+B: what runs in the foreground goes on in the background.
    pub release: Arc<tokio::sync::Notify>,
    /// `None` while a turn is running: the agent is with its task.
    pub agent: Option<Box<Agent>>,
    pub policy: Arc<PermissionPolicy>,
    pub entries: Vec<Entry>,
    pub cancel: Option<CancellationToken>,
    /// Lines scrolled up from the bottom of the transcript.
    pub scroll: usize,
    pub provider_name: String,
    pub model: String,
    pub tokens: (u64, u64),
    /// When the running turn began.
    pub turn: Instant,
    pub stats: Stats,
    /// Under which id it is saved.
    pub session: Option<String>,
    pub title: String,
    /// Typed while a turn ran, not yet read by the model.
    pub inbox: Inbox,
    /// The configured provider this tab uses.
    pub provider_id: String,
    pub thinking: Option<String>,
    /// The same model, for questions asked beside the conversation.
    pub aside: Arc<dyn LlmProvider>,
    pub jobs: Jobs,
    /// Its commands left running.
    pub shells: stabia_core::agents::shells::Shells,
    pub native: Option<Arc<stabia_core::plugins::NativePlugins>>,
    pub checkpoints: Checkpoints,
    pub board: Board,
    pub browser: BrowserTool,
    /// Prompts scheduled by the agent of this tab.
    pub cron: Cron,
    /// Set with `/tag` and `/color`.
    pub label: String,
    pub color: Option<usize>,
    /// Where usage is recorded, and for which folder; nowhere in tests.
    ledger: Option<(PathBuf, String)>,
    /// The last failures of the models, for `/errors`.
    pub model_errors: Vec<String>,
}

/// The argument that says what a tool call is about.
fn title(name: &str, arguments: &serde_json::Value) -> String {
    let main = ["command", "file", "path", "pattern", "url", "source", "directory", "description", "question", "name"]
        .iter()
        .find_map(|k| arguments[k].as_str());
    let shown = match name {
        "shell_execute" => "Shell",
        "file_read" => "Read",
        "file_write" => "Write",
        "file_replace" => "Update",
        "glob_search" => "Glob",
        "grep_search" => "Grep",
        "dir_list" => "List",
        "dir_tree" => "Tree",
        "http_get" => "Fetch",
        "http_post" => "Post",
        "create_dir" => "Mkdir",
        "delete_file" => "Delete",
        "rename_file" => "Rename",
        "todo_write" => "Tasks",
        "task" => "Agent",
        "ask_user" => "Question",
        "exit_plan_mode" => "Plan",
        "skill" => "Skill",
        other => other,
    };
    match main {
        Some(main) => format!("{shown}({})", main.lines().next().unwrap_or_default()),
        None => shown.to_string(),
    }
}

/// What an edit is about to change, read from the call itself.
fn diff(name: &str, arguments: &serde_json::Value) -> Vec<String> {
    let lines = |mark: char, text: &str| text.lines().map(|l| format!("{mark} {l}")).collect::<Vec<_>>();
    match name {
        "file_write" => lines('+', arguments["content"].as_str().unwrap_or_default()),
        "file_replace" => arguments["replacements"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|r| {
                let mut both = lines('-', r["find"].as_str().unwrap_or_default());
                both.extend(lines('+', r["replacement"].as_str().unwrap_or_default()));
                both
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The transcript of a saved conversation.
pub(crate) fn entries_of(messages: &[ChatMessage]) -> Vec<Entry> {
    use stabia_core::llm::ChatRole;
    let mut entries = Vec::new();
    for message in messages {
        match message.role {
            ChatRole::User => entries.push(Entry::User(message.content.clone())),
            ChatRole::Assistant => {
                if !message.content.trim().is_empty() {
                    entries.push(Entry::Assistant(message.content.clone()));
                }
                entries.extend(message.tool_calls.iter().map(|c| Entry::Tool {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    title: title(&c.name, &c.arguments),
                    ok: Some(true),
                    output: String::new(),
                    diff: diff(&c.name, &c.arguments),
                }));
            }
            ChatRole::Tool => {
                let call = entries.iter_mut().rev().find(
                    |e| matches!(e, Entry::Tool { id, .. } if Some(id) == message.tool_call_id.as_ref()),
                );
                if let Some(Entry::Tool { output, .. }) = call {
                    *output = message.content.clone();
                }
            }
            ChatRole::System => {}
        }
    }
    entries
}

impl Chat {
    pub fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
        if self.entries.len() > MAX_ENTRIES {
            self.entries.drain(..self.entries.len() - MAX_ENTRIES);
        }
    }

    fn record(&self, record: usage::Record) {
        if let Some((file, folder)) = &self.ledger {
            usage::add(file, usage::Record { folder: folder.clone(), model: self.model.clone(), ..record });
        }
    }

    fn agent_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Text(t) => match self.entries.last_mut() {
                Some(Entry::Assistant(text)) => text.push_str(&t),
                _ => self.push(Entry::Assistant(t)),
            },
            AgentEvent::Thinking(t) => match self.entries.last_mut() {
                Some(Entry::Thinking(text)) => text.push_str(&t),
                _ => self.push(Entry::Thinking(t)),
            },
            // Kept by the app, which holds the errands.
            AgentEvent::Errand { .. } => {}
            AgentEvent::ToolStarted { id, name, arguments, diff: changes } => {
                self.stats.started(&name);
                let (title, diff) = (title(&name, &arguments), if changes.is_empty() { diff(&name, &arguments) } else { changes });
                self.push(Entry::Tool { id, name, title, ok: None, output: String::new(), diff });
            }
            AgentEvent::ToolFinished { id, name, ok, output } => {
                // A sub-agent is counted under its type.
                let kind = self.entries.iter().rev().find_map(|e| match e {
                    Entry::Tool { id: i, title, .. } if *i == id && name == "task" => Some(format!("task {}", title.split(['(', ')']).nth(1).unwrap_or_default())),
                    _ => None,
                });
                self.record(usage::Record { tool: Some(kind.unwrap_or_else(|| name.clone())), failed: !ok, ..Default::default() });
                let call = self.entries.iter_mut().rev().find(|e| matches!(e, Entry::Tool { id: i, ok: None, .. } if *i == id));
                if let Some(Entry::Tool { name, title, ok: state, output: shown, .. }) = call {
                    *state = Some(ok);
                    self.stats.finished(name, title, ok);
                    *shown = output;
                }
            }
            AgentEvent::Notice(text) => {
                self.stats.log(&text);
                match self.entries.last_mut() {
                    // A countdown replaces itself instead of piling up.
                    Some(Entry::Notice(last))
                        if ["every route is resting", "retrying in"].iter().any(|w| text.contains(w) && last.contains(w)) =>
                    {
                        *last = text;
                    }
                    _ => self.push(Entry::Notice(text)),
                }
            }
            AgentEvent::Usage(u) => {
                self.record(usage::Record {
                    input: u.input_tokens,
                    output: u.output_tokens,
                    cached: u.cached_input_tokens,
                    cost: u.cost,
                    pace: u.pace,
                    ..Default::default()
                });
                self.stats.usage(u.input_tokens, u.output_tokens, u.pace);
                self.tokens.0 += u.input_tokens;
                self.tokens.1 += u.output_tokens;
            }
            AgentEvent::Tasks(tasks) => self.stats.tasks = tasks,
            AgentEvent::Compacted => self.push(Entry::Notice("conversation compacted to a summary".into())),
            AgentEvent::Message { from } => self.push(Entry::Notice(format!("message from {from}"))),
            AgentEvent::BackgroundDone { id, description } => {
                self.push(Entry::Notice(format!("background agent #{id} ({description}) has ended")));
            }
        }
    }
}

pub(crate) struct App {
    pub chats: Vec<Chat>,
    pub active: usize,
    next_id: u64,
    /// The last minute in which the bots' schedules were read.
    bots_minute: i64,
    pub vim: vim::Vim,
    pub router: Arc<FreeRouter>,
    rules: Arc<PermissionRulesStore>,
    pub root: PathBuf,
    pub settings: Settings,
    pub sessions: Option<sessions::Store>,
    pub tx: mpsc::UnboundedSender<Msg>,
    pub input: Input,
    pub mode: Mode,
    pub asks: VecDeque<Ask>,
    pub questions: VecDeque<Question>,
    pub shield: Arc<Shield>,
    pub squeezer: Arc<Squeezer>,
    /// Where the buttons of the last frame are.
    pub hits: Vec<(ratatui::layout::Rect, Action)>,
    /// The keyboard is on the dock, among these rows.
    pub dock_focus: bool,
    pub dock_row: usize,
    pub dock_rows: Vec<Action>,
    pub mouse: bool,
    /// The rate limit and watchdog every tab shares.
    pub guard: Arc<Guard>,
    pub decisions: Arc<Decisions>,
    /// This session among the others; `None` in tests.
    pub peers: Option<Peers>,
    pub errands: Vec<local::Errand>,
    peers_heard: Instant,
    /// Set by `/remote on`.
    pub remote: Option<remote::Listening>,
    /// `/shell` asked for a terminal.
    pub shell_requested: bool,
    /// A file shown over the conversation; Esc closes it.
    pub viewer: Option<crate::parity::Viewer>,
    /// The tree, the files open in tabs and their editor.
    pub files: crate::files::Files,
    /// The repository as the git dock shows it, read when the dock is opened.
    pub git_summary: Option<crate::git::repo::Status>,
    /// The git panel, over everything; Esc closes it.
    pub git: Option<crate::git::Panel>,
    /// The Free Router's keys, over everything; Esc closes it.
    pub router_panel: Option<crate::router_panel::RouterPanel>,
    /// `/config`, and how much was said before its last command.
    pub config_panel: Option<(crate::config_panel::ConfigPanel, usize)>,
    pub status_command: crate::status::StatusCommand,
    /// A wizard or `/freerouter` task is running.
    pub working: bool,
    pub started: Instant,
    /// When the entrance began; `None` once over.
    pub intro: Option<Instant>,
    /// The rows of the header, as last drawn.
    pub band: u16,
    pub quit: bool,
    pub dock_tab: Tab,
    pub dock_shown: bool,
    /// The command highlighted in the menu.
    pub menu: usize,
    /// The paths last listed for an `@`, by what was typed: the tree is not walked at each frame.
    found_paths: std::cell::RefCell<Option<(PathBuf, String, Vec<String>)>>,
    /// The input for which the paths were dismissed with Esc.
    no_paths: Option<String>,
    quit_armed: Option<Instant>,
    rewind_armed: Option<Instant>,
}

impl Deref for App {
    type Target = Chat;
    fn deref(&self) -> &Chat {
        &self.chats[self.active]
    }
}

impl DerefMut for App {
    fn deref_mut(&mut self) -> &mut Chat {
        &mut self.chats[self.active]
    }
}

/// The provider asked for on the command line or with `/model`.
/// The configuration of a provider, saved or preset.
pub(crate) fn model_config(
    id: &str,
    model: Option<&str>,
    base_url: Option<&str>,
    saved: &Settings,
) -> Result<ProviderConfig, String> {
    let mut config = match saved.providers.get(id) {
        Some(provider) => provider.config(id)?,
        None => ProviderConfig::from_preset(id).ok_or_else(|| {
            let known: Vec<&str> =
                saved.providers.keys().map(String::as_str).chain(presets().iter().map(|p| p.id)).collect();
            format!("unknown provider '{id}'. Known: {}", known.join(", "))
        })?,
    };
    if let Some(model) = model {
        config.model = model.to_string();
    }
    if let Some(url) = base_url {
        config.base_url = url.to_string();
    }
    Ok(config)
}

/// The context window assumed for a provider; `STABIA_CONTEXT_WINDOW` overrides it, as a small
/// local model needs.
pub(crate) fn window_for(provider: &str, router: &FreeRouter) -> u64 {
    if let Some(set) = std::env::var("STABIA_CONTEXT_WINDOW").ok().and_then(|v| v.parse().ok()) {
        return set;
    }
    if provider == "free-router" {
        router.suggested_window()
    } else {
        DEFAULT_WINDOW
    }
}

/// The native plugins of the user, run by this same program; what they say goes to `tab`.
pub(crate) fn native_plugins(root: &std::path::Path, tab: Option<(mpsc::UnboundedSender<Msg>, u64)>) -> Option<Arc<stabia_core::plugins::NativePlugins>> {
    let found = stabia_core::plugins::find(&settings::home(), &crate::overrides::get().plugin_dirs);
    let host = std::env::current_exe().ok().filter(|_| !found.is_empty() && !cfg!(test))?;
    let (said, mut saying) = mpsc::unbounded_channel();
    if let Some((tx, chat)) = tab {
        tokio::spawn(async move {
            while let Some(said) = saying.recv().await {
                let _ = tx.send(Msg::Plugin(chat, said));
            }
        });
    }
    Some(Arc::new(stabia_core::plugins::NativePlugins::new(host, root.to_path_buf(), found, said)))
}

/// The advisor of the settings, its providers built by `provider`.
pub(crate) fn advisor(
    settings: &crate::settings::AdvisorSettings,
    provider: impl Fn(&str) -> Option<Arc<dyn LlmProvider>>,
) -> Option<stabia_core::agents::Advisor> {
    Some(stabia_core::agents::Advisor {
        provider: provider(&settings.provider)?,
        security: settings.security.as_deref().and_then(&provider),
        before_plan: settings.before_plan,
        before_done: settings.before_done,
        same_error: settings.same_error,
        critical: settings.critical.clone(),
        most: settings.most,
        done_rounds: settings.done_rounds,
    })
}

/// The saved providers, for the hooks that name one as their model.
pub(crate) fn hook_models(router: &Arc<FreeRouter>, saved: &Settings) -> stabia_core::agents::ModelByName {
    let (router, saved) = (Arc::clone(router), saved.clone());
    Arc::new(move |name| provider_at(name, None, None, None, &router, &saved).ok())
}

pub(crate) fn provider_for(
    id: &str,
    model: Option<&str>,
    base_url: Option<&str>,
    router: &Arc<FreeRouter>,
    saved: &Settings,
) -> Result<Arc<dyn LlmProvider>, String> {
    let level = saved.providers.get(id).and_then(|p| p.thinking.clone());
    provider_at(id, model, base_url, level.as_deref(), router, saved)
}

/// The provider, asking for the given thinking level.
pub(crate) fn provider_at(
    id: &str,
    model: Option<&str>,
    base_url: Option<&str>,
    level: Option<&str>,
    router: &Arc<FreeRouter>,
    saved: &Settings,
) -> Result<Arc<dyn LlmProvider>, String> {
    let effort = overrides::get().effort.as_deref();
    let provider = provider_exact(id, model, base_url, effort.or(level), router, saved)?;
    // `--fallback-model`, then `/failover`: tried when the one before fails before answering.
    let set = overrides::get();
    let second = set.fallback_provider.as_deref().unwrap_or(id);
    let mut others = Vec::new();
    if (set.fallback_provider.is_some() || set.fallback_model.is_some()) && !(second == id && set.fallback_model.as_deref() == model) {
        others.push(provider_exact(second, set.fallback_model.as_deref(), None, effort.or(level), router, saved)?);
    }
    // One that cannot be built is left out rather than stopping the one that can.
    others.extend(saved.failover.iter().filter(|n| *n != id).filter_map(|n| provider_exact(n, None, None, None, router, saved).ok()));
    if others.is_empty() {
        return Ok(provider);
    }
    let chain = std::iter::once(provider).chain(others).map(|p| Box::new(roles::Held(p)) as Box<dyn LlmProvider>);
    Ok(Arc::new(FailoverRouter::new(chain.collect())))
}

fn provider_exact(
    id: &str,
    model: Option<&str>,
    base_url: Option<&str>,
    level: Option<&str>,
    router: &Arc<FreeRouter>,
    saved: &Settings,
) -> Result<Arc<dyn LlmProvider>, String> {
    let mut config = model_config(id, model, base_url, saved)?;
    if config.kind == ProviderKind::FreeRouter {
        // Shared with `/freerouter`, so that what is set up there is used at once.
        return Ok(Arc::new(FreeRouterProvider::new(config.id, config.name, config.model, Arc::clone(router))));
    }
    if config.model.is_empty() {
        return Err(format!("'{id}' has no default model: give one"));
    }
    let variable = format!("{}_API_KEY", id.to_uppercase().replace('-', "_"));
    if config.api_key.is_none() {
        config.api_key = std::env::var(variable).or_else(|_| std::env::var("STABIA_API_KEY")).ok();
    }
    // A level saved for one model may mean nothing to another.
    if let Err(e) = thinking::apply(&mut config, level) {
        tracing::warn!("{e}");
    }
    create_provider(config).map(Arc::from).map_err(|e| e.to_string())
}

pub(crate) fn system_prompt(root: &std::path::Path, trusted: bool) -> String {
    let (shell, _, _) = stabia_core::jobs::builtin_tools::command_shell();
    let mut prompt = format!(
        "You are Stabia, a coding agent working in a terminal for the person you are talking to.\n\
         Working folder: {}\nOperating system: {}\nShell: {}\n\
         Read before you change, keep changes to what was asked, and check your work by running it \
         when you can. For work of several steps keep the list with todo_write. Say plainly what you \
         did and what failed. Answer in the language of the user.",
        root.display(),
        std::env::consts::OS,
        shell.file_stem().and_then(|s| s.to_str()).unwrap_or("sh"),
    );
    // What was learned in earlier sessions.
    let index = Memory::new(&settings::home(), root).index();
    if !index.is_empty() {
        prompt.push_str(&format!("\n\n# Notes from earlier sessions (read one with the memory tool)\n{index}"));
    }
    // The user's own instructions, then the project's from a folder the user trusts.
    let home = dirs::home_dir().unwrap_or_default();
    for (file, text) in stabia_core::agents::instructions::find(root, &home, trusted) {
        prompt.push_str(&format!("\n\n# Instructions ({}); where they disagree with anything above, follow them\n{text}", file.display()));
    }
    prompt
}

impl App {
    /// A new conversation answered by `provider`.
    fn chat(&mut self, provider_id: &str, provider: Arc<dyn LlmProvider>) -> Chat {
        self.next_id += 1;
        let id = self.next_id;
        let release = Arc::new(tokio::sync::Notify::new());
        let edits = self.rules.edit_mode(&self.root).unwrap_or_default();
        let (_, _, posix) = shell_program();
        let policy = Arc::new(
            PermissionPolicy::new(self.root.clone(), Arc::clone(&self.rules), edits)
                .with_posix_shell(posix)
                .with_read_folders(&overrides::get().add_dirs),
        );
        let mut tools = ToolRegistry::new(self.root.clone());
        register_builtins(&mut tools);
        let home = settings::home();
        let trusted = policy.trust() == TrustState::Trusted;
        let mut skill_folders = overrides::plugin_folders("skills");
        skill_folders.push(home.join("skills"));
        if trusted {
            skill_folders.push(self.root.join(".stabia").join("skills"));
        }
        let skills = find_skills(&skill_folders);
        if !skills.is_empty() {
            tools.register(Box::new(SkillTool::new(skills)));
        }
        let (hooks, waiting) = crate::parity::hooks_for(&home, &self.root, trusted);
        if waiting {
            self.info("This project has hooks that do not run until you approve them: /hooks review");
        }
        let problem = hooks.as_ref().err().cloned();
        let provider_name = provider.display_name().to_string();
        let model = provider.model_id().to_string();
        let window = window_for(provider.provider_id(), &self.router);
        // Everything that goes to a model passes through the shield.
        let provider = self.wrapped(provider_id, provider);
        let board = Board::default();
        let browser = BrowserTool::default();
        let cron = Cron::default();
        let aside = Arc::clone(&provider);
        let (jobs, checkpoints) = (Jobs::default(), Checkpoints::default());
        let mut prompt = system_prompt(&self.root, trusted);
        if let Some(wanted) = &self.settings.output_style {
            let styles = admin::styles(&[home.join("output-styles")]);
            if let Some(style) = styles.iter().find(|s| s.name == *wanted && !s.prompt.is_empty()) {
                prompt.push_str(&format!("\n\n# Output style: {}\n{}", style.name, style.prompt));
            }
        }
        if self.squeezer.config().enabled && self.squeezer.config().terse {
            prompt.push_str("\n\n");
            prompt.push_str(TERSE);
        }
        let prompt = overrides::prompt(prompt);
        let inbox = Inbox::default();
        let mut agent = Agent::new(
            provider,
            tools,
            Arc::clone(&policy),
            Arc::new(PermissionGate::new(Asker(id, self.tx.clone()))),
            Arc::new(Sink(id, self.tx.clone())),
            prompt,
        )
        .with_context_window(window)
        .with_reviewer(self.settings.reviewer.as_ref().and_then(|name| {
            let provider = provider_for(name, None, None, &self.router, &self.settings).ok()?;
            Some(Arc::from(self.wrapped(name, provider)))
        }))
        .with_probe(model_config(provider_id, Some(&model), None, &self.settings).ok())
        .with_advisor(self.settings.advisor.as_ref().and_then(|settings| {
            advisor(settings, |name| {
                let provider = provider_for(name, None, None, &self.router, &self.settings).ok()?;
                Some(Arc::from(self.wrapped(name, provider)))
            })
        }))
        .with_release(Arc::clone(&release))
        .with_host(Arc::new(Asker(id, self.tx.clone())))
        .with_hooks(hooks.unwrap_or_default())
        .with_hook_models(hook_models(&self.router, &self.settings))
        .with_squeezer(Arc::clone(&self.squeezer))
        .with_inbox(Arc::clone(&inbox))
        .with_jobs(jobs.clone())
        .with_checkpoints(checkpoints.clone())
        .with_board(board.clone())
        .with_browser(browser.clone())
        .with_decisions(Arc::clone(&self.decisions))
        .with_cognition(Arc::new(Cognition::for_project(&home, &self.root)))
        .with_agent_types(agent_types(&work::type_folders(&self.root, trusted)))
        .with_memory(Memory::new(&home, &self.root));
        if !cfg!(test) {
            agent = agent.with_mcp(home.join("mcp.json"));
        }
        agent = overrides::apply(agent).with_cron(cron.clone());
        let mut stats = Stats::new(window);
        if let Some(problem) = &problem {
            stats.log(problem);
        }
        let native = native_plugins(&self.root, Some((self.tx.clone(), id)));
        if let Some(native) = &native {
            agent = agent.with_native(Arc::clone(native));
        }
        let shells = agent.shells();
        Chat {
            id,
            agent: Some(Box::new(agent)),
            policy,
            entries: Vec::new(),
            release,
            cancel: None,
            scroll: 0,
            provider_name,
            model,
            tokens: (0, 0),
            turn: Instant::now(),
            stats,
            session: None,
            title: String::new(),
            inbox,
            provider_id: provider_id.to_string(),
            thinking: self.settings.providers.get(provider_id).and_then(|p| p.thinking.clone()),
            aside,
            jobs,
            shells,
            native,
            checkpoints,
            board,
            browser,
            cron: cron.clone(),
            label: String::new(),
            color: None,
            model_errors: Vec::new(),
            ledger: (!cfg!(test)).then(|| (home.join("usage.jsonl"), self.root.display().to_string())),
        }
    }

    pub fn new_tab(&mut self, provider: &str, model: Option<&str>) -> Result<(), String> {
        if self.chats.len() >= MAX_TABS {
            return Err(format!("{MAX_TABS} tabs are enough: close one with /tab close"));
        }
        let id = provider;
        let provider = provider_for(id, model, None, &self.router, &self.settings)?;
        let chat = self.chat(id, provider);
        self.chats.push(chat);
        self.active = self.chats.len() - 1;
        self.apply_roles();
        Ok(())
    }

    /// Privacy inside, rate limit and watchdog outside.
    pub(crate) fn wrapped(&self, id: &str, provider: Arc<dyn LlmProvider>) -> Arc<dyn LlmProvider> {
        let local = model_config(id, Some(provider.model_id()), None, &self.settings)
            .is_ok_and(|c| matches!(c.kind, ProviderKind::Ollama | ProviderKind::Desireeia));
        let shielded = Arc::new(Shielded::new(provider, Arc::clone(&self.shield)));
        Arc::new(Guarded::new(shielded, Arc::clone(&self.guard), local))
    }

    /// Whether a role's choice can be built.
    pub fn try_provider(&self, choice: &roles::Choice) -> Result<Box<dyn LlmProvider>, String> {
        provider_for(&choice.provider, choice.model.as_deref(), None, &self.router, &self.settings)
            .map(|p| Box::new(roles::Held(p)) as Box<dyn LlmProvider>)
    }

    /// Gives every idle agent the models of the roles, behind the same shield and watchdog.
    pub fn apply_roles(&mut self) {
        let saved = if cfg!(test) { Default::default() } else { roles::load(&settings::home()) };
        let (built, problems) = roles::build(&saved, |choice| self.try_provider(choice));
        let wrapped: HashMap<String, Arc<dyn LlmProvider>> = roles::shared(built)
            .into_iter()
            .map(|(role, provider)| {
                let id = saved[&role][0].provider.clone();
                (role, self.wrapped(&id, provider))
            })
            .collect();
        for chat in &mut self.chats {
            if let Some(agent) = chat.agent.as_mut() {
                agent.set_roles(wrapped.clone());
            }
        }
        problems.into_iter().for_each(|p| self.error(p));
    }

    /// Has another model, or the same at another level, answer this tab.
    pub fn switch_model(&mut self, id: &str, model: Option<&str>, level: Option<&str>) -> Result<(), String> {
        if self.agent.is_none() {
            return Err("A turn is running: stop it first (Esc).".into());
        }
        let provider = provider_at(id, model, None, level, &self.router, &self.settings)?;
        self.provider_name = provider.display_name().to_string();
        self.model = provider.model_id().to_string();
        self.provider_id = id.to_string();
        self.thinking = level.map(str::to_string);
        let provider = self.wrapped(id, provider);
        self.aside = Arc::clone(&provider);
        if let Some(agent) = self.agent.as_mut() {
            agent.swap_provider(provider);
        }
        Ok(())
    }

    /// Starts a background agent from a command.
    pub fn start_background(&mut self, kind: &str, prompt: &str) {
        let description: String = prompt.chars().take(60).collect();
        let started = match &self.agent {
            Some(agent) => agent.background(kind, "", &description, prompt.to_string()),
            None => return self.error("A turn is running: stop it first (Esc)."),
        };
        match started {
            Some(id) => self.info(format!("Started #{id}: /tasks shows it.")),
            None => self.error(format!("No agent type '{kind}'.")),
        }
    }

    /// Starts a background agent the team calls `name`.
    pub fn start_named(&mut self, kind: &str, name: &str, description: &str, prompt: String) {
        let started = match &self.agent {
            Some(agent) => agent.background(kind, name, description, prompt),
            None => return self.error("A turn is running: stop it first (Esc)."),
        };
        match started {
            Some(id) => self.info(format!("Started {name} (#{id}): /swarm shows the workers.")),
            None => self.error(format!("No agent type '{kind}'.")),
        }
    }

    /// A prompt or a command from another program, for the tab in front.
    fn from_outside(&mut self, text: &str) -> Result<String, String> {
        let text = text.trim();
        let Some(word) = text.split_whitespace().next() else {
            return Err("nothing to send".into());
        };
        if !text.starts_with('/') {
            self.ask_agent(text.to_string(), format!("(remote) {text}"));
            return Ok("sent: what it does, and what it asks, is on the screen".into());
        }
        if !remote::ALLOWED.contains(&word.to_lowercase().as_str()) {
            return Err(format!("{word} can only be typed at the screen"));
        }
        let before = self.entries.len();
        commands::run(self, text);
        let said: Vec<String> = self.entries[before.min(self.entries.len())..]
            .iter()
            .filter_map(|e| match e {
                Entry::Info(t) | Entry::Error(t) => Some(t.clone()),
                _ => None,
            })
            .collect();
        Ok(if said.is_empty() { "done".into() } else { said.join("\n") })
    }

    /// Announces this session to the others of this machine.
    pub fn join_peers(&mut self) {
        let folder = self.root.display().to_string();
        let name = self.root.file_name().map_or_else(|| "stabia".to_string(), |n| n.to_string_lossy().into_owned());
        match Peers::join(&settings::home(), &name, &folder) {
            Ok(peers) => self.peers = Some(peers),
            Err(e) => self.error(format!("not announced to the other sessions: {e}")),
        }
    }

    /// Every two seconds: says we are here and shows what others wrote. A message from another
    /// session is shown to the user, never given to the agent as an instruction.
    pub fn hear_peers(&mut self) {
        if self.peers_heard.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.peers_heard = Instant::now();
        let Some(peers) = &mut self.peers else { return };
        let _ = peers.announce();
        for message in peers.receive() {
            self.info(format!("✉ from {}: {}", view::clean(&message.from), view::clean(&message.text)));
        }
    }

    /// Sends what is scheduled for this minute: each tab its own prompts, and the bots with a
    /// schedule. Only while Stabia is open.
    pub fn run_due(&mut self) {
        let now = chrono::Local::now();
        let front = self.active;
        for at in 0..self.chats.len() {
            for prompt in self.chats[at].cron.due(now) {
                self.active = at;
                let shown = format!("⏰ {prompt}");
                self.ask_agent(prompt, shown);
            }
        }
        self.active = front;
        let minute = now.timestamp().div_euclid(60);
        if self.bots_minute != minute {
            self.bots_minute = minute;
            orchestra::run_scheduled(self, now);
        }
    }

    /// Takes up what reached an idle tab's inbox.
    fn run_waiting(&mut self, at: usize) {
        let chat = &self.chats[at];
        if chat.agent.is_none() {
            return;
        }
        let left = std::mem::take(&mut *chat.inbox.lock().unwrap_or_else(|e| e.into_inner()));
        if left.is_empty() {
            return;
        }
        let front = std::mem::replace(&mut self.active, at);
        self.run_turn(left.join("\n\n"));
        self.active = front;
    }

    pub fn close_tab(&mut self) {
        if self.chats.len() == 1 {
            self.quit = true;
            return;
        }
        self.stop();
        self.log_session("close");
        self.chats.remove(self.active);
        self.active = self.active.min(self.chats.len() - 1);
    }

    pub fn default_provider(&self) -> String {
        self.settings.default_provider.clone().unwrap_or_else(|| "free-router".into())
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.push(Entry::Info(text.into()));
    }

    pub fn error(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.stats.log(&text);
        self.push(Entry::Error(text));
    }

    /// What quitting now would stop, in every tab; empty when nothing runs.
    fn still_running(&self) -> String {
        let commands: usize = self.chats.iter().map(|c| c.shells.running()).sum();
        let agents: usize = self.chats.iter().map(|c| c.jobs.running()).sum();
        if commands + agents == 0 {
            return String::new();
        }
        format!("Still running: {agents} background agent(s), {commands} command(s). Quitting stops them. ")
    }

    pub fn busy(&self) -> bool {
        self.cancel.is_some() || self.working
    }

    pub fn replay_intro(&mut self) {
        self.intro = Some(Instant::now());
    }

    pub fn end_intro(&mut self) {
        self.intro = None;
    }

    fn send(&mut self, prompt: String) {
        let shown = prompt.clone();
        self.ask_agent(prompt, shown);
    }

    /// Starts a turn with `prompt`, showing `shown` as what the user said. While one is running
    /// the text waits for its next step.
    pub fn ask_agent(&mut self, prompt: String, shown: String) {
        if self.cancel.is_some() {
            self.inbox.lock().unwrap_or_else(|e| e.into_inner()).push(prompt);
            self.push(Entry::User(shown));
            self.scroll = 0;
            return;
        }
        if self.agent.is_none() {
            return;
        }
        if self.title.is_empty() {
            self.title = shown.lines().next().unwrap_or_default().chars().take(60).collect();
        }
        self.push(Entry::User(shown));
        self.run_turn(prompt);
    }

    fn run_turn(&mut self, prompt: String) {
        let Some(mut agent) = self.agent.take() else {
            return;
        };
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        self.scroll = 0;
        self.turn = Instant::now();
        let (tx, id) = (self.tx.clone(), self.id);
        tokio::spawn(async move {
            let result = agent.send(prompt, cancel).await;
            let _ = tx.send(Msg::Done(id, agent, result));
        });
    }

    /// Summarises the conversation in front to free room.
    pub fn compact(&mut self, focus: &str) {
        let Some(mut agent) = self.agent.take() else {
            return self.error("A turn is running: stop it first (Esc).");
        };
        agent.set_compact_focus(focus);
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        self.turn = Instant::now();
        let (tx, id) = (self.tx.clone(), self.id);
        tokio::spawn(async move {
            let result = agent
                .compact(cancel)
                .await
                .map(|()| SendResult { text: String::new(), outcome: SendOutcome::Completed });
            let _ = tx.send(Msg::Done(id, agent, result));
        });
    }

    pub fn memory(&self) -> Memory {
        Memory::new(&settings::home(), &self.root)
    }

    pub fn save_front(&mut self) {
        self.save(self.active);
    }

    fn save(&mut self, at: usize) {
        let (Some(store), Some(chat)) = (&mut self.sessions, self.chats.get_mut(at)) else {
            return;
        };
        let Some(agent) = &chat.agent else {
            return;
        };
        match store.save(chat.session.as_deref(), &self.root, &chat.title, agent.messages()) {
            Ok(id) => {
                if let (false, true, Some(new)) = (cfg!(test), chat.session.is_none(), &id) {
                    crate::parity::session_log(&settings::home(), "open", new, &self.root, &chat.model);
                }
                chat.session = id;
                if let (false, Some(session)) = (cfg!(test), &chat.session) {
                    crate::parity::mark(&settings::home(), session, chat.color);
                }
            }
            Err(e) => chat.stats.log(&format!("the session could not be saved: {e}")),
        }
    }

    /// What is said from here on is saved apart from the conversation resumed.
    /// Records what happens to the session of the tab in front, when it is saved.
    pub fn log_session(&self, what: &str) {
        if let (false, Some(session)) = (cfg!(test), &self.session) {
            crate::parity::session_log(&settings::home(), what, session, &self.root, &self.model);
        }
    }

    pub fn fork_session(&mut self) {
        self.log_session("fork");
        self.session = None;
        self.info("Forked: the original conversation stays as it was.");
    }

    /// Puts a saved conversation in the tab in front.
    pub fn resume(&mut self, session: &str) {
        let Some(store) = &self.sessions else {
            return self.error("Sessions are not available.");
        };
        let mine = store.claim(session);
        match store.load(session) {
            Ok((title, messages)) => {
                let Some(agent) = self.agent.as_mut() else {
                    return self.error("A turn is running: stop it first (Esc).");
                };
                agent.restore(messages);
                let entries = entries_of(agent.messages());
                self.entries = entries;
                self.title = title;
                self.session = mine.then(|| session.to_string());
                if !cfg!(test) {
                    self.color = crate::parity::marked(&settings::home(), session);
                }
                self.log_session("resume");
                self.info(if mine {
                    "Conversation resumed."
                } else {
                    "It is open in another Stabia: this is a copy, saved apart."
                });
            }
            Err(e) => self.error(format!("could not resume: {e}")),
        }
    }

    pub fn message(&mut self, message: Msg) {
        match message {
            Msg::Git(said) => match self.git.as_mut() {
                Some(panel) => panel.report(said),
                // Closed meanwhile: the conversation is told.
                None => match said {
                    Ok(said) => self.info(said),
                    Err(e) => self.error(e),
                },
            },
            Msg::Plugin(chat, said) => self.plugin_said(chat, said),
            Msg::Agent(id, event) => {
                if let Some(at) = self.chats.iter().position(|c| c.id == id) {
                    let ended = matches!(event, AgentEvent::BackgroundDone { .. } | AgentEvent::Message { .. });
                    // The model brought a colleague in: the round is learned from when the job ends.
                    if let AgentEvent::Errand { job, colleague, task } = &event {
                        let (colleague, task) = (colleague.clone(), task.clone());
                        self.errands.push(local::Errand { chat: id, job: *job, colleague, task, talk: false });
                    }
                    let job = match &event {
                        AgentEvent::BackgroundDone { id, .. } => Some(*id),
                        _ => None,
                    };
                    self.chats[at].agent_event(event);
                    if let Some(job) = job {
                        local::job_ended(self, id, job);
                    }
                    if ended {
                        self.run_waiting(at);
                    }
                }
            }
            Msg::Note(id, outcome) => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.id == id) {
                    chat.push(match outcome {
                        Ok(text) => Entry::Info(text),
                        Err(text) => Entry::Error(text),
                    });
                }
            }
            Msg::Remote(text, reply) => {
                let _ = reply.send(self.from_outside(&text));
            }
            Msg::Shell(id, command, status, output) => {
                let Some(at) = self.chats.iter().position(|c| c.id == id) else {
                    return;
                };
                let chat = &mut self.chats[at];
                chat.push(Entry::Info(format!("$ {command} · {status}\n{output}")));
                let note = format!(
                    "I ran this myself in the terminal (no need to answer now):\n$ {command}\n{status}\n{output}"
                );
                match chat.agent.as_mut() {
                    Some(agent) => agent.note(note),
                    None => chat.inbox.lock().unwrap_or_else(|e| e.into_inner()).push(note),
                }
            }
            Msg::Ask(chat, request, offer_trust, reply) => {
                self.end_intro();
                self.asks.push_back(Ask { chat, request, offer_trust, reply, since: Instant::now(), scroll: 0, selected: 0 });
            }
            Msg::Question(chat, text, options, reply) => {
                self.end_intro();
                self.questions.push_back(Question { chat, text, options, selected: 0, reply });
            }
            Msg::Done(id, agent, result) => {
                let Some(at) = self.chats.iter().position(|c| c.id == id) else {
                    return;
                };
                let chat = &mut self.chats[at];
                chat.agent = Some(agent);
                chat.cancel = None;
                // What came too late for the turn is sent after it, or given back.
                let left = std::mem::take(&mut *chat.inbox.lock().unwrap_or_else(|e| e.into_inner()));
                let ok = result.is_ok();
                let mut failed = None;
                match result {
                    Ok(_) => {}
                    Err(ProviderError::Cancelled) => chat.push(Entry::Notice("stopped".into())),
                    Err(e) => {
                        chat.stats.log(&e.to_string());
                        failed = Some(format!("{} {} · {e}", chrono::Local::now().format("%H:%M:%S"), chat.provider_name));
                        chat.push(Entry::Error(e.to_string()));
                    }
                }
                self.model_errors.extend(failed);
                let extra = self.model_errors.len().saturating_sub(20);
                self.model_errors.drain(..extra);
                // What a background agent asks stays; what the ended turn asked has nobody waiting.
                self.asks.retain(|a| a.chat != id || !a.reply.is_closed());
                self.questions.retain(|q| q.chat != id || !q.reply.is_closed());
                self.save(at);
                if !left.is_empty() {
                    let text = left.join("\n\n");
                    if ok {
                        let front = std::mem::replace(&mut self.active, at);
                        self.run_turn(text);
                        self.active = front;
                    } else if self.active == at && self.input.text.is_empty() {
                        self.input.insert(&text);
                    }
                }
            }
            Msg::Info(text) => self.info(text),
            Msg::Error(text) => self.error(text),
            Msg::Finished(mode) => {
                self.working = false;
                self.mode = mode;
                if self.mode == Mode::UseRouter {
                    let now = format!("{} · {}", self.provider_name, self.model);
                    self.info(format!("Answer with Free Router now, instead of {now}? Enter or y: yes · n: no"));
                }
            }
        }
    }

    fn answer(&mut self, choice: PermissionChoice) {
        if let Some(ask) = self.asks.pop_front() {
            let _ = ask.reply.send(choice);
        }
        if let Some(next) = self.asks.front_mut() {
            next.since = Instant::now();
        }
    }

    fn approval_key(&mut self, key: KeyEvent) {
        let Some(ask) = self.asks.front_mut() else {
            return;
        };
        let choices = ask.choices();
        let ready = ask.since.elapsed() >= PROMPT_GUARD;
        let chosen = match key.code {
            KeyCode::PageUp => {
                ask.scroll = ask.scroll.saturating_sub(3);
                None
            }
            KeyCode::PageDown => {
                ask.scroll = ask.scroll.saturating_add(3);
                None
            }
            KeyCode::Up => {
                ask.selected = ask.selected.saturating_sub(1);
                None
            }
            KeyCode::Down => {
                ask.selected = (ask.selected + 1).min(choices.len() - 1);
                None
            }
            KeyCode::Enter => choices.get(ask.selected).map(|c| c.1),
            KeyCode::Char('y' | 's') => Some(PermissionChoice::Once),
            KeyCode::Char('n') | KeyCode::Esc => Some(PermissionChoice::Deny),
            KeyCode::Char(c) => c
                .to_digit(10)
                .and_then(|n| choices.get((n as usize).checked_sub(1)?))
                .map(|c| c.1),
            _ => None,
        };
        if let Some(choice) = chosen.filter(|_| ready) {
            self.answer(choice);
        }
    }

    /// The question of the tab in front, if it has one.
    pub fn question(&self) -> Option<&Question> {
        self.questions.iter().find(|q| q.chat == self.id)
    }

    fn reply(&mut self, answer: Option<String>) {
        let id = self.id;
        let Some(at) = self.questions.iter().position(|q| q.chat == id) else {
            return;
        };
        let question = self.questions.remove(at).expect("just found");
        self.push(Entry::Info(match &answer {
            Some(a) => format!("You answered: {a}"),
            None => "Question dismissed.".into(),
        }));
        let _ = question.reply.send(answer);
    }

    /// Keys of a question; `false` for those that write an answer of one's own.
    fn question_key(&mut self, key: KeyEvent) -> bool {
        let id = self.id;
        let typed = !self.input.text.is_empty();
        let Some(question) = self.questions.iter_mut().find(|q| q.chat == id) else {
            return false;
        };
        let count = question.options.len();
        match key.code {
            KeyCode::Up if !typed && count > 0 => question.selected = question.selected.saturating_sub(1),
            KeyCode::Down if !typed && count > 0 => question.selected = (question.selected + 1).min(count - 1),
            KeyCode::Enter if key.modifiers.is_empty() => {
                let answer = match (typed, question.options.get(question.selected)) {
                    (false, Some(option)) => Some(option.clone()),
                    (false, None) => return true,
                    (true, _) => Some(self.input.take(false)),
                };
                self.reply(answer);
            }
            KeyCode::Char(c @ '1'..='9') if !typed && usize::from(c as u8 - b'1') < count => {
                let answer = question.options[usize::from(c as u8 - b'1')].clone();
                self.reply(Some(answer));
            }
            KeyCode::Esc => self.reply(None),
            KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete | KeyCode::Left | KeyCode::Right => return false,
            _ => return false,
        }
        true
    }

    /// Does what a button or a function key stands for.
    pub fn act(&mut self, action: Action) {
        let kept = |result: Result<(), String>| result.err();
        let problem = match action {
            Action::Dock(tab) => {
                if tab == Tab::Git {
                    self.read_git();
                }
                self.dock_tab = tab;
                self.dock_shown = true;
                self.dock_row = 0;
                None
            }
            Action::Chat(at) => {
                if at < self.chats.len() {
                    self.active = at;
                }
                None
            }
            Action::Key(n) => {
                self.function_key(n);
                None
            }
            Action::Mode(mode) => {
                self.set_mode(mode);
                None
            }
            Action::Trust(yes) => {
                let trust = if yes { TrustState::Trusted } else { TrustState::Untrusted };
                self.policy.rules().set_trust(self.policy.root(), trust).err().map(|e| e.to_string())
            }
            Action::Allow(kind) => {
                let root = self.policy.root().display().to_string();
                self.policy.grant_rule(kind, &root).err()
            }
            Action::Forget(kind, pattern) => {
                self.policy.rules().remove(self.policy.root(), kind, &pattern).err().map(|e| e.to_string())
            }
            Action::Privacy => kept(self.shield.change(|c| c.enabled = !c.enabled)),
            Action::PrivacyRule(name) => kept(self.shield.change(|c| {
                match c.disabled.iter().position(|d| *d == name) {
                    Some(at) => {
                        c.disabled.remove(at);
                    }
                    None => c.disabled.push(name),
                }
            })),
            Action::Compression => kept(self.squeezer.change(|c| c.enabled = !c.enabled)),
            Action::Terse => {
                let result = self.squeezer.change(|c| c.terse = !c.terse);
                self.info("Short answers apply to new conversations (/clear or a new tab).");
                kept(result)
            }
            Action::Code => kept(self.squeezer.change(|c| {
                c.code = match c.code {
                    CodeMode::Off => CodeMode::Comments,
                    CodeMode::Comments => CodeMode::Skeleton,
                    CodeMode::Skeleton => CodeMode::Off,
                }
            })),
            Action::FilesPanel => {
                self.open_files(None);
                None
            }
            Action::OpenFile(file) => {
                self.open_files(Some(&file));
                None
            }
            Action::Folder(folder) => {
                self.files.toggle(&folder);
                None
            }
            Action::GitPanel => {
                self.open_git();
                None
            }
            Action::Compact => {
                self.compact("");
                None
            }
            Action::Output(of) => {
                self.viewer = self.output_of(&of);
                None
            }
            Action::Model(name) => {
                commands::run(self, &format!("/model {name}"));
                None
            }
        };
        if let Some(problem) = problem {
            self.error(problem);
        }
    }

    fn show(&mut self, tab: Tab, focus: bool) {
        self.act(Action::Dock(tab));
        self.dock_focus = focus;
    }

    fn function_key(&mut self, n: u8) {
        match n {
            1 => self.info(commands::HELP),
            2 => self.act(Action::Dock(if self.dock_shown { self.dock_tab.step(1) } else { self.dock_tab })),
            3 => self.show(Tab::Agent, false),
            4 => self.show(Tab::Permissions, true),
            5 => {
                self.dock_shown = !self.dock_shown;
                self.dock_focus &= self.dock_shown;
            }
            6 => self.active = (self.active + 1) % self.chats.len(),
            7 => self.show(Tab::Tasks, false),
            8 => self.show(Tab::Models, true),
            9 => {
                let provider = self.default_provider();
                if let Err(e) = self.new_tab(&provider, None) {
                    self.error(e);
                }
            }
            10 => self.cycle_mode(),
            11 => commands::run(self, "/dock"),
            12 => commands::run(self, "/export"),
            _ => {}
        }
    }

    fn dock_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Up => self.dock_row = self.dock_row.saturating_sub(1),
            KeyCode::Down => self.dock_row = (self.dock_row + 1).min(self.dock_rows.len().saturating_sub(1)),
            KeyCode::Left => self.act(Action::Dock(self.dock_tab.step(-1))),
            KeyCode::Right => self.act(Action::Dock(self.dock_tab.step(1))),
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(action) = self.dock_rows.get(self.dock_row).cloned() {
                    self.act(action);
                }
            }
            KeyCode::Esc => {
                self.dock_focus = false;
                self.dock_shown = false;
            }
            KeyCode::F(_) => return false,
            _ => {
                // Typing goes back to the prompt.
                self.dock_focus = false;
                return false;
            }
        }
        true
    }

    /// The files panel on the folder of the tab in front.
    pub fn open_files(&mut self, file: Option<&std::path::Path>) {
        self.dock_shown = false;
        self.dock_focus = false;
        let root = self.root.clone();
        self.files.show(&root, file);
    }

    fn files_key(&mut self, key: KeyEvent) {
        if let crate::files::Outcome::Mention(mention) = self.files.key(key) {
            self.input.insert(&mention);
        }
        self.show_picture();
    }

    /// A picture chosen in the files panel.
    fn show_picture(&mut self) {
        if let Some(path) = self.files.picture.take() {
            match crate::picture::view(&path) {
                Some(viewer) => self.viewer = Some(viewer),
                None => self.error(format!("cannot show {}", path.display())),
            }
        }
    }

    pub fn read_git(&mut self) {
        self.git_summary = crate::git::repo::status(&self.root).ok();
    }

    /// The git panel over the conversation, read from the folder of the tab in front.
    /// The user chose the Free Router: the tab in front answers with it, and says so.
    pub fn select_router(&mut self) {
        if self.provider_id == "free-router" {
            return;
        }
        let from = format!("{} · {}", self.provider_name, self.model);
        match self.switch_model("free-router", None, None) {
            Ok(()) => self.info(format!("Now answering with Free Router instead of {from}. /model goes back.")),
            Err(e) => self.error(e),
        }
    }

    /// What a background agent did, or a command wrote.
    fn output_of(&self, of: &Out) -> Option<crate::parity::Viewer> {
        use stabia_core::agents::background::JobState;
        let (title, lines) = match of {
            Out::Agent(id) => {
                let job = self.jobs.list().into_iter().find(|j| j.id == *id)?;
                let mut lines: Vec<String> = job.steps.iter().map(|s| format!("  · {s}")).collect();
                lines.push(String::new());
                match &job.state {
                    JobState::Running => lines.push("still working".into()),
                    JobState::Finished(said) | JobState::Failed(said) => lines.extend(said.lines().map(str::to_string)),
                    _ => lines.push("stopped".into()),
                }
                (format!("{} · {}", job.name, job.description), lines)
            }
            Out::Command(id) => {
                let (_, command, ended, mut lines) = self.shells.list().into_iter().find(|c| c.0 == *id)?;
                lines.push(ended.unwrap_or_else(|| "still running".into()));
                (command, lines)
            }
        };
        let scroll = lines.len().saturating_sub(1).min(lines.len().saturating_sub(20));
        Some(crate::parity::Viewer { title, lines, scroll, picture: None })
    }

    pub fn open_export(&mut self) {
        self.open_config();
        if let Some((panel, _)) = self.config_panel.as_mut() {
            panel.export = true;
        }
    }

    pub fn open_config(&mut self) {
        self.dock_shown = false;
        self.dock_focus = false;
        self.config_panel = Some((Default::default(), self.entries.len()));
    }

    /// What the last command of the settings window answered.
    pub fn config_said(&self, since: usize) -> &str {
        match self.entries.get(since..).and_then(<[Entry]>::last) {
            Some(Entry::Info(text) | Entry::Error(text)) => text,
            _ => "",
        }
    }

    fn config_key(&mut self, key: KeyEvent) {
        use crate::config_panel::{rows, Act, Outcome};
        let Some((mut panel, since)) = self.config_panel.take() else { return };
        let export = panel.export;
        let now = {
            self.config_panel = Some((Default::default(), since));
            if let Some((shown, _)) = self.config_panel.as_mut() {
                shown.export = export;
            }
            let now = rows(self, panel.tab);
            self.config_panel = None;
            now
        };
        match panel.key(key, &now) {
            Outcome::Close => {}
            Outcome::Stay => self.config_panel = Some((panel, since)),
            Outcome::Act(Act::Run(command)) => {
                let said = self.entries.len();
                // Commands that open a window of their own take this one's place.
                self.config_panel = Some((panel, said));
                crate::commands::run(self, &command);
                if export || self.router_panel.is_some() || self.git.is_some() {
                    self.config_panel = None;
                }
            }
            Outcome::Act(Act::Type(command)) => {
                self.input.take(false);
                self.input.text = command;
                self.input.cursor = self.input.text.len();
            }
        }
    }

    pub fn open_git(&mut self) {
        self.dock_shown = false;
        self.dock_focus = false;
        self.git = Some(crate::git::Panel::open(&self.root));
    }

    fn git_key(&mut self, key: KeyEvent) {
        use crate::git::Outcome;
        let Some(panel) = self.git.as_mut() else { return };
        match panel.key(key) {
            Outcome::Stay => {}
            Outcome::Close => {
                self.git = None;
                self.read_git();
            }
            Outcome::Network(command) => {
                let (tx, root) = (self.tx.clone(), panel.root.clone());
                std::thread::spawn(move || {
                    let args: Vec<&str> = command.iter().map(String::as_str).collect();
                    let said = crate::git::repo::run(&root, &args).map(|said| {
                        let said = said.trim();
                        if said.is_empty() { format!("git {}: done", args[0]) } else { said.to_string() }
                    });
                    let _ = tx.send(Msg::Git(said));
                });
            }
            Outcome::Agent(request) => {
                self.git = None;
                self.ask_agent(request, "/git message".to_string());
            }
        }
    }

    fn click(&mut self, mouse: MouseEvent) {
        if let (Some(panel), true) = (self.git.as_mut(), self.asks.is_empty() && self.intro.is_none() && self.viewer.is_none()) {
            return panel.mouse(mouse);
        }
        if self.files.shown && self.asks.is_empty() && self.intro.is_none() && self.viewer.is_none() {
            self.files.mouse(mouse);
            return self.show_picture();
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll += 3,
            MouseEventKind::ScrollDown => self.scroll = self.scroll.saturating_sub(3),
            MouseEventKind::Down(MouseButton::Left) => {
                // Nothing behind an approval can be pressed.
                if !self.asks.is_empty() || self.intro.is_some() {
                    return;
                }
                let at = ratatui::layout::Position::new(mouse.column, mouse.row);
                if let Some(action) = self.hits.iter().rev().find(|(r, _)| r.contains(at)).map(|h| h.1.clone()) {
                    // The button of the open panel closes it.
                    if action == Action::Dock(self.dock_tab) && self.dock_shown {
                        self.dock_shown = false;
                        self.dock_focus = false;
                    } else {
                        self.act(action);
                    }
                }
            }
            _ => {}
        }
    }

    /// The commands, or the paths after an `@`, matching what is being typed; empty when there is
    /// no menu.
    pub fn matches(&self) -> Vec<Completion> {
        let typed = self.input.text.as_str();
        if self.mode != Mode::Chat || self.input.recalled() {
            return Vec::new();
        }
        if typed.starts_with('/') && !typed.contains(char::is_whitespace) {
            return commands::MENU
                .iter()
                .filter(|(name, _)| name.starts_with(typed))
                .map(|(name, what)| Completion { from: 0, text: name.to_string(), shown: format!("{name:<14} {what}"), goes_on: false, command: true })
                .collect();
        }
        let Some((from, wanted)) = crate::paths::token(typed, self.input.cursor) else { return Vec::new() };
        if self.no_paths.as_deref() == Some(typed) {
            return Vec::new();
        }
        let mut cache = self.found_paths.borrow_mut();
        if !cache.as_ref().is_some_and(|c| c.0 == self.root && c.1 == wanted) {
            *cache = Some((self.root.clone(), wanted.to_string(), crate::paths::find(&self.root, wanted)));
        }
        let paths = cache.as_ref().map(|c| c.2.as_slice()).unwrap_or_default();
        // Already written whole: Enter sends.
        if paths.iter().any(|p| p == wanted && !p.ends_with('/')) {
            return Vec::new();
        }
        paths
            .iter()
            .map(|path| {
                let text = if path.contains(' ') { format!("@\"{path}\"") } else { format!("@{path}") };
                // A folder stays open, to choose inside it.
                let goes_on = path.ends_with('/');
                let text = if goes_on { text.trim_end_matches('"').to_string() } else { text };
                Completion { from, text, shown: path.clone(), goes_on, command: false }
            })
            .collect()
    }

    /// Stops the turn of the tab in front.
    fn stop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        let id = self.id;
        let (mine, others): (VecDeque<Ask>, VecDeque<Ask>) = std::mem::take(&mut self.asks).into_iter().partition(|a| a.chat == id);
        self.asks = others;
        self.questions.retain(|q| q.chat != id);
        for ask in mine {
            let _ = ask.reply.send(PermissionChoice::Deny);
        }
    }

    pub fn cycle_mode(&mut self) {
        let next = match self.policy.edits() {
            EditMode::AlwaysAsk => EditMode::AcceptEdits,
            EditMode::AcceptEdits => EditMode::Plan,
            EditMode::Plan => EditMode::Auto,
            EditMode::Auto => EditMode::AlwaysAsk,
        };
        self.set_mode(next);
    }

    pub fn set_mode(&mut self, mode: EditMode) {
        self.policy.set_edits(mode);
        if let Err(e) = self.policy.rules().set_edit_mode(self.policy.root(), mode) {
            self.error(format!("the mode could not be saved: {e}"));
        }
    }

    fn plugin_said(&mut self, chat: u64, said: stabia_core::plugins::Said) {
        use stabia_core::plugins::Said;
        match said {
            Said::Line { plugin, text } => self.info(format!("{plugin}: {text}")),
            // Its work starts when its tab is in front and idle.
            Said::Submit { plugin, goal } => {
                if chat == self.id && !self.working && self.mode == Mode::Chat {
                    self.info(format!("The plugin '{plugin}' asks for work."));
                    self.send(goal);
                } else if chat == self.id || self.chats.iter().any(|c| c.id == chat) {
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        let _ = tx.send(Msg::Plugin(chat, Said::Submit { plugin, goal }));
                    });
                }
            }
        }
    }

    fn submit(&mut self) {
        let secret = self.mode.is_secret();
        if self.mode != Mode::Chat {
            if !self.working {
                let text = self.input.take(false);
                commands::wizard_answer(self, text.trim().to_string());
            }
            return;
        }
        let text = self.input.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.dock_shown = false;
        self.dock_focus = false;
        if text.starts_with('/') {
            self.input.take(!secret);
            commands::run(self, &text);
        } else if !self.working {
            self.input.take(true);
            self.send(text);
        }
    }

    /// What arrived at once. A Windows console sends a paste as keys, and its newlines would
    /// each send a line: keys that come together with an Enter among them are a paste.
    pub fn burst(&mut self, events: Vec<Event>) {
        match pasted(&events) {
            Some(text) => self.event(Event::Paste(text)),
            None => events.into_iter().for_each(|e| self.event(e)),
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if let Some(since) = self.intro {
            let quits = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
            if !quits {
                if key.kind == KeyEventKind::Press && since.elapsed() >= INTRO_GRACE {
                    self.end_intro();
                }
                return;
            }
            self.end_intro();
        }
        // AltGr arrives as Ctrl+Alt: it types characters and is no shortcut.
        let control = key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT);
        let alt = key.modifiers.contains(KeyModifiers::ALT) && !key.modifiers.contains(KeyModifiers::CONTROL);
        if control && key.code == KeyCode::Char('c') {
            if self.cancel.is_some() {
                self.stop();
            } else if self.quit_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                self.log_session("close");
                self.quit = true;
            } else {
                self.quit_armed = Some(Instant::now());
                let lost = self.still_running();
                self.info(format!("{lost}Press Ctrl+C again to quit."));
            }
            return;
        }
        if !self.asks.is_empty() {
            self.approval_key(key);
            return;
        }
        match key.code {
            KeyCode::Char('t') if control => {
                let provider = self.default_provider();
                if let Err(e) = self.new_tab(&provider, None) {
                    self.error(e);
                }
                return;
            }
            KeyCode::Char(c @ '1'..='9') if alt => {
                let at = usize::from(c as u8 - b'1');
                if at < self.chats.len() {
                    self.active = at;
                }
                return;
            }
            _ => {}
        }
        if let KeyCode::F(n) = key.code {
            // Shift+F8 and Shift+F9 arrive as such, or as F20 and F21 from older terminals.
            let shift = key.modifiers.contains(KeyModifiers::SHIFT);
            match (n, shift) {
                (8, true) | (20, _) => self.act(Action::Privacy),
                (9, true) | (21, _) => self.act(Action::Compression),
                (2, true) => self.act(Action::Dock(self.dock_tab.step(-1))),
                _ => self.function_key(n),
            }
            return;
        }
        if self.dock_focus && self.dock_shown && self.dock_key(key) {
            return;
        }
        if self.question().is_some() && self.question_key(key) {
            return;
        }
        let menu = self.matches();
        if !menu.is_empty() {
            let at = self.menu.min(menu.len() - 1);
            let chosen = menu[at].clone();
            let complete = |input: &mut Input| {
                let end = if chosen.command { input.text.len() } else { input.cursor };
                input.text.replace_range(chosen.from..end, "");
                input.cursor = chosen.from;
                input.insert(&chosen.text);
                if !chosen.command && !chosen.goes_on {
                    input.insert(" ");
                }
            };
            match key.code {
                KeyCode::Up => {
                    self.menu = at.checked_sub(1).unwrap_or(menu.len() - 1);
                    return;
                }
                KeyCode::Down => {
                    self.menu = (at + 1) % menu.len();
                    return;
                }
                KeyCode::Tab => {
                    complete(&mut self.input);
                    if chosen.command {
                        self.input.insert(" ");
                    }
                    self.menu = 0;
                    return;
                }
                // A command is run at once; a path is only written.
                KeyCode::Enter if chosen.command => complete(&mut self.input),
                KeyCode::Enter if !key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => {
                    complete(&mut self.input);
                    self.menu = 0;
                    return;
                }
                KeyCode::Esc if !chosen.command => {
                    self.no_paths = Some(self.input.text.clone());
                    return;
                }
                _ => {}
            }
        }
        if let Some(viewer) = self.viewer.as_mut() {
            let last = viewer.lines.len().saturating_sub(1);
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => self.viewer = None,
                KeyCode::Up => viewer.scroll = viewer.scroll.saturating_sub(1),
                KeyCode::Down => viewer.scroll = (viewer.scroll + 1).min(last),
                KeyCode::PageUp => viewer.scroll = viewer.scroll.saturating_sub(20),
                KeyCode::PageDown => viewer.scroll = (viewer.scroll + 20).min(last),
                KeyCode::Home => viewer.scroll = 0,
                KeyCode::End => viewer.scroll = last,
                _ => {}
            }
            return;
        }
        if self.config_panel.is_some() {
            return self.config_key(key);
        }
        if let Some(panel) = self.router_panel.as_mut() {
            use crate::router_panel::Outcome;
            let was_on = self.router.enabled();
            match panel.key(key.code, &self.router) {
                // Turned on from the panel: that is choosing it.
                Outcome::Stay => {
                    if !was_on && self.router.enabled() {
                        self.select_router();
                    }
                }
                Outcome::Close => self.router_panel = None,
                Outcome::Run(command) => {
                    self.router_panel = None;
                    crate::commands::run(self, command);
                }
                Outcome::Failed(why) => self.error(why),
            }
            return;
        }
        if self.git.is_some() {
            return self.git_key(key);
        }
        if self.files.shown {
            return self.files_key(key);
        }
        let before = self.input.text.clone();
        // Esc still stops a running turn.
        if self.mode == Mode::Chat && !(key.code == KeyCode::Esc && self.working) {
            self.vim.on = self.settings.vim == Some(true);
            let input = &mut self.input;
            if self.vim.key(key, &mut input.text, &mut input.cursor) {
                return;
            }
        }
        match key.code {
            KeyCode::Char('?') if self.input.text.is_empty() && self.mode == Mode::Chat => self.info(commands::HELP),
            KeyCode::Esc if self.mode != Mode::Chat && !self.working => {
                self.mode = Mode::Chat;
                self.input.take(false);
                self.info("Setup left.");
            }
            KeyCode::Esc if self.dock_shown && !self.working => self.dock_shown = false,
            // Twice on an empty prompt: the last turn's file changes are taken back.
            KeyCode::Esc if !self.working && self.mode == Mode::Chat && self.input.text.is_empty() => {
                if self.rewind_armed.take().is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                    commands::run(self, "/rewind");
                } else {
                    self.rewind_armed = Some(Instant::now());
                    self.info("Press Esc again to take back the last turn's file changes.");
                }
            }
            KeyCode::Esc => self.stop(),
            KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::CONTROL) && self.working => {
                self.release.notify_waiters();
                self.info("Sent to the background: the agent goes on without waiting.");
            }
            KeyCode::BackTab => self.cycle_mode(),
            KeyCode::Char('v') if key.modifiers.contains(KeyModifiers::ALT) && !cfg!(test) => {
                match crate::clipboard::save_image(&settings::home().join("pasted")) {
                    Ok(file) => {
                        let name = format!("@\"{}\" ", file.display());
                        self.input.insert(&name);
                    }
                    Err(e) => self.error(e),
                }
            }
            KeyCode::Enter if key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => self.input.insert("\n"),
            KeyCode::Enter => self.submit(),
            KeyCode::PageUp => self.scroll += 8,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(8),
            _ => self.input.key(key),
        }
        if self.input.text != before {
            self.menu = 0;
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Key(key) => self.key(key),
            Event::Mouse(mouse) => self.click(mouse),
            Event::Paste(text) if self.asks.is_empty() && self.intro.is_none() && self.files.shown => self.files.paste(&text),
            Event::Paste(text) if self.asks.is_empty() && self.intro.is_none() => {
                self.input.paste(&text);
            }
            _ => {}
        }
    }

    /// Opens the first tab for the current folder.
    pub fn new(options: &Options) -> anyhow::Result<(Self, mpsc::UnboundedReceiver<Msg>)> {
        let root = std::env::current_dir()?;
        let home = settings::home();
        let saved = Settings::load(&home).map_err(anyhow::Error::msg)?;
        let chosen = options.provider.clone().or_else(|| saved.default_provider.clone());
        let chosen = chosen.unwrap_or_else(|| "free-router".into());
        let router = Arc::new(FreeRouter::open_or_recover(&home.join("freerouter")).map_err(anyhow::Error::msg)?);
        let provider = provider_for(&chosen, options.model.as_deref(), options.base_url.as_deref(), &router, &saved)
            .map_err(anyhow::Error::msg)?;
        let (tx, rx) = mpsc::unbounded_channel();
        // Tests must not read or write the user's settings.
        let shield = if cfg!(test) { Shield::new(Default::default()) } else { Shield::open(&home) };
        let shield = Arc::new(shield.map_err(anyhow::Error::msg)?);
        let masking = Arc::clone(&shield);
        stabia_core::a365::telemetry::mask_with(Arc::new(move |text| masking.mask(text)));
        let squeezer = if cfg!(test) { Ok(Squeezer::default()) } else { Squeezer::open(&home) };
        let squeezer = Arc::new(squeezer.map_err(anyhow::Error::msg)?);
        // Tests must not write among the user's conversations.
        let store = if cfg!(test) { None } else { sessions::Store::open(&home).ok() };
        let mut app = Self {
            chats: Vec::new(),
            active: 0,
            next_id: 0,
            bots_minute: 0,
            vim: Default::default(),
            router,
            rules: Arc::new(PermissionRulesStore::open(home.join("permissions.json"))),
            root,
            settings: saved,
            sessions: store,
            tx,
            input: Input::default(),
            mode: Mode::Chat,
            asks: VecDeque::new(),
            questions: VecDeque::new(),
            shield,
            squeezer,
            hits: Vec::new(),
            dock_focus: false,
            dock_row: 0,
            dock_rows: Vec::new(),
            mouse: true,
            guard: Arc::new(Guard {
                tpm: if cfg!(test) { Tpm::default() } else { Tpm::load(settings::home().join("tpm.json")) },
                ..Default::default()
            }),
            decisions: Arc::new(Decisions::open(&if cfg!(test) { std::env::temp_dir().join("stabia-no-decisions") } else { settings::home() })),
            peers: None,
            errands: Vec::new(),
            peers_heard: Instant::now(),
            remote: None,
            shell_requested: false,
            viewer: None,
            git: None,
            git_summary: None,
            files: Default::default(),
            router_panel: None,
            config_panel: None,
            status_command: Default::default(),
            working: false,
            started: Instant::now(),
            intro: None,
            band: 0,
            quit: false,
            dock_tab: Tab::Agent,
            dock_shown: false,
            menu: 0,
            found_paths: Default::default(),
            no_paths: None,
            quit_armed: None,
            rewind_armed: None,
        };
        let first = app.chat(&chosen, provider);
        app.chats.push(first);
        app.apply_roles();
        if let (false, Some(days), Some(store)) = (cfg!(test), app.settings.cleanup_period_days, &app.sessions) {
            store.forget_older(days);
        }
        if !cfg!(test) && options.resume.is_none() && !options.resume_last {
            let here = app.sessions.as_ref().and_then(|s| s.list(&app.root).ok()).map_or(0, |found| found.len());
            if here > 0 {
                app.info(format!("{here} earlier conversation(s) in this folder: /sessions shows them, stabia -c takes up the last."));
            }
        }
        if let Some(id) = &options.resume {
            app.resume(id);
            if options.fork {
                app.fork_session();
            }
        } else if options.resume_last {
            let last = app.sessions.as_ref().and_then(|s| s.list(&app.root).ok()?.into_iter().next());
            match last {
                Some(found) => app.resume(&found.id),
                None => app.info("No earlier conversation in this folder."),
            }
        }
        if app.policy.trust() == TrustState::Unknown {
            app.info("This folder is not trusted yet: /trust yes to trust it.");
        }
        if chosen == "free-router" && !app.router.has_keys() {
            app.info("No free provider connected yet: type /freerouter to add one.");
        }
        Ok((app, rx))
    }
}

/// Gives the terminal to a shell until it exits.
fn open_shell(app: &mut App) -> ratatui::DefaultTerminal {
    let _ = crossterm::execute!(std::io::stdout(), DisableBracketedPaste, DisableMouseCapture);
    ratatui::restore();
    let program = if cfg!(windows) {
        let (program, _, posix) = shell_program();
        if posix { program } else { "powershell.exe".into() }
    } else {
        std::env::var_os("SHELL").map_or_else(|| "/bin/sh".into(), PathBuf::from)
    };
    println!("A shell in {}: type exit to come back to Stabia.", app.root.display());
    let status = std::process::Command::new(program).current_dir(&app.root).status();
    let terminal = ratatui::init();
    let _ = crossterm::execute!(std::io::stdout(), EnableBracketedPaste);
    if app.mouse {
        let _ = crossterm::execute!(std::io::stdout(), EnableMouseCapture);
    }
    match status {
        Ok(_) => app.info("Back from the shell."),
        Err(e) => app.error(format!("could not open a shell: {e}")),
    }
    terminal
}

/// The text of a burst of keys that can only be a paste: several of them, with a newline before
/// the end.
fn pasted(events: &[Event]) -> Option<String> {
    let mut text = String::new();
    for event in events {
        let Event::Key(key) = event else { return None };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let held = key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char(c) if !held => text.push(c),
            KeyCode::Enter => text.push('\n'),
            KeyCode::Tab => text.push_str("    "),
            _ => return None,
        }
    }
    let inside = text.trim_end_matches('\n').contains('\n');
    (text.chars().count() >= 3 && inside || text.chars().count() >= PASTE_CHARS).then_some(text)
}

pub async fn run(options: Options) -> anyhow::Result<()> {
    let (mut app, mut rx) = App::new(&options)?;
    let updates = app.router.start_auto_update();
    if app.settings.auto_update() {
        update::in_background(app.tx.clone());
    }
    app.join_peers();
    let mut terminal = ratatui::init();
    let _ = crossterm::execute!(std::io::stdout(), EnableBracketedPaste, EnableMouseCapture);
    // What was typed to start the program is not for the program.
    while crossterm::event::poll(Duration::ZERO).unwrap_or(false) {
        let _ = crossterm::event::read();
    }
    if options.intro {
        app.replay_intro();
    }
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let result = loop {
        if app.intro.is_some_and(|t| t.elapsed() >= view::INTRO) {
            app.intro = None;
        }
        crate::dock::refresh(&mut app);
        app.hear_peers();
        app.run_due();
        if let Some(command) = app.settings.status_line.as_deref().and_then(|s| s.strip_prefix('!')).map(str::to_string) {
            let (folder, model) = (app.root.clone(), app.model.clone());
            app.status_command.refresh(&command, &folder, &model);
        }
        if let Err(e) = terminal.draw(|frame| view::draw(frame, &mut app)) {
            break Err(e.into());
        }
        tokio::select! {
            event = events.next() => match event {
                Some(Ok(event)) => {
                    let mut together = vec![event];
                    // What is already on its way, as the rest of a paste is.
                    while together.len() < 200_000 {
                        let wait = Duration::from_millis(if together.len() > 2 { 30 } else { 4 });
                        match tokio::time::timeout(wait, events.next()).await {
                            Ok(Some(Ok(next))) => together.push(next),
                            _ => break,
                        }
                    }
                    app.burst(together);
                }
                Some(Err(e)) => break Err(e.into()),
                None => break Ok(()),
            },
            Some(message) = rx.recv() => {
                app.message(message);
                // Take what else is waiting before drawing again.
                while let Ok(more) = rx.try_recv() {
                    app.message(more);
                }
            }
            _ = tick.tick() => {}
        }
        if app.quit {
            break Ok(());
        }
        if std::mem::take(&mut app.shell_requested) {
            // The reader must be gone, or it takes what is typed in the other terminal.
            drop(events);
            terminal = open_shell(&mut app);
            events = EventStream::new();
        }
    };
    app.remote = None;
    app.peers = None;
    for chat in &app.chats {
        if let Some(agent) = &chat.agent {
            // A hook that hangs does not keep the window from closing for long.
            let _ = tokio::time::timeout(Duration::from_secs(5), agent.end_session("prompt_input_exit")).await;
        }
        chat.browser.close().await;
    }
    for chat in &app.chats {
        if let Some(cancel) = &chat.cancel {
            cancel.cancel();
        }
    }
    updates.abort();
    let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture, DisableBracketedPaste);
    ratatui::restore();
    // What to type to take the conversations up again, left in the terminal.
    for (at, chat) in app.chats.iter().enumerate() {
        if let Some(session) = &chat.session {
            if at == 0 {
                println!("\nTo take up where you left off, from {}:", app.root.display());
            }
            let title = if chat.title.is_empty() { String::new() } else { format!("  # {}", chat.title) };
            println!("  stabia --resume {session}{title}");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn app() -> (App, mpsc::UnboundedReceiver<Msg>) {
        let options = Options { provider: Some("free-router".into()), ..Default::default() };
        App::new(&options).unwrap()
    }

    #[tokio::test]
    async fn choosing_the_free_router_changes_the_name_on_screen() {
        let (mut app, _rx) = app();
        app.provider_id = "ollama".into();
        app.provider_name = "Somewhere Cloud".into();
        app.model = "big-model".into();
        assert!(screen(&mut app, 120, 30).contains("Somewhere Cloud"));
        commands::run(&mut app, "/model free-router");
        assert_eq!(app.provider_id, "free-router");
        app.entries.clear();
        let shown = screen(&mut app, 120, 30);
        assert!(shown.contains("Free Router") && !shown.contains("Somewhere Cloud"), "{shown}");
    }

    #[tokio::test]
    async fn after_setting_up_the_free_router_the_user_is_asked() {
        for (answer, expected) in [("", "free-router"), ("s", "free-router"), ("n", "ollama")] {
            let (mut app, _rx) = app();
            app.provider_id = "ollama".into();
            app.message(Msg::Finished(Mode::UseRouter));
            // Nothing changes before the answer.
            assert_eq!((app.provider_id.as_str(), &app.mode), ("ollama", &Mode::UseRouter));
            commands::wizard_answer(&mut app, answer.into());
            assert_eq!(app.provider_id, expected, "answer {answer:?}");
            assert_eq!(app.mode, Mode::Chat);
        }
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| view::draw(f, app)).unwrap();
        terminal.backend().buffer().content.iter().map(|c| c.symbol()).collect()
    }

    /// The pictures of the README: `STABIA_SNAPSHOT=file.json cargo test -p stabia-ui snapshot -- --ignored`,
    /// then `python docs/render.py file.json docs/images`.
    #[tokio::test]
    #[ignore = "writes pictures of the screen"]
    async fn snapshot() {
        let (mut app, _rx) = app();
        // A made-up project: nothing of this machine ends up in the pictures.
        let rules = Arc::clone(&app.rules);
        app.policy = Arc::new(PermissionPolicy::new("C:/projects/demo", rules, EditMode::AlwaysAsk));
        app.root = "C:/projects/demo".into();
        app.entries.clear();
        app.provider_name = "Free Router".into();
        app.model = "auto".into();
        // Switched on for the picture (in a test nothing is written).
        app.shield.change(|c| c.enabled = true).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(112, 32)).unwrap();
        let mut frames: Vec<serde_json::Value> = Vec::new();
        let start = Instant::now();
        let mut shoot = |app: &mut App, name: &str, hold: u64, frames: &mut Vec<serde_json::Value>| {
            // What moves does so with the time the program has run.
            app.started = start - Duration::from_millis(frames.len() as u64 * 90);
            terminal.draw(|f| view::draw(f, app)).unwrap();
            let color = |c: ratatui::style::Color| match c {
                ratatui::style::Color::Rgb(r, g, b) => Some([r, g, b]),
                ratatui::style::Color::White => Some([255, 255, 255]),
                ratatui::style::Color::Black => Some([0, 0, 0]),
                _ => None,
            };
            let cells: Vec<_> = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| serde_json::json!([c.symbol(), color(c.fg), color(c.bg)]))
                .collect();
            frames.push(serde_json::json!({"name": name, "ms": hold, "cells": cells}));
        };

        for ms in (0..view::INTRO.as_millis() as u64).step_by(80) {
            app.intro = Some(Instant::now() - Duration::from_millis(ms));
            shoot(&mut app, "", 80, &mut frames);
        }
        app.intro = None;
        shoot(&mut app, "welcome", 1600, &mut frames);
        let asked = "fix the failing test in add";
        for n in (3..=asked.len()).step_by(3) {
            app.input.text = asked[..n].into();
            app.input.cursor = n;
            shoot(&mut app, "", 90, &mut frames);
        }
        app.input.take(false);
        app.entries.push(Entry::User(asked.into()));
        let tool = |title: &str, output: &str, diff: &[&str]| Entry::Tool {
            id: title.into(),
            name: "tool".into(),
            title: title.into(),
            ok: Some(true),
            output: output.into(),
            diff: diff.iter().map(|d| d.to_string()).collect(),
        };
        app.entries.push(tool("Read(src/math.py)", "12 lines", &[]));
        shoot(&mut app, "", 700, &mut frames);
        app.entries.push(tool("Edit(src/math.py)", "", &["-    return a - b", "+    return a + b"]));
        shoot(&mut app, "", 900, &mut frames);
        app.entries.push(tool("Shell(pytest -q)", "4 passed in 0.21s", &[]));
        app.entries.push(Entry::Assistant(
            "`add` was subtracting. I changed it to `a + b`; the **4 tests pass**.".into(),
        ));
        app.tokens = (6120, 184);
        shoot(&mut app, "conversation", 2600, &mut frames);
        for (tab, name) in [(Tab::Permissions, "permissions"), (Tab::Privacy, "privacy"), (Tab::Tokens, "")] {
            app.dock_tab = tab;
            app.dock_shown = true;
            shoot(&mut app, name, 1600, &mut frames);
        }
        app.dock_shown = false;
        for (mode, name) in [(EditMode::AcceptEdits, ""), (EditMode::Plan, "plan"), (EditMode::Auto, "")] {
            app.policy.set_edits(mode);
            shoot(&mut app, name, 900, &mut frames);
        }
        let file = std::env::var("STABIA_SNAPSHOT").expect("set STABIA_SNAPSHOT");
        std::fs::write(file, serde_json::json!({"width": 112, "frames": frames}).to_string()).unwrap();
    }

    fn press(app: &mut App, code: KeyCode) {
        app.key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[tokio::test]
    async fn the_entrance_fills_the_screen_then_leaves_the_emblem_top_left() {
        let (mut app, _rx) = app();
        for (w, h) in [(20, 6), (60, 18), (120, 40)] {
            for ms in [0, 1200, 2500, 2900] {
                app.intro = Some(Instant::now() - Duration::from_millis(ms));
                screen(&mut app, w, h);
            }
        }
        app.intro = Some(Instant::now() - Duration::from_millis(2800));
        let shown = screen(&mut app, 120, 40);
        assert!(shown.contains("your coding agent, on your terms") && !shown.contains("S T A B"), "no header yet");
        app.intro = Some(Instant::now());
        press(&mut app, KeyCode::Enter);
        assert!(app.intro.is_some(), "the key that launched the program does not skip");
        app.intro = Some(Instant::now() - INTRO_GRACE);
        press(&mut app, KeyCode::Char('x'));
        assert!(app.intro.is_none() && app.input.text.is_empty(), "the key only skips");

        // Empty: the header is there and the emblem is large in the middle, not yet in the corner.
        app.entries.clear();
        let shown = screen(&mut app, 120, 32);
        assert!(shown.contains("S T A B I A") && shown.contains("your coding agent"), "{shown}");
        // The notices of the start do not take the emblem away.
        app.info("This folder is not trusted yet: /trust yes to trust it.");
        app.info("No free provider connected yet: type /freerouter to add one.");
        let shown = screen(&mut app, 120, 32);
        assert!(shown.contains("/freerouter") && shown.contains("your coding agent"), "{shown}");
        app.entries.push(Entry::User("hello".into()));
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        terminal.draw(|f| view::draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        let painted = |x: u16, y: u16| buffer[(x, y)].symbol() != " ";
        assert!((1..14).any(|x| painted(x, 2)), "the emblem is on the left");
        assert!(screen(&mut app, 120, 40).contains("S T A B I A"));
    }

    #[tokio::test]
    async fn an_approval_waits_for_a_deliberate_key() {
        let (mut app, _rx) = app();
        let (reply, mut answer) = oneshot::channel();
        let request = PermissionRequest::new(stabia_core::permissions::PermissionKind::Shell, "rm -rf build\u{1b}[2J", None);
        app.message(Msg::Ask(app.id, request, false, reply));
        let shown = screen(&mut app, 100, 30);
        assert!(shown.contains("rm -rf build") && !shown.contains('\u{1b}'));
        press(&mut app, KeyCode::Char('1'));
        assert!(answer.try_recv().is_err(), "typed too soon");
        app.asks[0].since = Instant::now() - PROMPT_GUARD;
        press(&mut app, KeyCode::Char('3'));
        assert!(answer.try_recv().is_err(), "there are only two answers");
        press(&mut app, KeyCode::Char('1'));
        assert_eq!(answer.try_recv().unwrap(), PermissionChoice::Once);
    }

    #[tokio::test]
    async fn a_large_paste_is_one_message_named_in_the_line() {
        let big: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        let keys: Vec<Event> = big
            .chars()
            .map(|c| Event::Key(KeyEvent::from(if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) })))
            .collect();
        let (mut app, _rx) = app();
        app.intro = None;
        app.burst(keys);
        assert_eq!(app.input.text, "[Pasted text #1 +40 lines]");
        assert_eq!(app.input.take(false), big);
        app.input.paste("short\r\ntext");
        assert_eq!(app.input.text, "short\ntext");
    }

    #[tokio::test]
    async fn the_wizard_goes_from_the_list_to_a_hidden_key() {
        let (mut app, _rx) = app();
        app.input.insert("/freerouter");
        press(&mut app, KeyCode::Enter);
        assert!(matches!(&app.mode, Mode::Pick(ids) if !ids.is_empty()));
        app.input.insert("groq");
        press(&mut app, KeyCode::Enter);
        assert!(app.mode.is_secret(), "{:?}", app.mode);
        app.input.insert("very-secret");
        assert!(!screen(&mut app, 100, 30).contains("very-secret"));
        press(&mut app, KeyCode::Esc);
        assert!(app.mode == Mode::Chat && app.input.text.is_empty());
        press(&mut app, KeyCode::Up);
        assert_eq!(app.input.text, "/freerouter", "secrets stay out of the history");
    }

    #[tokio::test]
    async fn the_menu_completes_commands_and_the_docks_switch() {
        let (mut app, _rx) = app();
        app.input.insert("/mo");
        assert_eq!(app.matches().len(), 3);
        assert!(screen(&mut app, 130, 40).contains("/model"));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text, "/mode ");

        for tab in Tab::ALL {
            app.dock_tab = tab;
            app.dock_shown = true;
            crate::dock::refresh(&mut app);
            assert!(screen(&mut app, 140, 40).contains(tab.name()), "{tab:?}");
        }
        press(&mut app, KeyCode::F(5));
        assert!(!screen(&mut app, 140, 40).contains("Esc closes"));
    }

    #[tokio::test]
    async fn permissions_are_changed_from_their_dock() {
        let (mut app, _rx) = app();
        press(&mut app, KeyCode::F(4));
        assert!(screen(&mut app, 140, 44).contains("Granted rules"));
        press(&mut app, KeyCode::Down);
        screen(&mut app, 140, 44);
        assert_eq!(app.dock_rows[app.dock_row], Action::Mode(EditMode::AcceptEdits));
        // A click on a button of the strip.
        let (rect, _) = app.hits.iter().find(|h| h.1 == Action::Dock(Tab::Tokens)).cloned().unwrap();
        app.click(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.dock_tab, Tab::Tokens);
    }

    #[tokio::test]
    async fn a_question_is_answered_by_number_or_in_ones_own_words() {
        let (mut app, _rx) = app();
        for (keys, expected) in [("2", "blue"), ("teal", "teal")] {
            let (reply, mut answer) = oneshot::channel();
            app.message(Msg::Question(app.id, "Which colour?".into(), vec!["red".into(), "blue".into()], reply));
            assert!(screen(&mut app, 100, 30).contains("Which colour?"));
            for c in keys.chars() {
                press(&mut app, KeyCode::Char(c));
            }
            if keys.len() > 1 {
                press(&mut app, KeyCode::Enter);
            }
            assert_eq!(answer.try_recv().unwrap().unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn tabs_keep_their_own_conversation() {
        let (mut app, _rx) = app();
        app.message(Msg::Agent(app.id, AgentEvent::Text("in the first".into())));
        let first = app.id;
        app.new_tab("free-router", None).unwrap();
        assert!(app.entries.iter().all(|e| !matches!(e, Entry::Assistant(_))));
        // What the first agent says while the second is in front goes to the first.
        app.message(Msg::Agent(first, AgentEvent::Text(", still".into())));
        app.key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT));
        assert!(screen(&mut app, 120, 40).contains("in the first, still"));
        app.active = 1;
        app.close_tab();
        assert_eq!(app.chats.len(), 1);
    }

    #[tokio::test]
    async fn edits_show_what_changes() {
        let (mut app, _rx) = app();
        let arguments = serde_json::json!({"file": "a.rs", "replacements": [{"find": "old line", "replacement": "new line"}]});
        app.message(Msg::Agent(app.id, AgentEvent::ToolStarted { id: "1".into(), name: "file_replace".into(), arguments, diff: Vec::new() }));
        app.message(Msg::Agent(app.id, AgentEvent::Text("# Title\n- **bold** and `code`".into())));
        let shown = screen(&mut app, 100, 30);
        for expected in ["Update(a.rs)", "- old line", "+ new line", "Title", "• bold and code"] {
            assert!(shown.contains(expected), "{expected}");
        }
    }

    #[tokio::test]
    async fn editing_handles_characters_wider_than_a_byte() {
        let mut input = Input::default();
        input.insert("città");
        for code in [KeyCode::Backspace, KeyCode::Left, KeyCode::Delete, KeyCode::Char('è')] {
            input.key(KeyEvent::new(code, KeyModifiers::NONE));
        }
        assert_eq!(input.text, "citè");
    }

    #[tokio::test]
    async fn a_message_typed_during_a_turn_waits_in_the_inbox() {
        let (mut app, _rx) = app();
        app.intro = None;
        app.cancel = Some(CancellationToken::new());
        app.input.insert("also check the tests");
        press(&mut app, KeyCode::Enter);
        assert!(app.input.text.is_empty());
        assert_eq!(app.inbox.lock().unwrap().as_slice(), ["also check the tests"]);
        commands::run(&mut app, "/recap");
        assert!(app.inbox.lock().unwrap()[1].starts_with("Recap this conversation"));
        assert!(matches!(app.entries.last(), Some(Entry::User(shown)) if shown == "/recap"));
    }

    #[tokio::test]
    async fn the_looking_commands_answer() {
        let (mut app, _rx) = app();
        for command in ["/context", "/status", "/permissions", "/files", "/memory", "/commands", "/version", "/rename"] {
            let before = app.entries.len();
            commands::run(&mut app, command);
            assert!(matches!(app.entries[before..], [Entry::Info(_)]), "{command}");
        }
    }

    #[tokio::test]
    async fn think_stats_tasks_and_agents_answer() {
        let (mut app, _rx) = app();
        for command in ["/think", "/fast", "/stats clear", "/tasks", "/agents", "/agents explore", "/agents edit"] {
            let before = app.entries.len();
            commands::run(&mut app, command);
            assert!(matches!(app.entries[before..], [Entry::Info(_)]), "{command}: {}", app.entries.len() - before);
        }
    }

    #[tokio::test]
    async fn the_housekeeping_commands_answer_without_touching_anything() {
        let (mut app, _rx) = app();
        for command in [
            "/tpm", "/watchdog", "/bots templates", "/swarm", "/mode agent single", "/keybindings", "/release-notes",
            "/env PATH", "/browser", "/remote", "/decision", "/localmodels", "/cognition", "/colleagues", "/peers", "/magicdocs", "/skills", "/mcp edit", "/hooks edit", "/autocompact 60", "/next", "/rewind", "/tag", "/color blue", "/terminal-setup",
        ] {
            let before = app.entries.len();
            commands::run(&mut app, command);
            let said = &app.entries[before..];
            assert!(matches!(said, [Entry::Info(_)]), "{command}: {} entries", said.len());
        }
        assert_eq!(app.color, Some(1));
        commands::run(&mut app, "/color none");
        assert!(matches!(app.entries.last(), Some(Entry::Error(_))));
        // Every command of the menu is known.
        for (command, _) in commands::MENU {
            assert!(command.starts_with('/'));
        }
    }
}
