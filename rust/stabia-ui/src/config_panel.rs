//! `/config`: every setting in one window, by tab. A row runs the command that sets it, so the
//! window and the commands can never say different things.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;

use crate::app::App;
use crate::settings::{self, AdvisorSettings};
use crate::view::{style, LINE, GREEN, MUTED, SOFT, ACCENT};

pub const TABS: [&str; 5] = ["General", "Providers", "Safety", "Agents", "Extensions"];

/// What Enter does on a row.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// The command runs and the window stays.
    Run(String),
    /// The window closes and the command waits on the prompt line for the rest of it.
    Type(String),
}

pub struct Row {
    pub label: String,
    pub value: String,
    pub act: Act,
}

#[derive(Default)]
pub struct ConfigPanel {
    /// The window of `/export`: one list, closed by the choice.
    pub export: bool,
    pub tab: usize,
    pub at: usize,
}

pub enum Outcome {
    Stay,
    Close,
    Act(Act),
}

fn row(label: impl Into<String>, value: impl Into<String>, act: Act) -> Row {
    Row { label: label.into(), value: value.into(), act }
}

fn run(command: impl Into<String>) -> Act {
    Act::Run(command.into())
}

fn write(command: impl Into<String>) -> Act {
    Act::Type(command.into())
}

fn on(yes: bool) -> &'static str {
    if yes {
        "on"
    } else {
        "off"
    }
}

/// The command that switches what is `now`.
fn switch(command: &str, now: bool) -> Act {
    run(format!("{command} {}", on(!now)))
}

/// The value after `now` in `all`, around.
fn after<'a>(all: &[&'a str], now: &str) -> &'a str {
    all[(all.iter().position(|v| *v == now).map_or(0, |at| at + 1)) % all.len()]
}

fn export_rows() -> Vec<Row> {
    vec![
        row("The whole conversation", "to a file", run("/export all")),
        row("The last turn", "to a file", run("/export last")),
        row("The whole conversation", "to the clipboard", run("/export copy")),
        row("The last turn", "to the clipboard", run("/export copy last")),
        row("Another saved conversation", "", write("/sessions export ")),
    ]
}

pub fn rows(app: &App, tab: usize) -> Vec<Row> {
    if app.config_panel.as_ref().is_some_and(|(panel, _)| panel.export) {
        return export_rows();
    }
    let saved = &app.settings;
    let home = settings::home();
    match tab {
        0 => {
            let theme = saved.theme.as_deref().unwrap_or("default");
            let vim = saved.vim == Some(true);
            vec![
                row("Theme", theme, run(format!("/theme {}", after(&crate::theme::THEMES, theme)))),
                row("Vim keys", on(vim), switch("/vim", vim)),
                row("Shorten tool output", on(app.squeezer.config().enabled), switch("/squeeze", app.squeezer.config().enabled)),
                row("Thinking", app.thinking.clone().unwrap_or_else(|| "default".into()), write("/think ")),
                row("Output style", saved.output_style.clone().unwrap_or_else(|| "default".into()), write("/output-style ")),
                row("Status line", saved.status_line.clone().unwrap_or_else(|| "default".into()), write("/statusline ")),
                row("Automatic compaction", "choose", write("/autocompact ")),
            ]
        }
        1 => {
            let mut rows = vec![row("Answering now", format!("{} · {}", app.provider_name, app.model), write("/model "))];
            let default = app.default_provider();
            rows.extend(saved.providers.iter().map(|(name, p)| {
                let star = if *name == default { " · default" } else { "" };
                let key = if p.has_key() { "key saved" } else { "no key" };
                row(name.clone(), format!("{} · {key}{star}", p.model), run(format!("/model {name}")))
            }));
            if !saved.providers.contains_key("free-router") {
                rows.push(row("Free Router", "free providers", run("/model free-router")));
            }
            rows.push(row("Add a provider", "name kind url model", write("/providers add ")));
            rows.push(row("Make one the default", "", write("/providers default ")));
            rows.push(row("Order tried when one fails", saved.failover.join(", "), write("/failover ")));
            rows.push(row("Free Router keys", "", run("/freerouter")));
            rows
        }
        2 => {
            let mode = crate::commands::mode_name(app.policy.edits());
            let advisor = saved.advisor.as_ref().filter(|a| !a.provider.is_empty());
            let mut rows = vec![
                row("When writes ask", mode, run(format!("/mode {}", after(&["always-ask", "accept-edits", "plan", "auto"], mode)))),
                row("Hide personal data", on(app.shield.config().enabled), switch("/privacy", app.shield.config().enabled)),
                row("Allowed here", "rules", run("/permissions")),
                row("Allow in advance", "", write("/allow ")),
                row("Sandbox", "", write("/sandbox ")),
                row("Reviewer model", saved.reviewer.clone().unwrap_or_else(|| "off".into()), write("/reviewer ")),
                row("Advisor model", advisor.map_or_else(|| "off".into(), |a| a.provider.clone()), write("/advisor ")),
            ];
            if let Some(AdvisorSettings { before_plan, before_done, same_error, .. }) = advisor {
                rows.push(row("  advises before the plan", on(*before_plan), switch("/advisor plan", *before_plan)));
                rows.push(row("  advises before the answer", on(*before_done), switch("/advisor done", *before_done)));
                rows.push(row("  advises on repeated errors", on(*same_error), switch("/advisor errors", *same_error)));
            }
            rows
        }
        3 => vec![
            row("Agent types", "list", run("/agents")),
            row("Colleagues", "list", run("/colleagues")),
            row("Scheduled work", "list", run("/schedule")),
            row("Local decision models", "", run("/decision")),
            row("Local models", "", run("/localmodels")),
            row("Memory", "", run("/memory")),
        ],
        _ => {
            let mut rows = Vec::new();
            let mcp: serde_json::Value = std::fs::read_to_string(home.join("mcp.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            for (name, server) in mcp["servers"].as_object().into_iter().flatten() {
                let off = server["disabled"] == true;
                let verb = if off { "enable" } else { "disable" };
                rows.push(row(format!("MCP {name}"), on(!off), run(format!("/mcp {verb} {name}"))));
            }
            for plugin in stabia_core::plugins::find(&home, &[]) {
                let verb = if plugin.approved { "revoke" } else { "approve" };
                let value = if plugin.approved { "approved" } else { "not approved" };
                rows.push(row(format!("Native plugin {}", plugin.name), value, run(format!("/plugins {verb} {}", plugin.name))));
            }
            rows.push(row("Add an MCP server", "name command|url", write("/mcp add ")));
            rows.push(row("Install a plugin", "owner/repo", write("/plugins install ")));
            rows.push(row("Skills", "list", run("/skills")));
            rows.push(row("Hooks", "list", run("/hooks")));
            rows
        }
    }
}

impl ConfigPanel {
    pub fn key(&mut self, key: KeyEvent, rows: &[Row]) -> Outcome {
        if key.kind == KeyEventKind::Release {
            return Outcome::Stay;
        }
        let last = rows.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc => return Outcome::Close,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Outcome::Close,
            KeyCode::Tab | KeyCode::Right if !self.export => (self.tab, self.at) = ((self.tab + 1) % TABS.len(), 0),
            KeyCode::BackTab | KeyCode::Left if !self.export => (self.tab, self.at) = ((self.tab + TABS.len() - 1) % TABS.len(), 0),
            KeyCode::Up => self.at = self.at.checked_sub(1).unwrap_or(last),
            KeyCode::Down => self.at = if self.at >= last { 0 } else { self.at + 1 },
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(row) = rows.get(self.at.min(last)) {
                    return Outcome::Act(row.act.clone());
                }
            }
            _ => {}
        }
        Outcome::Stay
    }
}

