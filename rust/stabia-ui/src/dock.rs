//! The panels: a menu of buttons under the header, and the open one over the conversation, with boxes,
//! gauges and bars. Its rows can be acted on with the keyboard or the mouse.

use stabia_core::agents::background::JobState;
use stabia_core::agents::bots::{Bots, TEMPLATES};
use stabia_core::agents::team::Status;
use crate::orchestra::monitor_line;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Sparkline};
use ratatui::Frame;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use stabia_core::compressor::squeeze::CodeMode;
use stabia_core::llm::Pace;
use stabia_core::permissions::{EditMode, PermissionKind, TrustState};

use crate::app::{Action, App, Out};
use crate::commands::mode_name;
use crate::view::{clean, style, CHIP, LINE, GREEN, MUTED, RED, SOFT, ACCENT};

const KEPT: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Agent,
    Permissions,
    Tasks,
    Swarm,
    Bots,
    Tpm,
    Watchdog,
    Tokens,
    Changes,
    Git,
    Files,
    Sessions,
    Shell,
    Privacy,
    Compress,
    Models,
    Router,
    System,
    Log,
}

impl Tab {
    pub const ALL: [Tab; 19] = [
        Tab::Agent,
        Tab::Permissions,
        Tab::Tasks,
        Tab::Swarm,
        Tab::Bots,
        Tab::Tpm,
        Tab::Watchdog,
        Tab::Tokens,
        Tab::Changes,
        Tab::Git,
        Tab::Files,
        Tab::Sessions,
        Tab::Shell,
        Tab::Privacy,
        Tab::Compress,
        Tab::Models,
        Tab::Router,
        Tab::System,
        Tab::Log,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Tab::Agent => "Agent",
            Tab::Permissions => "Permissions",
            Tab::Tasks => "Tasks",
            Tab::Swarm => "Swarm",
            Tab::Bots => "Bots",
            Tab::Tpm => "TPM",
            Tab::Watchdog => "Watchdog",
            Tab::Tokens => "Tokens",
            Tab::Changes => "Changes",
            Tab::Git => "Git",
            Tab::Files => "Files",
            Tab::Sessions => "Sessions",
            Tab::Shell => "Shell",
            Tab::Privacy => "Privacy",
            Tab::Compress => "Compress",
            Tab::Models => "Models",
            Tab::Router => "Router",
            Tab::System => "System",
            Tab::Log => "Log",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Tab::Agent => "✻",
            Tab::Permissions => "◈",
            Tab::Tasks => "▣",
            Tab::Swarm => "❋",
            Tab::Bots => "◎",
            Tab::Tpm => "◔",
            Tab::Watchdog => "◷",
            Tab::Tokens => "▮",
            Tab::Changes => "±",
            Tab::Git => "⎇",
            Tab::Files => "▤",
            Tab::Sessions => "❐",
            Tab::Shell => "❯",
            Tab::Privacy => "◉",
            Tab::Compress => "⇊",
            Tab::Models => "◆",
            Tab::Router => "⇄",
            Tab::System => "✦",
            Tab::Log => "≡",
        }
    }

    pub fn step(self, by: isize) -> Tab {
        let at = Self::ALL.iter().position(|t| *t == self).unwrap_or(0) as isize;
        Self::ALL[(at + by).rem_euclid(Self::ALL.len() as isize) as usize]
    }
}

struct Command {
    title: String,
    started: Instant,
    took: Option<(Duration, bool)>,
}

/// What one tab's agent has done.
pub(crate) struct Stats {
    calls: usize,
    failed: usize,
    by_tool: std::collections::BTreeMap<String, u64>,
    recent: VecDeque<(String, bool)>,
    changed: Vec<(String, usize)>,
    commands: VecDeque<Command>,
    /// Output tokens of each reply.
    replies: VecDeque<u64>,
    /// Tokens a second of the last reply that could be timed, and of all of them together.
    pub speed: Option<f64>,
    pace: Pace,
    /// When tokens were used, to tell the rate.
    spent: VecDeque<(Instant, u64)>,
    /// Size of the last prompt, and the window it has to fit.
    prompt: u64,
    window: u64,
    log: VecDeque<String>,
    pub tasks: Vec<(String, String)>,
}

