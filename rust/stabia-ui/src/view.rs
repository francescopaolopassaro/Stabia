//! Drawing: the entrance, the header with the emblem, the transcript, the input and approvals.

use std::time::Duration;

use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;
use unicode_width::UnicodeWidthChar;

use stabia_core::permissions::{EditMode, TrustState};

use crate::app::{Action, App, Entry, Mode};
use crate::dock::{self, rate};
use crate::logo::{self, Art};
use crate::markdown;

pub(crate) const INTRO: Duration = Duration::from_millis(3200);

/// The one accent.
pub(crate) const ACCENT: Color = Color::Rgb(245, 184, 46);
/// Borders and rules.
pub(crate) const LINE: Color = Color::Rgb(70, 77, 90);
pub(crate) const SOFT: Color = Color::Rgb(178, 188, 206);
pub(crate) const MUTED: Color = Color::Rgb(128, 140, 166);
/// Behind the buttons and behind what the user said; `paint` tints both.
pub(crate) const CHIP: Color = Color::Rgb(34, 39, 48);
pub(crate) const SAID: Color = Color::Rgb(45, 50, 62);
pub(crate) const GREEN: Color = Color::Rgb(110, 200, 130);
pub(crate) const RED: Color = Color::Rgb(240, 110, 100);
const VIOLET: Color = Color::Rgb(175, 135, 255);
const TEAL: Color = Color::Rgb(72, 180, 170);

pub(crate) fn style(color: Color) -> Style {
    Style::new().fg(color)
}

/// Text from models and tools must not drive the terminal.
pub(crate) fn clean(text: &str) -> String {
    text.replace('\t', "    ").chars().filter(|&c| c == '\n' || !c.is_control()).collect()
}

/// Breaks text into rows of at most `width` columns, at spaces where possible.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(2);
    let mut rows = Vec::new();
    for line in clean(text).split('\n') {
        let mut row = String::new();
        let mut used = 0;
        for c in line.chars() {
            let w = c.width().unwrap_or(0);
            if used + w > width {
                let carried = match row.rfind(' ') {
                    Some(at) if c != ' ' && at > width / 3 => row.split_off(at + 1),
                    _ => String::new(),
                };
                rows.push(std::mem::replace(&mut row, carried));
                used = row.chars().map(|c| c.width().unwrap_or(0)).sum();
                if c == ' ' && row.is_empty() {
                    continue;
                }
            }
            row.push(c);
            used += w;
        }
        rows.push(row);
    }
    rows
}

fn block(lines: &mut Vec<Line<'static>>, mark: &str, text: &str, color: Style, width: usize) {
    let indent = Span::raw(mark).width() + 1;
    for (i, row) in wrap(text, width.saturating_sub(indent)).into_iter().enumerate() {
        let head = if i == 0 { format!("{mark} ") } else { " ".repeat(indent) };
        lines.push(Line::from(vec![Span::styled(head, color), Span::styled(row, color)]));
    }
}

