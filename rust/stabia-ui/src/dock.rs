//! The docks in the right column: what the agent is doing, at a glance.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Sparkline};
use ratatui::Frame;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use stabia_core::permissions::TrustState;

use crate::app::App;
use crate::commands::mode_name;
use crate::view::{clean, style, BLUE, GREEN, MUTED, RED, SKY, YELLOW};

const KEPT: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Agent,
    Tasks,
    Tokens,
    Changes,
    Shell,
    Router,
    Models,
    System,
    Log,
}

impl Tab {
    pub const ALL: [Tab; 9] = [
        Tab::Agent, Tab::Tasks, Tab::Tokens, Tab::Changes, Tab::Shell, Tab::Router, Tab::Models, Tab::System, Tab::Log,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Tab::Agent => "Agent",
            Tab::Tasks => "Tasks",
            Tab::Tokens => "Tokens",
            Tab::Changes => "Changes",
            Tab::Shell => "Shell",
            Tab::Router => "Router",
            Tab::Models => "Models",
            Tab::System => "System",
            Tab::Log => "Log",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Tab::Agent => "✻",
            Tab::Tasks => "☑",
            Tab::Tokens => "▮",
            Tab::Changes => "±",
            Tab::Shell => "❯",
            Tab::Router => "⇄",
            Tab::Models => "◆",
            Tab::System => "⚙",
            Tab::Log => "≡",
        }
    }

    pub fn next(self) -> Tab {
        let at = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(at + 1) % Self::ALL.len()]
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
    recent: VecDeque<(String, bool)>,
    changed: Vec<(String, usize)>,
    commands: VecDeque<Command>,
    /// Output tokens of each reply.
    replies: VecDeque<u64>,
    /// When tokens were used, to tell the rate.
    spent: VecDeque<(Instant, u64)>,
    /// Size of the last prompt, and the window it has to fit.
    prompt: u64,
    window: u64,
    log: VecDeque<String>,
    pub tasks: Vec<(String, String)>,
}

/// What is read now and then for the docks, not at every frame.
#[derive(Default)]
pub(crate) struct Readings {
    router: String,
    system: Vec<(String, String)>,
}

thread_local! {
    static READINGS: std::cell::RefCell<(Option<Instant>, Readings, System)> =
        std::cell::RefCell::new((None, Readings::default(), System::new()));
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
            recent: VecDeque::new(),
            changed: Vec::new(),
            commands: VecDeque::new(),
            replies: VecDeque::new(),
            spent: VecDeque::new(),
            prompt: 0,
            window,
            log: VecDeque::new(),
            tasks: Vec::new(),
        }
    }

    pub fn started(&mut self, tool: &str) {
        self.calls += 1;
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

    pub fn usage(&mut self, input: u64, output: u64) {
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
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_memory().with_cpu(),
        );
        let gib = |b: u64| format!("{:.1} GB", b as f64 / 1_073_741_824.0);
        let (memory, cpu) = system.process(pid).map_or((0, 0.0), |p| (p.memory(), p.cpu_usage()));
        readings.system = vec![
            ("stabia".into(), format!("{:.0} MB · {cpu:.0}% CPU", memory as f64 / 1_048_576.0)),
            ("memory".into(), format!("{} of {}", gib(system.used_memory()), gib(system.total_memory()))),
            ("cpus".into(), std::thread::available_parallelism().map_or(0, |n| n.get()).to_string()),
            ("os".into(), format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)),
            ("version".into(), env!("CARGO_PKG_VERSION").into()),
        ];
    });
}

fn pair(name: &str, value: impl Into<String>, look: Style) -> Line<'static> {
    Line::from(vec![Span::styled(format!("{name:<9}"), style(MUTED)), Span::styled(value.into(), look)])
}

fn short(text: &str, width: usize) -> String {
    let text = clean(text).replace('\n', " ");
    match text.char_indices().nth(width.saturating_sub(1)) {
        Some((end, _)) if text[end..].chars().count() > 1 => format!("{}…", &text[..end]),
        _ => text,
    }
}

fn marked(mark: &str, color: ratatui::style::Color, text: String) -> Line<'static> {
    Line::from(vec![Span::styled(format!("{mark} "), style(color)), Span::raw(text)])
}

fn agent(app: &App, width: usize) -> Vec<Line<'static>> {
    let (state, color) = if !app.asks.is_empty() {
        ("● waiting for you", YELLOW)
    } else if app.busy() {
        ("● working", SKY)
    } else {
        ("● ready", GREEN)
    };
    let trust = match app.policy.trust() {
        TrustState::Trusted => ("trusted", GREEN),
        TrustState::Untrusted => ("not trusted", RED),
        TrustState::Unknown => ("not decided", YELLOW),
    };
    let stats = &app.stats;
    let mut lines = vec![
        pair("state", state, style(color)),
        pair("mode", mode_name(app.policy.edits()), style(SKY)),
        pair("folder", trust.0, style(trust.1)),
        pair("model", short(&app.model, width.saturating_sub(9)), Style::new()),
        pair("tools", format!("{} calls, {} failed", stats.calls, stats.failed), Style::new()),
        Line::default(),
    ];
    for (title, ok) in stats.recent.iter().rev() {
        let (mark, color) = if *ok { ("✓", GREEN) } else { ("✗", RED) };
        lines.push(marked(mark, color, short(title, width.saturating_sub(2))));
    }
    lines
}