impl Stats {
    /// Each file changed, and how many times.
    pub fn changed(&self) -> &[(String, usize)] {
        &self.changed
    }

    pub fn window(&self) -> u64 {
        self.window
    }
}

/// What is read now and then for the docks, not at every frame.
#[derive(Default)]
pub(crate) struct Readings {
    router: String,
    system: Vec<(String, String)>,
    memory: f64,
}

thread_local! {
    static READINGS: std::cell::RefCell<(Option<Instant>, Readings, System)> =
        std::cell::RefCell::new((None, Readings::default(), System::new()));
}

/// Tokens a second, as shown; a dash until a reply has been timed.
pub(crate) fn rate(speed: Option<f64>) -> String {
    match speed {
        Some(v) if v < 10.0 => format!("{v:.1} tok/s"),
        Some(v) => format!("{v:.0} tok/s"),
        None => "— tok/s".to_string(),
    }
}

fn keep<T>(queue: &mut VecDeque<T>, value: T) {
    queue.push_back(value);
    while queue.len() > KEPT {
        queue.pop_front();
    }
}

impl Stats {
    pub fn new(window: u64) -> Self {
        Self {
            calls: 0,
            failed: 0,
            by_tool: Default::default(),
            recent: VecDeque::new(),
            changed: Vec::new(),
            commands: VecDeque::new(),
            replies: VecDeque::new(),
            speed: None,
            pace: Pace::default(),
            spent: VecDeque::new(),
            prompt: 0,
            window,
            log: VecDeque::new(),
            tasks: Vec::new(),
        }
    }

    pub fn started(&mut self, tool: &str) {
        self.calls += 1;
        *self.by_tool.entry(tool.to_string()).or_default() += 1;
        if tool == "shell_execute" {
            keep(&mut self.commands, Command { title: String::new(), started: Instant::now(), took: None });
        }
    }

    pub fn finished(&mut self, tool: &str, title: &str, ok: bool) {
        self.failed += usize::from(!ok);
        keep(&mut self.recent, (title.to_string(), ok));
        if tool == "shell_execute" {
            if let Some(command) = self.commands.iter_mut().find(|c| c.took.is_none()) {
                command.title = title.to_string();
                command.took = Some((command.started.elapsed(), ok));
            }
        }
        let changes = matches!(tool, "file_write" | "file_replace" | "delete_file" | "rename_file" | "create_dir");
        if ok && changes {
            match self.changed.iter_mut().find(|(t, _)| t == title) {
                Some((_, times)) => *times += 1,
                None => self.changed.push((title.to_string(), 1)),
            }
        }
    }

    pub fn usage(&mut self, input: u64, output: u64, pace: Pace) {
        // A reply too short to time leaves the last figure.
        self.speed = pace.per_second().or(self.speed);
        self.pace.add(pace);
        if input > 0 {
            self.prompt = input + output;
        }
        keep(&mut self.replies, output);
        keep(&mut self.spent, (Instant::now(), input + output));
    }

    pub fn log(&mut self, text: &str) {
        keep(&mut self.log, text.to_string());
    }

    fn last_minute(&self) -> u64 {
        self.spent.iter().filter(|(at, _)| at.elapsed() < Duration::from_secs(60)).map(|(_, n)| n).sum()
    }
}