fn transcript(app: &App, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for entry in &app.entries {
        match entry {
            Entry::User(t) => {
                let mut rows = wrap(t, width.saturating_sub(2));
                if rows.len() > 10 {
                    let more = rows.len() - 6;
                    rows.truncate(6);
                    rows.push(format!("… +{more} lines"));
                }
                for (i, row) in rows.into_iter().enumerate() {
                    let mark = if i == 0 { "> " } else { "  " };
                    let fill = width.saturating_sub(Span::raw(row.as_str()).width() + 2);
                    lines.push(Line::styled(
                        format!("{mark}{row}{}", " ".repeat(fill)),
                        Style::new().fg(Color::Rgb(220, 224, 232)).bg(SAID),
                    ));
                }
            }
            Entry::Assistant(t) => {
                for (i, row) in markdown::render(t.trim_end(), width.saturating_sub(2)).into_iter().enumerate() {
                    let mark = if i == 0 { "⏺ " } else { "  " };
                    lines.push(markdown::line(Span::styled(mark, style(ACCENT)), row));
                }
            }
            Entry::Thinking(t) => {
                let rows = wrap(t.trim(), width.saturating_sub(2));
                // Only where the thought has got to.
                for row in &rows[rows.len().saturating_sub(3)..] {
                    lines.push(Line::styled(format!("  {row}"), style(MUTED).add_modifier(Modifier::ITALIC)));
                }
            }
            Entry::Tool { title, ok, output, diff, .. } => {
                let color = match ok {
                    None => SOFT,
                    Some(true) => GREEN,
                    Some(false) => RED,
                };
                for (i, row) in wrap(title, width.saturating_sub(2)).into_iter().take(3).enumerate() {
                    let mark = if i == 0 { "⏺ " } else { "  " };
                    lines.push(Line::from(vec![
                        Span::styled(mark, style(color)),
                        Span::styled(row, Style::new().add_modifier(Modifier::BOLD)),
                    ]));
                }
                if !diff.is_empty() {
                    let count = |mark| diff.iter().filter(|l| l.starts_with(mark)).count();
                    lines.push(Line::styled(format!("     +{} −{}", count('+'), count('-')), style(MUTED)));
                }
                for change in diff.iter().take(SHOWN_CHANGES) {
                    lines.push(changed_line(change, width.saturating_sub(5), "     "));
                }
                if diff.len() > SHOWN_CHANGES {
                    lines.push(Line::styled(format!("     … {} more lines", diff.len() - SHOWN_CHANGES), style(MUTED)));
                }
                let rows: Vec<String> = wrap(output.trim_end(), width.saturating_sub(5))
                    .into_iter()
                    .filter(|r| !r.is_empty())
                    .collect();
                let shown = if *ok == Some(false) { 8 } else { 4 };
                for (i, row) in rows.iter().take(shown).enumerate() {
                    let mark = if i == 0 { "  ⎿  " } else { "     " };
                    lines.push(Line::styled(format!("{mark}{row}"), style(MUTED)));
                }
                if rows.len() > shown {
                    lines.push(Line::styled(format!("     … +{} lines", rows.len() - shown), style(MUTED)));
                }
            }
            Entry::Notice(t) => block(&mut lines, "  ⎿", t, style(MUTED), width),
            Entry::Info(t) => block(&mut lines, "●", t, style(SOFT), width),
            Entry::Error(t) => block(&mut lines, "✗", t, style(RED), width),
        }
        lines.push(Line::default());
    }
    lines
}

/// Where the emblem lives: the top left corner.
fn emblem(area: Rect) -> Option<Rect> {
    (area.width >= 60 && area.height >= 22).then(|| Rect::new(area.x + 1, area.y, EMBLEM.0, EMBLEM.1))
}

const EMBLEM: (u16, u16) = (13, 5);

#[derive(Clone, Copy)]
enum Mood {
    Idle,
    Working,
    Waiting,
}

fn mood(app: &App) -> Mood {
    if !app.asks.is_empty() || !app.questions.is_empty() || app.mode != Mode::Chat && !app.working {
        Mood::Waiting
    } else if app.busy() {
        Mood::Working
    } else {
        Mood::Idle
    }
}

const MOTTO: &str = "your coding agent, on your terms";

/// Rows of the welcome around the emblem: the gap, the name, the motto and the tips.
const AROUND: u16 = 11;
/// The smallest and the largest emblem of the welcome.
const SMALL: u16 = 6;
const LARGE: u16 = 10;

/// Where the emblem, the name and the motto row go on the welcome; the entrance uses the same
/// places, so that the screen does not jump when it ends. `taken` rows at the top have notices.
fn welcome_places(area: Rect, taken: u16) -> (Option<Rect>, Rect, u16) {
    let room = area.height.saturating_sub(taken);
    let tall = room.saturating_sub(AROUND).min(LARGE);
    let big = area.width >= 60 && tall >= SMALL;
    let word_width = area.width.saturating_sub(4).min(52);
    let height = if big { tall + AROUND } else { AROUND };
    // In the middle, moved down only as far as the notices ask.
    let spare = area.height.saturating_sub(height);
    let top = area.y + (spare / 2).max(taken.min(spare));
    let mark = big.then(|| Rect::new(area.x + (area.width - 30) / 2, top, 30, tall));
    let y = if big { top + tall + 1 } else { top };
    let word = Rect::new(area.x + (area.width - word_width) / 2, y, word_width, 3).intersection(area);
    (mark, word, y + 4)
}

/// The rows of the header with its rule, and of its menu, beside what is `left` of them.
fn top_rows(app: &App, area: Rect, left: u16) -> (u16, u16, u16) {
    let title = if area.height >= 16 { 4 } else { 2 };
    let chips = dock::menu_height(app, area.width.saturating_sub(left)).min(area.height / 4);
    let tall = emblem(area).map_or(0, |c| c.height).max(title + chips);
    (title, chips, tall + u16::from(area.height >= 24))
}

/// One centred row, if it is inside `area`.
fn centred(frame: &mut Frame, area: Rect, y: u16, line: Line<'static>) {
    frame.render_widget(Paragraph::new(line).centered(), Rect::new(area.x, y, area.width, 1).intersection(area));
}

fn motto() -> Line<'static> {
    Line::styled(MOTTO, style(MUTED).add_modifier(Modifier::ITALIC))
}