/// The window, with `said` (the last answer of a command run from it) at its foot.
pub(crate) fn draw(frame: &mut Frame, panel: &ConfigPanel, rows: &[Row], said: &str) {
    let screen = frame.area();
    let (width, height) = (screen.width.min(76), screen.height.min(22));
    if width < 30 || height < 8 {
        return;
    }
    let area = Rect::new((screen.width - width) / 2, (screen.height - height) / 2, width, height);
    let outline = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(LINE))
        .title(Line::styled(if panel.export { " Export " } else { " Settings " }, style(ACCENT)))
        .title_bottom(Line::styled(if panel.export { " ↑↓ row · enter export · esc close " } else { " ←→ tab · ↑↓ row · enter change · esc close " }, style(MUTED)).right_aligned());
    let inner = outline.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(outline, area);

    let mut lines = vec![
        if panel.export {
            Line::styled(" Where to, and how much?", style(MUTED))
        } else {
            Line::from(
            TABS.iter()
                .enumerate()
                .map(|(i, name)| {
                    let look = if i == panel.tab { style(ACCENT).add_modifier(Modifier::REVERSED) } else { style(MUTED) };
                    Span::styled(format!(" {name} "), look)
                })
                .collect::<Vec<_>>(),
            )
        },
        Line::raw(""),
    ];
    let foot = said.lines().filter(|l| !l.trim().is_empty()).take(3).collect::<Vec<_>>();
    let room = (inner.height as usize).saturating_sub(lines.len() + foot.len() + 1).max(1);
    let at = panel.at.min(rows.len().saturating_sub(1));
    let first = (at + 1).saturating_sub(room);
    for (i, row) in rows.iter().enumerate().skip(first).take(room) {
        let chosen = i == at;
        let mark = if chosen { "▸ " } else { "  " };
        let label = if chosen { style(SOFT).add_modifier(Modifier::BOLD) } else { style(SOFT) };
        lines.push(Line::from(vec![
            Span::styled(format!("{mark}{:<30}", row.label), label),
            Span::styled(row.value.clone(), style(if row.value == "off" { MUTED } else { GREEN })),
        ]));
    }
    if !foot.is_empty() {
        lines.push(Line::raw(""));
        lines.extend(foot.iter().map(|l| Line::styled(l.to_string(), style(MUTED))));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}