/// Reads what the visible dock needs: the router is in a database, the system is costly to ask.
pub(crate) fn refresh(app: &mut App) {
    READINGS.with_borrow_mut(|(read, readings, system)| {
        let wanted = match app.dock_tab {
            Tab::Router => readings.router.is_empty(),
            Tab::System => readings.system.is_empty(),
            _ => return,
        };
        if !wanted && read.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        *read = Some(Instant::now());
        if app.dock_tab == Tab::Router {
            readings.router = app.router.status_text();
            return;
        }
        let pid = Pid::from_u32(std::process::id());
        system.refresh_memory();
        // Every process is looked at only while commands of ours are running.
        let busy = app.chats.iter().any(|c| c.shells.running() > 0);
        let mine = [pid];
        system.refresh_processes_specifics(
            if busy { ProcessesToUpdate::All } else { ProcessesToUpdate::Some(&mine) },
            true,
            ProcessRefreshKind::nothing().with_memory().with_cpu(),
        );
        let gib = |b: u64| format!("{:.1} GB", b as f64 / 1_073_741_824.0);
        let (memory, cpu) = system.process(pid).map_or((0, 0.0), |p| (p.memory(), p.cpu_usage()));
        readings.memory = system.used_memory() as f64 / system.total_memory().max(1) as f64;
        let mut inside = std::collections::HashSet::from([pid]);
        let (mut child_memory, mut child_cpu) = (0, 0.0);
        while busy {
            let found: Vec<_> = system
                .processes()
                .iter()
                .filter(|(id, p)| !inside.contains(id) && p.parent().is_some_and(|parent| inside.contains(&parent)))
                .map(|(id, p)| (*id, p.memory(), p.cpu_usage()))
                .collect();
            if found.is_empty() {
                break;
            }
            for (id, memory, cpu) in found {
                inside.insert(id);
                child_memory += memory;
                child_cpu += cpu;
            }
        }
        readings.system = vec![
            ("stabia".into(), format!("{:.0} MB · {cpu:.0}% CPU", memory as f64 / 1_048_576.0)),
            ("commands".into(), if busy { format!("{:.0} MB · {child_cpu:.0}% CPU", child_memory as f64 / 1_048_576.0) } else { "none running".into() }),
            ("memory".into(), format!("{} of {}", gib(system.used_memory()), gib(system.total_memory()))),
            ("cpus".into(), std::thread::available_parallelism().map_or(0, |n| n.get()).to_string()),
            ("os".into(), format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)),
            ("version".into(), env!("CARGO_PKG_VERSION").into()),
        ];
    });
}

/// A dock being filled: lines, and what some of them do.
struct Page {
    width: usize,
    lines: Vec<(Line<'static>, Option<Action>)>,
}

fn short(text: &str, width: usize) -> String {
    let text = clean(text).replace('\n', " ");
    match text.char_indices().nth(width.saturating_sub(1)) {
        Some((end, _)) if text[end..].chars().count() > 1 => format!("{}…", &text[..end]),
        _ => text,
    }
}

impl Page {
    fn line(&mut self, line: Line<'static>) {
        self.lines.push((line, None));
    }

    fn gap(&mut self) {
        self.line(Line::default());
    }

    /// A heading with a rule to the edge.
    fn head(&mut self, text: &str) {
        let rest = self.width.saturating_sub(text.chars().count() + 3);
        self.line(Line::from(vec![
            Span::styled("▌", style(ACCENT)),
            Span::styled(format!(" {text} "), style(SOFT).add_modifier(Modifier::BOLD)),
            Span::styled("─".repeat(rest), style(LINE)),
        ]));
    }

    fn pair(&mut self, name: &str, value: impl Into<String>, color: Color) {
        let value = short(&value.into(), self.width.saturating_sub(10));
        self.line(Line::from(vec![Span::styled(format!("{name:<9} "), style(MUTED)), Span::styled(value, style(color))]));
    }

    fn marked(&mut self, mark: &str, color: Color, text: &str) {
        let text = short(text, self.width.saturating_sub(3));
        self.line(Line::from(vec![Span::styled(format!(" {mark} "), style(color)), Span::raw(text)]));
    }

    fn note(&mut self, text: &str) {
        self.line(Line::styled(format!(" {}", short(text, self.width.saturating_sub(1))), style(MUTED)));
    }

    /// A row that does something when chosen.
    fn button(&mut self, mark: &str, color: Color, text: &str, action: Action) {
        let text = short(text, self.width.saturating_sub(3));
        let line = Line::from(vec![Span::styled(format!(" {mark} "), style(color)), Span::raw(text)]);
        self.lines.push((line, Some(action)));
    }

    /// A bar filled by `part` of one.
    fn gauge(&mut self, part: f64, color: Color) {
        let cells = self.width.saturating_sub(7);
        let part = part.clamp(0.0, 1.0);
        let full = (part * cells as f64).round() as usize;
        self.line(Line::from(vec![
            Span::styled(" ▕", style(LINE)),
            Span::styled("█".repeat(full), style(color)),
            Span::styled("░".repeat(cells - full), style(LINE)),
            Span::styled(format!("▏{:>3.0}%", part * 100.0), style(MUTED)),
        ]));
    }