/// Full screen: the emblem appears, glyphs fly in to form the name, then a line and the motto.
fn entrance(frame: &mut Frame, app: &App, elapsed: Duration) {
    let area = frame.area();
    // The room the conversation will have: under the header, over the input and the keys.
    let (_, _, head) = top_rows(app, Rect { height: area.height.saturating_sub(1), ..area }, 1);
    let room = Rect { y: area.y + head, height: area.height.saturating_sub(head + 6), ..area };
    let (mark, word, under) = welcome_places(if room.height >= AROUND { room } else { area }, 0);
    let seconds = elapsed.as_secs_f32();
    if let Some(mark) = mark {
        // It rises a little while it brightens.
        let t = (seconds / 0.8).min(1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        let level = |to: f32| (14.0 + (to - 14.0) * ease) as u8;
        let color = if t < 1.0 { Color::Rgb(level(245.0), level(247.0), level(250.0)) } else { logo::INK };
        let rect = Rect { y: mark.y + ((1.0 - ease) * 3.0).round() as u16, ..mark };
        logo::render(frame.buffer_mut(), Art::Mark, rect.intersection(area), color);
    }
    logo::assemble(frame.buffer_mut(), Art::Word, word, seconds - 0.4, ACCENT);
    let grown = ((seconds - 2.0) / 0.4).clamp(0.0, 1.0);
    if grown > 0.0 {
        let line = "━".repeat((24.0 * grown) as usize);
        centred(frame, area, under.saturating_sub(1), Line::styled(line, style(ACCENT)));
    }
    if seconds > 2.3 {
        centred(frame, area, under, motto());
    }
}

/// What an empty conversation shows: the emblem, the name and what to try.
fn greeting(frame: &mut Frame, area: Rect, taken: u16) {
    const TIPS: [(&str, &str); 4] = [
        ("Ask", "explain this project · fix the failing test · add a feature"),
        ("/", "every command, with completion"),
        ("⇧Tab", "ask → accept edits → plan → auto"),
        ("F2", "panels: tokens, tasks, swarm, privacy, models…"),
    ];
    let mut y = area.y + area.height.saturating_sub(TIPS.len() as u16) / 2;
    if area.width >= 40 && area.height >= 12 {
        let (mark, word, under) = welcome_places(area, taken);
        if let Some(mark) = mark {
            logo::render(frame.buffer_mut(), Art::Mark, mark, logo::INK);
        }
        logo::render(frame.buffer_mut(), Art::Word, word, logo::INK);
        centred(frame, area, under, motto());
        y = under + 2;
    }
    let widest = TIPS.iter().map(|t| t.1.chars().count()).max().unwrap_or(0) as u16 + 8;
    let left = area.x + area.width.saturating_sub(widest) / 2;
    for (key, what) in TIPS {
        let line = Line::from(vec![
            Span::styled(format!("{key:>5}  "), style(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(what, style(MUTED)),
        ]);
        frame.render_widget(Paragraph::new(line), Rect::new(left, y, widest, 1).intersection(area));
        y += 1;
    }
}

/// The rows beside the emblem: the name, who answers, and where.
fn header(frame: &mut Frame, app: &App, area: Rect) {
    let (word, color) = match mood(app) {
        Mood::Idle => ("● ready", GREEN),
        Mood::Working => ("● working", SOFT),
        Mood::Waiting => ("● your turn", ACCENT),
    };
    let bold = |color| style(color).add_modifier(Modifier::BOLD);
    let first = Line::from(vec![
        Span::styled("S T A B ", bold(logo::INK)),
        Span::styled("I A", bold(logo::INK)),
        Span::styled(format!("    {} · {}", app.provider_name, app.model), style(SOFT)),
    ]);
    let chip = word.chars().count() as u16;
    let room = Rect { width: area.width.saturating_sub(chip + 2), ..area };
    let version = concat!("v", env!("CARGO_PKG_VERSION"), "  ·");
    let second = Line::from(vec![
        Span::styled(version, style(MUTED)),
        Span::styled(
            where_and_help(&app.policy.root().display().to_string(), usize::from(room.width).saturating_sub(version.len())),
            style(MUTED),
        ),
    ]);
    // A row of air above, when there is height for it.
    let air = u16::from(area.height >= 4);
    let lines = Rect { y: room.y + air, height: room.height.saturating_sub(air).min(2), ..room };
    frame.render_widget(Paragraph::new(vec![first, second]), lines);
    if area.width > 40 && lines.height > 0 {
        let at = Rect::new(area.right() - chip - 1, lines.y, chip, 1);
        frame.render_widget(Paragraph::new(Span::styled(word, style(color))), at);
    }
}

/// The open conversations, when there is more than one.
fn tab_bar(frame: &mut Frame, app: &mut App, area: Rect) {
    let mut spans = vec![Span::raw(" ")];
    let mut hits = Vec::new();
    let mut x = area.x + 1;
    for (i, chat) in app.chats.iter().enumerate() {
        let state = if app.asks.iter().any(|a| a.chat == chat.id) {
            "?"
        } else if chat.cancel.is_some() {
            "✻"
        } else {
            "·"
        };
        let title = if chat.title.is_empty() { &chat.model } else { &chat.title };
        let title: String = clean(title).chars().take(18).collect();
        let look = if i == app.active {
            Style::new().fg(Color::Black).bg(chat.color.map_or(ACCENT, tint)).add_modifier(Modifier::BOLD)
        } else {
            style(chat.color.map_or(SOFT, tint))
        };
        let label = format!(" {} {state} {title} ", i + 1);
        let width = Span::raw(label.as_str()).width() as u16;
        hits.push((Rect::new(x, area.y, width, 1).intersection(area), Action::Chat(i)));
        x += width + 1;
        spans.push(Span::styled(label, look));
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(" + F9 ", style(MUTED)));
    hits.push((Rect::new(x, area.y, 6, 1).intersection(area), Action::Key(9)));
    app.hits.extend(hits);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The colours `/color` offers, in its order.
fn tint(at: usize) -> Color {
    [ACCENT, Color::Blue, GREEN, Color::Red, Color::Magenta, Color::Cyan, Color::White][at % 7]
}

/// The function keys, which can also be clicked.
fn keys_bar(frame: &mut Frame, app: &mut App, area: Rect) {
    const KEYS: [(u8, &str); 10] = [
        (1, "Help"), (2, "Dock"), (3, "Agent"), (4, "Perms"), (5, "Panel"),
        (6, "Tab"), (7, "Tasks"), (8, "Models"), (9, "New"), (10, "Mode"),
    ];
    let guards = [
        ("S-F8 Privacy", app.shield.enabled(), Action::Privacy),
        ("S-F9 Squeeze", app.squeezer.config().enabled, Action::Compression),
    ];
    let mut x = area.x;
    let mut put = |frame: &mut Frame, app: &mut App, key: &str, label: &str, look: Style, action: Action| {
        let width = (key.len() + label.len() + 2) as u16;
        if x + width > area.right() {
            return;
        }
        let rect = Rect::new(x, area.y, width, 1);
        let line = Line::from(vec![
            Span::styled(key.to_string(), style(logo::INK).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {label} "), look),
        ]);
        frame.render_widget(Paragraph::new(line), rect);
        app.hits.push((rect, action));
        x += width;
    };
    for (n, label) in KEYS {
        let look = style(MUTED);
        put(frame, app, &format!("F{n}"), label, look, Action::Key(n));
    }
    for (label, on, action) in guards {
        let (key, name) = label.split_once(' ').unwrap_or((label, ""));
        let look = if on { Style::new().fg(Color::Black).bg(GREEN) } else { style(MUTED) };
        put(frame, app, key, name, look, action);
    }
    put(frame, app, "F12", "Export", style(MUTED), Action::Key(12));
}

fn footer(frame: &mut Frame, app: &App, area: Rect) {
    let (mode, color) = mode_line(app.policy.edits());
    let mut trust = match app.policy.trust() {
        TrustState::Trusted => String::new(),
        _ => "not trusted · ".to_string(),
    };
    // What is going on beside the conversation.
    let workers = app.jobs.running();
    if workers > 0 {
        trust.push_str(&format!("❋ {workers} working · "));
    }
    if app.remote.is_some() {
        trust.push_str("⇄ remote · ");
    }
    let muted = |text: String| Line::styled(text, style(MUTED));
    let right = match &app.settings.status_line {
        Some(template) if template.starts_with('!') => muted(format!("{trust}{} ", clean(&app.status_command.line()))),
        Some(template) => {
            let folder = app.root.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let text = template
                .replace("{model}", &app.model)
                .replace("{provider}", &app.provider_name)
                .replace("{folder}", &folder)
                .replace("{branch}", &branch(&app.root))
                .replace("{tokens}", &format!("{}↑ {}↓", app.tokens.0, app.tokens.1))
                .replace("{speed}", &rate(app.stats.speed));
            muted(format!("{trust}{} ", clean(&text)))
        }
        None => {
            let used = format!("{trust}↑ {} in · ↓ {} out · ", app.tokens.0, app.tokens.1);
            let speed = rate(app.stats.speed);
            let model = format!(" · {}", app.model);
            // The model gives way before the figures do: the header names it too.
            let taken = used.chars().count() + speed.chars().count() + model.chars().count() + 1;
            let fits = taken + short(mode).chars().count() + 3 <= usize::from(area.width);
            Line::from(vec![
                Span::styled(used, style(MUTED)),
                Span::styled(speed, style(ACCENT)),
                Span::styled(format!("{} ", if fits { model.as_str() } else { "" }), style(MUTED)),
            ])
        }
    };
    // On a narrow window the reminder of the key gives way to what is at the right.
    let mode = if mode.chars().count() + right.width() + 3 > usize::from(area.width) {
        short(mode)
    } else {
        mode
    };
    let [left, end] = Layout::horizontal([Constraint::Min(1), Constraint::Length(right.width() as u16)]).areas(area);
    frame.render_widget(Paragraph::new(Line::styled(format!("  {mode}"), style(color))), left);
    frame.render_widget(Paragraph::new(right).right_aligned(), end);
}

/// The mode line without its reminder of the key.
fn short(mode: &str) -> &str {
    mode.split(" (").next().and_then(|m| m.split(" · ").next()).unwrap_or(mode)
}

/// The folder and where help is, whole: hints are dropped, then the folder loses its beginning.
fn where_and_help(folder: &str, width: usize) -> String {
    let fits = |text: &str| text.chars().count() <= width;
    for hint in ["  ·  /help for commands  ·  ? for shortcuts", "  ·  /help for commands", "  ·  /help"] {
        let text = format!(" {folder}{hint}");
        if fits(&text) {
            return text;
        }
    }
    let keep = width.saturating_sub(" …  ·  /help".chars().count());
    let end: String = folder.chars().skip(folder.chars().count().saturating_sub(keep)).collect();
    format!(" …{end}  ·  /help")
}

/// What is said under the input for each mode, and its colour (also the input's border).
fn mode_line(mode: EditMode) -> (&'static str, Color) {
    match mode {
        EditMode::AlwaysAsk => ("? for shortcuts · shift+tab to cycle modes", MUTED),
        EditMode::AcceptEdits => ("⏵⏵ accept edits on (shift+tab to cycle)", VIOLET),
        EditMode::Plan => ("⏸ plan mode on (shift+tab to cycle)", TEAL),
        EditMode::Auto => ("⏵⏵ auto mode on (shift+tab to cycle)", ACCENT),
    }
}

/// The branch checked out, read from the repository without running git.
fn branch(root: &std::path::Path) -> String {
    root.ancestors()
        .find_map(|f| std::fs::read_to_string(f.join(".git").join("HEAD")).ok())
        .map(|head| head.trim().rsplit('/').next().unwrap_or_default().chars().take(30).collect())
        .unwrap_or_default()
}

fn working(app: &App) -> Line<'static> {
    if !app.asks.is_empty() || !app.questions.is_empty() {
        return Line::styled("✻ Waiting for your answer…", style(ACCENT));
    }
    if app.busy() {
        let star = ["·", "✢", "✳", "✶", "✻", "✽"];
        let beat = (app.started.elapsed().as_millis() / 120) as usize % star.len();
        let since = if app.cancel.is_some() {
            let speed = app.stats.speed.map_or_else(String::new, |_| format!("{} · ", rate(app.stats.speed)));
            format!("{}s · ↓ {} tokens · {speed}", app.turn.elapsed().as_secs(), app.tokens.1)
        } else {
            String::new()
        };
        return Line::from(vec![
            Span::styled(format!("{} Buzzing…", star[beat]), style(ACCENT)),
            Span::styled(format!(" ({since}esc to interrupt)"), style(MUTED)),
        ]);
    }
    if app.scroll > 0 {
        return Line::styled("↓ scrolled up — PageDown to return", style(MUTED));
    }
    Line::default()
}

/// Lines of a change shown in the conversation; the question before it shows all of them.
const SHOWN_CHANGES: usize = 30;

/// One line of a diff: removed in red, added in green, the rest dim.
fn changed_line(change: &str, width: usize, indent: &str) -> Line<'static> {
    let color = match change.chars().next() {
        Some('+') => GREEN,
        Some('-') => RED,
        _ => MUTED,
    };
    let row = wrap(change, width).swap_remove(0);
    Line::styled(format!("{indent}{row}"), style(color))
}

fn approval(frame: &mut Frame, app: &App, column: Rect, above: u16) {
    let Some(ask) = app.asks.front() else {
        return;
    };
    let width = column.width;
    let inside = usize::from(width.saturating_sub(4));
    let mut body: Vec<Line> = wrap(&ask.request.display, inside)
        .into_iter()
        .map(|r| Line::styled(format!(" {r}"), Style::new().add_modifier(Modifier::BOLD)))
        .collect();
    if let Some(command) = ask.request.subject.as_deref().filter(|s| *s != ask.request.display) {
        body.extend(wrap(command, inside).into_iter().map(|r| Line::raw(format!(" {r}"))));
    }
    let mut choices = vec![Line::raw(" Do you want to proceed?")];
    for (i, (label, _)) in ask.choices().into_iter().enumerate() {
        let (mark, look) = if i == ask.selected { ("❯", style(SOFT)) } else { (" ", Style::new()) };
        let label = clean(&label).replace('\n', " ");
        choices.push(Line::styled(format!(" {mark} {}. {label}", i + 1), look));
    }
    body.extend(ask.request.preview.iter().map(|change| changed_line(change, inside, " ")));
    let footer = choices.len() as u16;
    let height = (body.len() as u16 + footer + 3).min(above.max(footer + 4)).min(frame.area().height);
    let rect = Rect::new(column.x, above.saturating_sub(height), width, height);
    let frame_block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(ACCENT))
        .title(match app.chats.iter().position(|c| c.id == ask.chat) {
            Some(at) if app.chats.len() > 1 => format!(" Tab {}: allow {:?}? ", at + 1, ask.request.kind),
            _ => format!(" Allow {:?}? ", ask.request.kind),
        });
    let inner = frame_block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(frame_block, rect);
    let [top, _, bottom] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(footer)]).areas(inner);
    // The whole request can be read before answering.
    let most = (body.len() as u16).saturating_sub(top.height);
    frame.render_widget(Paragraph::new(body).scroll((ask.scroll.min(most), 0)), top);
    if most > 0 {
        let hint = Rect::new(rect.x + 2, rect.bottom() - 1, rect.width.saturating_sub(4), 1);
        frame.render_widget(Paragraph::new(" PageUp/PageDown to read it all ").style(style(RED)), hint);
    }
    frame.render_widget(Paragraph::new(choices), bottom);
}