fn tokens(frame: &mut Frame, app: &App, area: Rect) {
    let stats = &app.stats;
    let [text, _, chart] =
        Layout::vertical([Constraint::Length(7), Constraint::Length(1), Constraint::Min(0)]).areas(area);
    let part = if stats.window == 0 { 0.0 } else { (stats.prompt as f64 / stats.window as f64).min(1.0) };
    let cells = usize::from(area.width);
    let full = (part * cells as f64).round() as usize;
    let lines = vec![
        pair("sent", app.tokens.0.to_string(), style(SKY)),
        pair("received", app.tokens.1.to_string(), style(YELLOW)),
        pair("per min", stats.last_minute().to_string(), Style::new()),
        Line::default(),
        pair("context", format!("{} of ~{}", stats.prompt, stats.window), Style::new()),
        Line::from(vec![
            Span::styled("█".repeat(full), style(if part > 0.8 { RED } else { YELLOW })),
            Span::styled("░".repeat(cells.saturating_sub(full)), style(BLUE)),
        ]),
        pair("", format!("{:.0}% used", part * 100.0), style(MUTED)),
    ];
    frame.render_widget(Paragraph::new(lines), text);
    let data: Vec<u64> = stats.replies.iter().rev().take(cells).rev().copied().collect();
    let chart = Rect { height: chart.height.min(6), ..chart };
    frame.render_widget(Sparkline::default().data(&data).style(style(SKY)), chart);
}

fn lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let stats = &app.stats;
    match app.dock_tab {
        Tab::Tokens => Vec::new(),
        Tab::Agent => agent(app, width),
        Tab::Tasks => {
            let done = stats.tasks.iter().filter(|t| t.1 == "completed").count();
            let mut lines = vec![pair("done", format!("{done} of {}", stats.tasks.len()), style(YELLOW)), Line::default()];
            lines.extend(stats.tasks.iter().map(|(content, status)| {
                let (mark, color) = match status.as_str() {
                    "completed" => ("☒", GREEN),
                    "in_progress" => ("▶", YELLOW),
                    _ => ("☐", MUTED),
                };
                marked(mark, color, short(content, width.saturating_sub(2)))
            }));
            lines
        }
        Tab::Changes => {
            let mut lines = vec![pair("files", stats.changed.len().to_string(), style(YELLOW)), Line::default()];
            lines.extend(stats.changed.iter().rev().map(|(title, times)| {
                let times = if *times > 1 { format!(" ×{times}") } else { String::new() };
                marked("±", SKY, format!("{}{times}", short(title, width.saturating_sub(6))))
            }));
            lines
        }
        Tab::Shell => {
            let mut lines = vec![pair("commands", stats.commands.len().to_string(), style(YELLOW)), Line::default()];
            lines.extend(stats.commands.iter().rev().map(|c| match c.took {
                Some((took, ok)) => {
                    let (mark, color) = if ok { ("✓", GREEN) } else { ("✗", RED) };
                    marked(mark, color, format!("{:>5.1}s {}", took.as_secs_f32(), short(&c.title, width.saturating_sub(9))))
                }
                None => marked("◌", SKY, format!("{:>5.1}s running", c.started.elapsed().as_secs_f32())),
            }));
            lines
        }
        Tab::Router => READINGS.with_borrow(|(_, readings, _)| {
            readings
                .router
                .lines()
                .flat_map(|l| {
                    let chars: Vec<char> = clean(l).chars().collect();
                    chars.chunks(width.max(1)).map(|c| Line::raw(c.iter().collect::<String>())).collect::<Vec<_>>()
                })
                .collect()
        }),
        Tab::Models => {
            let mut lines = vec![pair("in use", short(&app.provider_name, width.saturating_sub(9)), style(SKY)), Line::default()];
            for (name, provider) in &app.settings.providers {
                lines.push(marked("◆", YELLOW, short(name, width.saturating_sub(2))));
                lines.push(Line::styled(format!("  {}", short(&provider.model, width.saturating_sub(2))), style(MUTED)));
            }
            lines.push(marked("⇄", BLUE, "free-router".into()));
            lines.push(Line::default());
            lines.push(Line::styled("/model NAME to switch", style(MUTED)));
            lines
        }
        Tab::System => READINGS.with_borrow(|(_, readings, _)| {
            readings.system.iter().map(|(k, v)| pair(k, v.clone(), Style::new())).collect()
        }),
        Tab::Log => {
            let mut lines = vec![pair("log", format!("{} entries", stats.log.len()), style(MUTED))];
            lines.extend(stats.log.iter().rev().map(|l| Line::raw(short(l, width))));
            lines
        }
    }
}

pub(crate) fn draw(frame: &mut Frame, app: &App, area: Rect) {
    if area.height < 5 {
        return;
    }
    let mut title = vec![Span::raw(" ")];
    for tab in Tab::ALL {
        let text = if tab == app.dock_tab { format!("{} {} ", tab.icon(), tab.name()) } else { format!("{} ", tab.icon()) };
        let look = if tab == app.dock_tab { style(YELLOW).add_modifier(Modifier::BOLD) } else { style(MUTED) };
        title.push(Span::styled(text, look));
    }
    let outline = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(BLUE))
        .title(Line::from(title))
        .title_bottom(Line::styled(" F3 next · F2 hide ", style(MUTED)).right_aligned());
    let inner = outline.inner(area);
    frame.render_widget(outline, area);
    if app.dock_tab == Tab::Tokens {
        return tokens(frame, app, inner);
    }
    frame.render_widget(Paragraph::new(lines(app, usize::from(inner.width))), inner);
}