    /// One bar per name, scaled to the largest.
    fn bars(&mut self, values: &[(String, u64)]) {
        let most = values.iter().map(|v| v.1).max().unwrap_or(0).max(1);
        let cells = self.width.saturating_sub(21);
        for (name, value) in values {
            let full = (*value as usize * cells).div_ceil(most as usize);
            self.line(Line::from(vec![
                Span::styled(format!(" {:<14} ", short(name, 14)), style(MUTED)),
                Span::styled("▆".repeat(full), style(SOFT)),
                Span::raw(format!(" {value}")),
            ]));
        }
    }

    fn switch(&mut self, name: &str, on: bool, action: Action) {
        let (mark, color, state) = if on { ("◉", GREEN, "on") } else { ("○", MUTED, "off") };
        self.button(mark, color, &format!("{name}: {state}"), action);
    }
}

fn agent(page: &mut Page, app: &App) {
    let (state, color) = if !app.asks.is_empty() {
        ("● waiting for you", ACCENT)
    } else if app.busy() {
        ("● working", SOFT)
    } else {
        ("● ready", GREEN)
    };
    let trust = match app.policy.trust() {
        TrustState::Trusted => ("trusted", GREEN),
        TrustState::Untrusted => ("not trusted", RED),
        TrustState::Unknown => ("not decided", ACCENT),
    };
    let stats = &app.stats;
    page.head("Now");
    page.pair("state", state, color);
    page.pair("mode", mode_name(app.policy.edits()), SOFT);
    page.pair("folder", trust.0, trust.1);
    page.pair("model", app.model.clone(), Color::Reset);
    page.gap();
    page.head(&format!("Tools · {} calls, {} failed", stats.calls, stats.failed));
    let mut used: Vec<(String, u64)> = stats.by_tool.iter().map(|(k, v)| (k.clone(), *v)).collect();
    used.sort_by(|a, b| b.1.cmp(&a.1));
    used.truncate(5);
    page.bars(&used);
    page.gap();
    for (title, ok) in stats.recent.iter().rev() {
        let (mark, color) = if *ok { ("✓", GREEN) } else { ("✗", RED) };
        page.marked(mark, color, title);
    }
}

fn permissions(page: &mut Page, app: &App) {
    let policy = &app.policy;
    page.head("Mode (click or Enter)");
    let modes = [
        (EditMode::AlwaysAsk, "ask", "every change asks"),
        (EditMode::AcceptEdits, "accept edits", "files silently, shell asks"),
        (EditMode::Plan, "plan", "read only"),
        (EditMode::Auto, "auto", "goes on by itself"),
    ];
    for (mode, name, what) in modes {
        let on = policy.edits() == mode;
        let (mark, color) = if on { ("◉", GREEN) } else { ("○", MUTED) };
        page.button(mark, color, &format!("{name:<13}{what}"), Action::Mode(mode));
    }
    page.gap();
    page.head("Folder");
    page.note(&policy.root().display().to_string());
    let trusted = policy.trust() == TrustState::Trusted;
    let (mark, color) = if trusted { ("◉", GREEN) } else { ("○", ACCENT) };
    page.button(mark, color, "trust this folder", Action::Trust(true));
    let (mark, color) = if policy.trust() == TrustState::Untrusted { ("◉", RED) } else { ("○", MUTED) };
    page.button(mark, color, "do not trust it", Action::Trust(false));
    page.gap();
    page.head("Allow in advance");
    page.button("+", SOFT, "reading this folder", Action::Allow(PermissionKind::FileRead));
    page.button("+", SOFT, "writing this folder", Action::Allow(PermissionKind::FileWrite));
    let rules = policy.rules().rules_for(policy.root());
    page.gap();
    page.head(&format!("Granted rules · {}", rules.len()));
    if rules.is_empty() {
        page.note("an \"always\" answer lands here");
    }
    for rule in rules {
        let text = format!("{:?} {}", rule.kind, rule.pattern);
        page.button("✗", RED, &text, Action::Forget(rule.kind, rule.pattern.clone()));
    }
}

fn privacy(page: &mut Page, app: &App) {
    let config = app.shield.config();
    page.head("PrivacyGuard · Shift+F8");
    page.switch("hide from the model", config.enabled, Action::Privacy);
    if !config.enabled {
        page.note("Off: everything is sent as it is.");
    }
    page.pair("hidden", format!("{} values", app.shield.hidden()), ACCENT);
    let kinds: Vec<(String, u64)> = app.shield.categories().into_iter().map(|(k, v)| (k, v as u64)).collect();
    page.bars(&kinds);
    page.gap();
    page.head("Rules (click to switch)");
    for category in stabia_core::privacy_guard::detector::categories() {
        let on = !config.disabled.iter().any(|d| d == category);
        let (mark, color) = if on { ("■", GREEN) } else { ("□", MUTED) };
        page.button(mark, color, category, Action::PrivacyRule(category.to_string()));
    }
    for rule in &config.rules {
        page.marked("■", SOFT, &format!("{} (yours)", rule.category));
    }
    page.gap();
    page.note("/privacy add NAME REGEX");
    page.note("/privacy allow VALUE");
}

fn compress(page: &mut Page, app: &App) {
    let config = app.squeezer.config();
    page.head("Compression · Shift+F9");
    page.switch("shorten tool output", config.enabled, Action::Compression);
    page.switch("short answers", config.terse, Action::Terse);
    if !config.enabled {
        page.note("Off: output is sent whole, answers");
        page.note("as usual; settings below wait.");
    }
    let code = match config.code {
        CodeMode::Off => "as written",
        CodeMode::Comments => "without comments",
        CodeMode::Skeleton => "outline only",
    };
    page.button("◇", SOFT, &format!("code read: {code}"), Action::Code);
    page.gap();
    let saved = app.squeezer.saved();
    page.pair("saved", format!("{saved} chars ≈ {} tokens", saved / 4), GREEN);
    page.pair("from", format!("{} characters", config.min_characters), Color::Reset);
    page.pair("keeps", format!("{} lines", config.max_lines), Color::Reset);
    page.gap();
    page.head("Tools shortened");
    for tool in &config.tools {
        page.marked("·", SOFT, tool);
    }
    page.gap();
    page.note("compression.json · /squeeze reload");
}

/// The project's tree: a click opens a folder, or a file in the editor.
fn explorer(page: &mut Page, app: &App) {
    page.button("▤", SOFT, "open the editor (/edit)", Action::FilesPanel);
    page.gap();
    for entry in crate::files::tree::list(&app.root, &app.files.open) {
        let (mark, colour) = match entry.folder {
            Some(_) => ("", ACCENT),
            None => ("", Color::Reset),
        };
        let action = match entry.folder {
            Some(_) => Action::Folder(entry.path.clone()),
            None => Action::OpenFile(entry.path.clone()),
        };
        page.button(mark, colour, &entry.text(), action);
    }
}

/// The open tabs, each with what it is doing; a click brings one forward.
fn sessions(page: &mut Page, app: &App) {
    page.head(&format!("Sessions ({})", app.chats.len()));
    for (i, chat) in app.chats.iter().enumerate() {
        let waiting = app.asks.iter().any(|a| a.chat == chat.id) || app.questions.iter().any(|q| q.chat == chat.id);
        let (mark, colour, state) = if waiting {
            ("?", ACCENT, "waiting for you")
        } else if chat.agent.is_none() {
            ("●", GREEN, "working")
        } else {
            ("○", MUTED, "idle")
        };
        let here = if i == app.active { "▸ " } else { "  " };
        let title = if chat.title.is_empty() { "new conversation" } else { &chat.title };
        page.button(mark, colour, &format!("{here}{title} · {state}"), Action::Chat(i));
        page.note(&format!("     {} · {} tokens", chat.model, chat.tokens.0 + chat.tokens.1));
    }
}

/// Where the repository stands, as last read when the panel was opened.
fn git(page: &mut Page, app: &App) {
    match &app.git_summary {
        Some(status) => {
            page.head(&format!("⎇ {}", status.branch));
            if let Some(upstream) = &status.upstream {
                page.pair("follows", format!("{upstream} ↑{} ↓{}", status.ahead, status.behind), Color::Reset);
            }
            page.gap();
            page.head(&format!("Changes ({})", status.changes.len()));
            for change in status.changes.iter().take(20) {
                let colour = match change.mark {
                    '!' | 'D' => RED,
                    '?' | 'A' => GREEN,
                    _ => ACCENT,
                };
                page.marked(&change.mark.to_string(), colour, &change.path);
            }
            if status.changes.is_empty() {
                page.note("the working tree is clean");
            }
        }
        None => page.note("not a git repository"),
    }
    page.gap();
    page.button("⎇", SOFT, "open the git panel (/git)", Action::GitPanel);
}

fn fill(page: &mut Page, app: &App) {
    let stats = &app.stats;
    match app.dock_tab {
        Tab::Agent => agent(page, app),
        Tab::Permissions => permissions(page, app),
        Tab::Privacy => privacy(page, app),
        Tab::Compress => compress(page, app),
        Tab::Git => git(page, app),
        Tab::Files => explorer(page, app),
        Tab::Sessions => sessions(page, app),
        Tab::Tokens => {
            let part = if stats.window == 0 { 0.0 } else { stats.prompt as f64 / stats.window as f64 };
            page.head("Context window");
            page.gauge(part, if part > 0.8 { RED } else { ACCENT });
            page.pair("used", format!("{} of ~{}", stats.prompt, stats.window), Color::Reset);
            page.button("⇊", SOFT, "compact the conversation", Action::Compact);
            page.gap();
            page.head("Traffic");
            page.pair("sent", app.tokens.0.to_string(), SOFT);
            page.pair("received", app.tokens.1.to_string(), ACCENT);
            page.pair("speed", rate(stats.speed), ACCENT);
            page.pair("average", rate(stats.pace.per_second()), Color::Reset);
            page.pair("per min", stats.last_minute().to_string(), Color::Reset);
            page.gap();
            page.head("Replies");
        }
        Tab::Tasks => {
            let done = stats.tasks.iter().filter(|t| t.1 == "completed").count();
            page.head(&format!("Tasks · {done} of {}", stats.tasks.len()));
            if stats.tasks.is_empty() {
                page.note("the agent's list shows here");
            } else {
                page.gauge(done as f64 / stats.tasks.len() as f64, GREEN);
            }
            for (content, status) in &stats.tasks {
                let (mark, color) = match status.as_str() {
                    "completed" => ("☒", GREEN),
                    "in_progress" => ("▶", ACCENT),
                    _ => ("☐", MUTED),
                };
                page.marked(mark, color, content);
            }
        }
        Tab::Swarm => {
            let jobs = app.jobs.list();
            page.head(&format!("Workers · {} running", app.jobs.running()));
            if jobs.is_empty() {
                page.note("/swarm GOAL fans a goal out");
            }
            for job in jobs.iter().rev().take(12) {
                let (mark, color) = match job.state {
                    JobState::Running => ("▶", ACCENT),
                    JobState::Finished(_) => ("☒", GREEN),
                    _ => ("✗", MUTED),
                };
                page.button(mark, color, &format!("{} · {}", job.name, job.description), Action::Output(Out::Agent(job.id)));
                if job.state == JobState::Running {
                    if let Some(step) = job.steps.last() {
                        page.note(step);
                    }
                }
            }
            let (name, tasks) = app.board.view();
            if !name.is_empty() {
                page.gap();
                let done = tasks.iter().filter(|t| t.status == Status::Done).count();
                page.head(&format!("Team {name} · {done} of {}", tasks.len()));
                page.gauge(done as f64 / tasks.len().max(1) as f64, GREEN);
                for task in &tasks {
                    let (mark, color) = match task.status {
                        Status::Done => ("☒", GREEN),
                        Status::InProgress => ("▶", ACCENT),
                        Status::Open => ("☐", MUTED),
                    };
                    let owner = if task.owner.is_empty() { String::new() } else { format!(" · {}", task.owner) };
                    page.marked(mark, color, &format!("#{} {}{owner}", task.id, task.subject));
                }
            }
        }
        Tab::Bots => {
            // Read a few times a second at most would be wasted: the list is small.
            let bots = Bots::new(&crate::settings::home()).load();
            page.head(&format!("Bots · {}", bots.len()));
            if bots.is_empty() {
                page.note("/bots new TEMPLATE makes one");
            }
            for bot in &bots {
                page.marked("◎", SOFT, &format!("@{}", bot.handle));
                page.note(&bot.purpose);
            }
            page.gap();
            page.head("Templates");
            page.note(&TEMPLATES.iter().map(|t| t.id).collect::<Vec<_>>().join(", "));
        }
        Tab::Tpm => {
            let config = app.guard.tpm.config();
            page.head(&format!("Tokens a minute · {}", if config.enabled { "on" } else { "off" }));
            let usage = app.guard.tpm.usage();
            if usage.is_empty() {
                page.note("no call yet");
            }
            for used in usage {
                let limit = config.providers.get(&used.provider).copied().unwrap_or_default();
                page.marked("◔", SOFT, &used.provider);
                page.note(&format!("{} calls · {} tokens in the window", used.calls_in_window, used.tokens_in_window));
                page.note(&format!("total {} calls · {} tokens", used.total_calls, used.total_tokens));
                if limit.enabled {
                    let cap = if limit.tokens > 0 { limit.tokens } else { config.max_tokens_per_window };
                    let part = (used.tokens_in_window as f64 / cap.max(1) as f64).min(1.0);
                    page.gauge(part, if part > 0.8 { ACCENT } else { GREEN });
                }
                if used.waiting > 0 {
                    page.note(&format!("{} waiting", used.waiting));
                }
            }
            page.gap();
            page.note("/tpm PROVIDER CALLS TOKENS limits one");
        }
        Tab::Watchdog => {
            let active = app.guard.watchdog.active();
            page.head(&format!("Watching · {}", active.len()));
            for m in &active {
                page.marked("◷", ACCENT, &monitor_line(m));
            }
            page.gap();
            page.head("Latest");
            for m in app.guard.watchdog.recent().iter().take(10) {
                let color = if m.status == "done" { GREEN } else { MUTED };
                page.marked("·", color, &monitor_line(m));
            }
        }
        Tab::Changes => {
            page.head(&format!("Changed files · {}", stats.changed.len()));
            for (title, times) in stats.changed.iter().rev() {
                let times = if *times > 1 { format!(" ×{times}") } else { String::new() };
                page.marked("±", SOFT, &format!("{title}{times}"));
            }
        }
        Tab::Shell => {
            page.head(&format!("Commands · {}", stats.commands.len()));
            for c in stats.commands.iter().rev() {
                match c.took {
                    Some((took, ok)) => {
                        let (mark, color) = if ok { ("✓", GREEN) } else { ("✗", RED) };
                        page.marked(mark, color, &format!("{:>5.1}s {}", took.as_secs_f32(), c.title));
                    }
                    None => page.marked("◌", SOFT, &format!("{:>5.1}s running", c.started.elapsed().as_secs_f32())),
                }
            }
        }
        Tab::Models => {
            page.head("Models (click to switch)");
            let names = app.settings.providers.keys().cloned().chain(["free-router".to_string()]);
            for name in names {
                let model = app.settings.providers.get(&name).map_or("free providers", |p| p.model.as_str()).to_string();
                let on = app.provider_id == name;
                let (mark, color) = if on { ("◉", GREEN) } else { ("◆", ACCENT) };
                page.button(mark, color, &name.clone(), Action::Model(name));
                page.note(&format!("  {model}"));
            }
        }
        Tab::Router => READINGS.with_borrow(|(_, readings, _)| {
            page.head("Free Router");
            for l in readings.router.lines() {
                let chars: Vec<char> = clean(l).chars().collect();
                for chunk in chars.chunks(page.width.max(1)) {
                    page.line(Line::raw(chunk.iter().collect::<String>()));
                }
            }
        }),
        Tab::System => READINGS.with_borrow(|(_, readings, _)| {
            page.head("System");
            for (k, v) in &readings.system {
                page.pair(k, v.clone(), Color::Reset);
            }
            for (id, command, ended, _) in app.shells.list().into_iter().rev().take(6) {
                let (mark, color) = if ended.is_none() { ("▶", ACCENT) } else { ("☒", GREEN) };
                page.button(mark, color, &command, Action::Output(Out::Command(id)));
            }
            page.gap();
            page.head("Memory in use");
            page.gauge(readings.memory, if readings.memory > 0.85 { RED } else { SOFT });
        }),
        Tab::Log => {
            page.head(&format!("Log · {} entries", stats.log.len()));
            for l in stats.log.iter().rev() {
                page.marked("·", MUTED, l);
            }
        }
    }
}

/// Rows of buttons are one apart, so that they do not read as a block.
const ROW_STEP: u16 = 2;

/// The buttons of the menu, flowed into rows of `width`.
fn chips(app: &App, width: u16) -> Vec<(Tab, String, u16, u16)> {
    let (mut x, mut y) = (0u16, 0u16);
    Tab::ALL
        .into_iter()
        .map(|tab| {
            let badge = match tab {
                Tab::Tasks => app.stats.tasks.iter().filter(|t| t.1 != "completed").count(),
                Tab::Changes => app.stats.changed.len(),
                Tab::Swarm => app.jobs.running(),
                Tab::Privacy => app.shield.hidden(),
                _ => 0,
            };
            let badge = if badge > 0 { format!(" {badge}") } else { String::new() };
            let name = if tab == Tab::Permissions { "Perms" } else { tab.name() };
            let text = format!(" {name}{badge} ");
            let wide = Span::raw(text.as_str()).width() as u16;
            if x > 0 && x + wide > width {
                (x, y) = (0, y + 1);
            }
            let at = (tab, text, x, y);
            x += wide + 1;
            at
        })
        .collect()
}

/// The rows the menu takes at this width.
pub(crate) fn menu_height(app: &App, width: u16) -> u16 {
    chips(app, width).last().map_or(0, |c| c.3 * ROW_STEP + 1)
}

/// The panels as buttons under the header: a click opens one, a second click closes it.
pub(crate) fn menu(frame: &mut Frame, app: &mut App, area: Rect) {
    for (tab, text, x, y) in chips(app, area.width) {
        let y = y * ROW_STEP;
        if y >= area.height {
            break;
        }
        let rect = Rect::new(area.x + x, area.y + y, Span::raw(text.as_str()).width() as u16, 1).intersection(area);
        let look = if app.dock_shown && tab == app.dock_tab {
            Style::new().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Rgb(190, 196, 208)).bg(CHIP)
        };
        frame.render_widget(Paragraph::new(text).style(look), rect);
        app.hits.push((rect, Action::Dock(tab)));
    }
}