/// A question of the agent, above the composer: choose, or write an answer.
fn question(frame: &mut Frame, app: &App, column: Rect, above: u16) {
    let Some(question) = app.question() else {
        return;
    };
    let inside = usize::from(column.width.saturating_sub(4));
    let body: Vec<Line> = wrap(&question.text, inside).into_iter().map(|r| Line::raw(format!(" {r}"))).collect();
    let mut choices: Vec<Line> = question
        .options
        .iter()
        .enumerate()
        .map(|(i, option)| {
            let (mark, look) = if i == question.selected { ("❯", style(SOFT)) } else { (" ", Style::new()) };
            Line::styled(format!(" {mark} {}. {}", i + 1, clean(option).replace('\n', " ")), look)
        })
        .collect();
    choices.push(Line::styled(" …or write your answer below · Esc to dismiss", style(MUTED)));
    let footer = choices.len() as u16;
    let height = (body.len() as u16 + footer + 3).min(above).max(5.min(above));
    let rect = Rect::new(column.x, above.saturating_sub(height), column.width, height);
    let outline = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(ACCENT))
        .title(" Stabia asks ");
    let inner = outline.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(outline, rect);
    let [top, _, bottom] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(footer)]).areas(inner);
    let most = (body.len() as u16).saturating_sub(top.height);
    frame.render_widget(Paragraph::new(body).scroll((most, 0)), top);
    frame.render_widget(Paragraph::new(choices), bottom);
}

fn menu(frame: &mut Frame, app: &App, column: Rect, above: u16) {
    let found = app.matches();
    if found.is_empty() {
        return;
    }
    let chosen = app.menu.min(found.len() - 1);
    let height = (found.len() as u16).min(8).min(above.saturating_sub(column.y));
    let first = chosen.saturating_sub(usize::from(height).saturating_sub(1));
    let rows: Vec<Line> = found
        .iter()
        .enumerate()
        .skip(first)
        .map(|(i, row)| {
            let look = if i == chosen { style(SOFT) } else { style(MUTED) };
            Line::styled(format!("  {}", row.shown), look)
        })
        .collect();
    let rect = Rect::new(column.x, above - height, column.width, height);
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(rows), rect);
}

fn composer(frame: &mut Frame, app: &App, area: Rect) {
    let title = match &app.mode {
        Mode::Chat => "",
        Mode::Pick(_) => " Free Router · choose a provider ",
        Mode::Field { left, .. } if left.is_empty() => " Free Router · key ",
        Mode::Field { .. } => " Free Router · setting ",
        Mode::Key(_) => " provider key ",
        Mode::UseRouter => " Use Free Router? · Enter or y: yes · n: no ",
    };
    let border = match (&app.mode, app.policy.edits()) {
        (Mode::Chat, EditMode::AlwaysAsk) => LINE,
        (Mode::Chat, mode) => mode_line(mode).1,
        _ => ACCENT,
    };
    let outline = Block::bordered().border_type(BorderType::Rounded).border_style(style(border)).title(title);
    let mut inner = outline.inner(area);
    frame.render_widget(outline, area);
    if inner.width < 6 || inner.height == 0 {
        return;
    }
    frame.render_widget(Paragraph::new(Line::styled(" ❯ ", style(ACCENT).add_modifier(Modifier::BOLD))), inner);
    inner.x += 3;
    inner.width -= 3;
    let width = usize::from(inner.width - 1);
    let hidden = |s: &str| "•".repeat(s.chars().count());
    let (before, all) = (&app.input.text[..app.input.cursor], app.input.text.as_str());
    let (before, all) = if app.mode.is_secret() {
        (hidden(before), hidden(all))
    } else {
        (before.to_string(), all.to_string())
    };
    // Rows are cut at the column, so that the cursor can be placed exactly.
    let cut = |text: &str| -> Vec<String> {
        let mut rows = vec![String::new()];
        let mut used = 0;
        for c in text.chars() {
            let w = c.width().unwrap_or(0);
            if c == '\n' || used + w > width {
                rows.push(String::new());
                used = 0;
            }
            if c != '\n' && !c.is_control() {
                rows.last_mut().expect("never empty").push(c);
                used += w;
            }
        }
        rows
    };
    let up_to = cut(&before);
    let row = up_to.len() - 1;
    let column: usize = up_to[row].chars().map(|c| c.width().unwrap_or(0)).sum();
    let first = row.saturating_sub(usize::from(inner.height) - 1);
    let shown: Vec<Line> = cut(&all).into_iter().skip(first).map(Line::from).collect();
    frame.render_widget(Paragraph::new(shown), inner);
    if app.input.text.is_empty() && app.mode == Mode::Chat {
        let hint = if app.busy() { "Add something while it works…" } else { "Ask Stabia anything…  / for commands" };
        frame.render_widget(Paragraph::new(Line::styled(hint, style(Color::Rgb(90, 100, 120)))), inner);
    }
    if app.asks.is_empty() {
        frame.set_cursor_position(Position::new(inner.x + column as u16, inner.y + (row - first) as u16));
    }
}