/// The open panel, over the whole conversation.
pub(crate) fn draw(frame: &mut Frame, app: &mut App, area: Rect) {
    if area.height < 3 {
        return;
    }
    let hint = if app.dock_focus { " ↑↓ choose · Enter · ←→ panel · Esc closes " } else { " F2 next · Esc closes " };
    let outline = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(if app.dock_focus { ACCENT } else { LINE }))
        .title(Line::styled(format!(" {} {} ", app.dock_tab.glyph(), app.dock_tab.name()), style(ACCENT)))
        .title_bottom(Line::styled(hint, style(MUTED)).right_aligned());
    let inner = outline.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(outline, area);

    // Gauges and rules read badly when stretched across a very wide screen.
    let mut page = Page { width: usize::from(inner.width).min(100), lines: Vec::new() };
    fill(&mut page, app);
    let buttons: Vec<usize> = page.lines.iter().enumerate().filter(|(_, l)| l.1.is_some()).map(|(i, _)| i).collect();
    app.dock_rows = buttons.iter().filter_map(|i| page.lines[*i].1.clone()).collect();
    app.dock_row = app.dock_row.min(app.dock_rows.len().saturating_sub(1));
    // Keeps the chosen row in sight.
    let chosen = if app.dock_focus { buttons.get(app.dock_row).copied() } else { None };
    let height = usize::from(inner.height);
    let first = chosen.map_or(0, |c| (c + 1).saturating_sub(height));
    for (row, (i, (mut line, action))) in page.lines.into_iter().enumerate().skip(first).take(height).enumerate() {
        let rect = Rect::new(inner.x, inner.y + row as u16, inner.width, 1);
        if chosen == Some(i) {
            line = line.style(Style::new().add_modifier(Modifier::REVERSED));
        }
        frame.render_widget(Paragraph::new(line), rect);
        if let Some(action) = action {
            app.hits.push((rect, action));
        }
    }
    if app.dock_tab == Tab::Tokens {
        // Under the figures, how long the replies have been.
        let used = app.dock_rows.len() as u16 + 9;
        if inner.height > used + 2 {
            let chart = Rect::new(inner.x, inner.y + used + 1, inner.width, (inner.height - used - 1).min(5));
            let data: Vec<u64> = app.stats.replies.iter().rev().take(usize::from(inner.width)).rev().copied().collect();
            frame.render_widget(Sparkline::default().data(&data).style(style(SOFT)), chart);
        }
    }
}