fn interface(frame: &mut Frame, app: &mut App) {
    let full = frame.area();
    app.hits.clear();
    // The bottom row is for the function keys.
    let area = Rect { height: full.height.saturating_sub(1), ..full };
    let empty = !app.dock_shown && app.entries.iter().all(|e| matches!(e, Entry::Info(_) | Entry::Notice(_)));
    // On the welcome the emblem is large in the middle, so the header goes without the small one.
    let corner = emblem(area).filter(|_| !empty);
    let left = corner.map_or(1, |c| c.width + 3);
    let beside = Rect { x: area.x + left, width: area.width.saturating_sub(left), ..area };
    let (title, chips, head) = top_rows(app, area, left);
    app.band = head;
    header(frame, app, Rect { height: title.min(area.height), ..beside });
    dock::menu(frame, app, Rect { y: beside.y + title, height: chips, ..beside }.intersection(area));
    if let Some(corner) = corner {
        logo::render(frame.buffer_mut(), Art::Mark, corner, logo::INK);
    }
    // A rule under the top, when there is room for it.
    if area.height >= 24 {
        let rule = "━".repeat(usize::from(area.width));
        let at = Rect::new(area.x, area.y + head - 1, area.width, 1);
        frame.render_widget(Paragraph::new(rule).style(style(LINE)), at);
    }
    let mut main = Rect { y: area.y + head, height: area.height.saturating_sub(head), ..area };
    if app.chats.len() > 1 {
        tab_bar(frame, app, Rect { height: main.height.min(1), ..main });
        main.y += 1;
        main.height = main.height.saturating_sub(1);
    }
    let typed = app.input.text.matches('\n').count() as u16
        + (app.input.text.len() as u16 / main.width.saturating_sub(6).max(1));
    let [middle, status, input, foot] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(typed.min(5) + 3),
        Constraint::Length(1),
    ])
    .areas(main);
    let lines = transcript(app, usize::from(middle.width));
    let most = lines.len().saturating_sub(usize::from(middle.height));
    app.scroll = app.scroll.min(most);
    // The greeting stays only while what is written above it leaves it room.
    let taken = lines.len();
    let high = if middle.width >= 40 && middle.height >= 12 { usize::from(AROUND) } else { 4 };
    let clear = taken + high <= usize::from(middle.height);
    let shown: Vec<Line> = lines.into_iter().skip(most - app.scroll).take(usize::from(middle.height)).collect();
    frame.render_widget(Paragraph::new(shown), middle);
    if empty && clear {
        greeting(frame, middle, taken as u16);
    }
    // An open panel takes the whole room of the conversation.
    if app.dock_shown {
        dock::draw(frame, app, middle);
    }

    frame.render_widget(Paragraph::new(working(app)), status);
    composer(frame, app, input);
    footer(frame, app, foot);
    thumbnails(frame, app, main, input.y);
    menu(frame, app, main, input.y);
    question(frame, app, main, input.y);
    keys_bar(frame, app, Rect::new(full.x, full.bottom().saturating_sub(1), full.width, 1).intersection(full));
    approval(frame, app, main, input.y);
}

/// The pictures the prompt names, small, above the line being written.
fn thumbnails(frame: &mut Frame, app: &App, main: Rect, above: u16) {
    thread_local! {
        static READ: std::cell::RefCell<std::collections::HashMap<std::path::PathBuf, Option<std::sync::Arc<image::RgbaImage>>>> = Default::default();
    }
    const TALL: u16 = 6;
    const WIDE: u16 = 18;
    if !app.input.text.contains('@') || above < main.y + TALL + 4 {
        return;
    }
    let named = stabia_core::llm::images::paths_named_in(&app.input.text, app.policy.root());
    let fit = usize::from(main.width / WIDE);
    for (i, path) in named.into_iter().take(fit).enumerate() {
        let picture = READ.with_borrow_mut(|read| {
            read.entry(path.clone()).or_insert_with(|| crate::picture::view(&path).and_then(|v| v.picture)).clone()
        });
        let Some(picture) = picture else { continue };
        let area = Rect::new(main.x + i as u16 * WIDE, above - TALL, WIDE - 1, TALL);
        frame.render_widget(ratatui::widgets::Clear, area);
        crate::picture::draw(frame.buffer_mut(), area, &picture);
    }
}

/// A file over everything, with its line numbers.
fn viewing(frame: &mut Frame, viewer: &crate::parity::Viewer) {
    use ratatui::widgets::{Block, BorderType, Clear};
    let area = frame.area();
    let rows = usize::from(area.height.saturating_sub(2));
    let width = usize::from(area.width.saturating_sub(2));
    let text: Vec<ratatui::text::Line> = viewer
        .lines
        .iter()
        .skip(viewer.scroll)
        .take(rows)
        .map(|l| ratatui::text::Line::from(l.chars().filter(|c| !c.is_control()).take(width).collect::<String>()))
        .collect();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", viewer.title))
        .title_bottom(" ↑↓ PgUp PgDn · Esc closes ");
    frame.render_widget(Clear, area);
    let inside = block.inner(area);
    frame.render_widget(Paragraph::new(text).block(block), area);
    if let Some(picture) = &viewer.picture {
        crate::picture::draw(frame.buffer_mut(), inside, picture);
    }
}

pub(crate) fn draw(frame: &mut Frame, app: &mut App) {
    let elapsed = app.intro.map(|t| t.elapsed()).filter(|e| *e < INTRO);
    match elapsed {
        Some(elapsed) => entrance(frame, app, elapsed),
        None => interface(frame, app),
    }
    if let Some(panel) = app.git.as_mut() {
        let area = frame.area();
        crate::git::draw(frame, panel, area);
    }
    if app.files.shown {
        let area = frame.area();
        crate::files::draw(frame, &mut app.files, area);
    }
    if let Some((panel, since)) = &app.config_panel {
        let rows = crate::config_panel::rows(app, panel.tab);
        crate::config_panel::draw(frame, panel, &rows, app.config_said(*since));
    }
    if let Some(viewer) = &app.viewer {
        viewing(frame, viewer);
    }
    if let Some(panel) = &app.router_panel {
        panel.draw(frame, &app.router);
    }
    if elapsed.is_none() {
        let theme = app.settings.theme.as_deref().unwrap_or("default");
    // The light theme has its own white backdrop.
    if theme != "light" {
        let band = if app.intro.is_some() { 0 } else { app.band };
        crate::paint::apply(frame.buffer_mut(), band);
    }
    crate::theme::apply(theme, frame.buffer_mut());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn text_is_wrapped_and_stripped_of_control_codes() {
        assert_eq!(super::wrap("one two three", 8), ["one two ", "three"]);
        assert_eq!(super::wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(super::wrap("a\u{1b}[31mb\r\nc", 20), ["a[31mb", "c"]);
    }
}
