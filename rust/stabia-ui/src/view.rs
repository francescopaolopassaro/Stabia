//! Drawing: the entrance, the header with the wasp, the transcript, the input and approvals.

use std::time::Duration;

use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;
use unicode_width::UnicodeWidthChar;

use stabia_core::permissions::{EditMode, TrustState};

use crate::app::{Action, App, Entry, Mode};
use crate::dock;
use crate::markdown;
use crate::wasp::{self, Mood, Pose};

const FLY: Duration = Duration::from_millis(2200);
const SHRINK: Duration = Duration::from_millis(800);
pub(crate) const INTRO: Duration = Duration::from_millis(3000);

pub(crate) const YELLOW: Color = Color::Rgb(250, 204, 21);
pub(crate) const BLUE: Color = Color::Rgb(59, 130, 246);
pub(crate) const SKY: Color = Color::Rgb(96, 165, 250);
pub(crate) const MUTED: Color = Color::Rgb(120, 132, 156);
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

fn welcome(app: &App, width: usize) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(2).min(70);
    if inner < 24 {
        return vec![Line::styled("✻ STABIA · IA AGENT", style(YELLOW))];
    }
    let row = |spans: Vec<Span<'static>>| {
        let used: usize = spans.iter().map(|s| s.width()).sum();
        let mut all = vec![Span::styled("│ ", style(BLUE))];
        all.extend(spans);
        all.push(Span::styled(format!("{}│", " ".repeat(inner.saturating_sub(used + 1))), style(BLUE)));
        Line::from(all)
    };
    let cut = |text: String| wrap(&text, inner - 3).swap_remove(0);
    let bold = Modifier::BOLD;
    vec![
        Line::styled(format!("╭{}╮", "─".repeat(inner)), style(BLUE)),
        row(vec![
            Span::styled("✻ ", style(YELLOW)),
            Span::styled("STAB", style(SKY).add_modifier(bold)),
            Span::styled("IA", style(YELLOW).add_modifier(bold)),
            Span::styled("  IA AGENT", style(YELLOW)),
        ]),
        row(vec![]),
        row(vec![Span::styled(cut("/help for commands · ? for shortcuts".into()), style(MUTED))]),
        row(vec![Span::styled(cut(format!("cwd: {}", app.policy.root().display())), style(MUTED))]),
        row(vec![Span::styled(cut(format!("{} · {}", app.provider_name, app.model)), style(MUTED))]),
        Line::styled(format!("╰{}╯", "─".repeat(inner)), style(BLUE)),
    ]
}

fn transcript(app: &App, width: usize) -> Vec<Line<'static>> {
    let mut lines = welcome(app, width);
    lines.push(Line::default());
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
                        Style::new().fg(Color::Rgb(220, 224, 232)).bg(Color::Rgb(45, 50, 62)),
                    ));
                }
            }
            Entry::Assistant(t) => {
                for (i, row) in markdown::render(t.trim_end(), width.saturating_sub(2)).into_iter().enumerate() {
                    let mark = if i == 0 { "⏺ " } else { "  " };
                    lines.push(markdown::line(Span::styled(mark, style(YELLOW)), row));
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
                    None => SKY,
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
                for change in diff.iter().take(12) {
                    let (mark, text) = change.split_at(1);
                    let color = if mark == "+" { GREEN } else { RED };
                    let row = wrap(text, width.saturating_sub(7)).swap_remove(0);
                    lines.push(Line::styled(format!("     {mark} {row}"), style(color)));
                }
                if diff.len() > 12 {
                    lines.push(Line::styled(format!("     … +{} changed lines", diff.len() - 12), style(MUTED)));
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
            Entry::Info(t) => block(&mut lines, "●", t, style(SKY), width),
            Entry::Error(t) => block(&mut lines, "✗", t, style(RED), width),
        }
        lines.push(Line::default());
    }
    lines
}

/// Where the wasp lives once the entrance is over.
fn avatar(area: Rect) -> Option<Rect> {
    let (width, height) = if area.width >= 80 && area.height >= 28 {
        (24, 11)
    } else if area.width >= 50 && area.height >= 18 {
        (16, 7)
    } else {
        return None;
    };
    Some(Rect::new(area.right() - width - 1, area.y, width, height))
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

fn pose(app: &App) -> Pose {
    Pose { time: app.started.elapsed().as_secs_f32(), mood: mood(app) }
}

/// 5 x 5 letters of the name.
const LETTERS: [[u8; 5]; 6] = [
    [0b01111, 0b10000, 0b01110, 0b00001, 0b11110], // S
    [0b11111, 0b00100, 0b00100, 0b00100, 0b00100], // T
    [0b01110, 0b10001, 0b11111, 0b10001, 0b10001], // A
    [0b11110, 0b10001, 0b11110, 0b10001, 0b11110], // B
    [0b11111, 0b00100, 0b00100, 0b00100, 0b11111], // I
    [0b01110, 0b10001, 0b11111, 0b10001, 0b10001], // A
];

/// Draws STABIA with "IA" lit; returns the rows used.
fn name(frame: &mut Frame, area: Rect, y: u16) -> u16 {
    let scale: u16 = if area.width >= 76 && area.height >= 36 { 2 } else { 1 };
    let width = 35 * scale;
    if area.width < width {
        frame.render_widget(Paragraph::new("STABIA").style(style(YELLOW)).centered(), Rect::new(area.x, y, area.width, 1));
        return 1;
    }
    let left = area.x + (area.width - width) / 2;
    let height = 5 * scale;
    let lit = |x: u16, py: u16| {
        let (letter, column, row) = (x / (6 * scale), (x % (6 * scale)) / scale, py / scale);
        (py < height && column < 5 && LETTERS[usize::from(letter)][usize::from(row)] & (0b10000 >> column) != 0)
            .then(|| {
                // Lighter at the top, deeper at the bottom.
                let low = py * 2 >= height;
                match (letter >= 4, low) {
                    (true, false) => [254, 240, 138],
                    (true, true) => [250, 204, 21],
                    (false, false) => [96, 165, 250],
                    (false, true) => [37, 99, 235],
                }
            })
    };
    let rows = height.div_ceil(2);
    for row in 0..rows {
        for x in 0..width {
            if y + row < area.bottom() {
                wasp::put_pixels(frame.buffer_mut(), left + x, y + row, lit(x, row * 2), lit(x, row * 2 + 1));
            }
        }
    }
    rows
}

/// Full screen: the wasp flies in, then the name appears.
fn entrance(frame: &mut Frame, app: &App, elapsed: Duration) {
    let area = frame.area();
    let title = if area.height >= 36 && area.width >= 76 { 8 } else { 5 };
    let stage = Rect::new(area.x, area.y, area.width, area.height.saturating_sub(title));
    let t = (elapsed.as_secs_f32() / 1.4).min(1.0);
    let ease = 1.0 - (1.0 - t).powi(3);
    // From the left edge to the middle, bobbing less and less.
    let away = ((1.0 - ease) * f32::from(area.width) * 0.6) as u16;
    let bob = ((elapsed.as_secs_f32() * 14.0).sin() * (1.0 - ease) * 3.0).round() as i32;
    let mut at = stage;
    at.width = stage.width.saturating_sub(away);
    at.y = (i32::from(stage.y) + bob).max(0) as u16;
    at = at.intersection(area);
    wasp::render(frame.buffer_mut(), at, wasp::WHOLE, Pose { mood: Mood::Idle, ..pose(app) });
    if elapsed > Duration::from_millis(900) {
        let y = stage.bottom();
        let rows = name(frame, area, y);
        let under = Rect::new(area.x, y + rows + 1, area.width, 1).intersection(area);
        let payoff = Line::from(vec![
            Span::styled("━━━━━━  ", style(BLUE)),
            Span::styled("I A   A G E N T", style(YELLOW).add_modifier(Modifier::BOLD)),
            Span::styled("  ━━━━━━", style(BLUE)),
        ]);
        frame.render_widget(Paragraph::new(payoff).centered(), under);
    }
}

fn between(from: Rect, to: Rect, t: f32) -> Rect {
    let part = |a: u16, b: u16| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u16;
    Rect::new(part(from.x, to.x), part(from.y, to.y), part(from.width, to.width), part(from.height, to.height))
}

/// The wasp on its way to the corner, over the interface.
fn shrink(frame: &mut Frame, app: &App, elapsed: Duration) {
    let area = frame.area();
    let Some(corner) = avatar(area) else {
        return;
    };
    let t = ((elapsed - FLY).as_secs_f32() / SHRINK.as_secs_f32()).min(1.0);
    let t = t * t * (3.0 - 2.0 * t);
    let start = Rect::new(area.x, area.y, area.width, area.height.saturating_sub(5));
    let view = std::array::from_fn(|i| wasp::WHOLE[i] + (wasp::HEAD[i] - wasp::WHOLE[i]) * t);
    let rect = between(start, corner, t).intersection(area);
    wasp::render(frame.buffer_mut(), rect, view, Pose { mood: Mood::Idle, ..pose(app) });
}

const DOCK_WIDTH: u16 = 40;

/// The narrow window's title beside the wasp.
fn header(frame: &mut Frame, app: &App, area: Rect) {
    let brand = Line::from(vec![
        Span::styled("STAB", style(SKY).add_modifier(Modifier::BOLD)),
        Span::styled("IA", style(YELLOW).add_modifier(Modifier::BOLD)),
        Span::styled("  IA AGENT", style(YELLOW)),
    ]);
    let lines = vec![brand, Line::styled(format!("{} · {}", app.provider_name, app.model), style(MUTED))];
    frame.render_widget(Paragraph::new(lines), area);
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
            Style::new().fg(Color::Black).bg(chat.color.map_or(YELLOW, tint)).add_modifier(Modifier::BOLD)
        } else {
            style(chat.color.map_or(SKY, tint))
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
    [YELLOW, Color::Blue, GREEN, Color::Red, Color::Magenta, Color::Cyan, Color::White][at % 7]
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
            Span::styled(key.to_string(), style(YELLOW).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {label} "), look),
        ]);
        frame.render_widget(Paragraph::new(line), rect);
        app.hits.push((rect, action));
        x += width;
    };
    for (n, label) in KEYS {
        let look = Style::new().fg(Color::White).bg(Color::Rgb(30, 58, 110));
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
    let right = match &app.settings.status_line {
        Some(template) => {
            let folder = app.root.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let text = template
                .replace("{model}", &app.model)
                .replace("{provider}", &app.provider_name)
                .replace("{folder}", &folder)
                .replace("{branch}", &branch(&app.root))
                .replace("{tokens}", &format!("{}↑ {}↓", app.tokens.0, app.tokens.1));
            format!("{trust}{} ", clean(&text))
        }
        None => format!("{trust}{}↑ {}↓ · {} ", app.tokens.0, app.tokens.1, app.model),
    };
    let [left, end] = Layout::horizontal([Constraint::Min(1), Constraint::Length(right.chars().count() as u16)]).areas(area);
    frame.render_widget(Paragraph::new(Line::styled(format!("  {mode}"), style(color))), left);
    frame.render_widget(Paragraph::new(Line::styled(right, style(MUTED))).right_aligned(), end);
}

/// What is said under the input for each mode, and its colour (also the input's border).
fn mode_line(mode: EditMode) -> (&'static str, Color) {
    match mode {
        EditMode::AlwaysAsk => ("? for shortcuts · shift+tab to cycle modes", MUTED),
        EditMode::AcceptEdits => ("⏵⏵ accept edits on (shift+tab to cycle)", VIOLET),
        EditMode::Plan => ("⏸ plan mode on (shift+tab to cycle)", TEAL),
        EditMode::Auto => ("⏵⏵ auto mode on (shift+tab to cycle)", YELLOW),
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
        return Line::styled("✻ Waiting for your answer…", style(YELLOW));
    }
    if app.busy() {
        let star = ["·", "✢", "✳", "✶", "✻", "✽"];
        let beat = (app.started.elapsed().as_millis() / 120) as usize % star.len();
        let since = if app.cancel.is_some() {
            format!("{}s · ↓ {} tokens · ", app.turn.elapsed().as_secs(), app.tokens.1)
        } else {
            String::new()
        };
        return Line::from(vec![
            Span::styled(format!("{} Buzzing…", star[beat]), style(YELLOW)),
            Span::styled(format!(" ({since}esc to interrupt)"), style(MUTED)),
        ]);
    }
    if app.scroll > 0 {
        return Line::styled("↓ scrolled up — PageDown to return", style(MUTED));
    }
    Line::default()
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
        let (mark, look) = if i == ask.selected { ("❯", style(SKY)) } else { (" ", Style::new()) };
        let label = clean(&label).replace('\n', " ");
        choices.push(Line::styled(format!(" {mark} {}. {label}", i + 1), look));
    }
    let footer = choices.len() as u16;
    let height = (body.len() as u16 + footer + 3).min(above.max(footer + 4)).min(frame.area().height);
    let rect = Rect::new(column.x, above.saturating_sub(height), width, height);
    let frame_block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(YELLOW))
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
            let (mark, look) = if i == question.selected { ("❯", style(SKY)) } else { (" ", Style::new()) };
            Line::styled(format!(" {mark} {}. {}", i + 1, clean(option).replace('\n', " ")), look)
        })
        .collect();
    choices.push(Line::styled(" …or write your answer below · Esc to dismiss", style(MUTED)));
    let footer = choices.len() as u16;
    let height = (body.len() as u16 + footer + 3).min(above).max(5.min(above));
    let rect = Rect::new(column.x, above.saturating_sub(height), column.width, height);
    let outline = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(YELLOW))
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
        .map(|(i, (name, what))| {
            let look = if i == chosen { style(SKY) } else { style(MUTED) };
            Line::styled(format!("  {name:<14} {what}"), look)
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
    };
    let border = match (&app.mode, app.policy.edits()) {
        (Mode::Chat, EditMode::AlwaysAsk) => MUTED,
        (Mode::Chat, mode) => mode_line(mode).1,
        _ => YELLOW,
    };
    let outline = Block::bordered().border_type(BorderType::Rounded).border_style(style(border)).title(title);
    let mut inner = outline.inner(area);
    frame.render_widget(outline, area);
    if inner.width < 6 || inner.height == 0 {
        return;
    }
    frame.render_widget(Paragraph::new(Line::styled(" > ", style(YELLOW))), inner);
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
    if app.asks.is_empty() {
        frame.set_cursor_position(Position::new(inner.x + column as u16, inner.y + (row - first) as u16));
    }
}

fn interface(frame: &mut Frame, app: &mut App, with_avatar: bool) {
    let full = frame.area();
    app.hits.clear();
    // The bottom row is for the function keys.
    let area = Rect { height: full.height.saturating_sub(1), ..full };
    let corner = avatar(area);
    // Wide: a column on the right, the wasp above the docks. Narrow: the wasp in a header.
    let side = app.dock_shown && area.width >= 110 && corner.is_some();
    let mut main = area;
    if app.chats.len() > 1 {
        let bar = Rect { height: 1, width: area.width.saturating_sub(corner.map_or(0, |c| c.width + 1)), ..area };
        tab_bar(frame, app, bar);
        main.y += 1;
        main.height = main.height.saturating_sub(1);
    }
    if side {
        main.width -= DOCK_WIDTH + 1;
        let column = Rect::new(main.right() + 1, area.y, DOCK_WIDTH, area.height);
        if app.chats.len() > 1 {
            let bar = Rect { width: main.width, height: 1, ..area };
            frame.render_widget(Clear, Rect { width: area.width - DOCK_WIDTH, ..bar });
            tab_bar(frame, app, bar);
        }
        let wasp_height = corner.map_or(0, |c| c.height);
        dock::draw(frame, app, Rect::new(column.x, column.y + wasp_height, column.width, column.height - wasp_height));
    }
    if let Some(corner) = corner {
        if with_avatar {
            wasp::render(frame.buffer_mut(), corner, wasp::HEAD, pose(app));
            let (word, color) = match mood(app) {
                Mood::Idle => (" ready ", GREEN),
                Mood::Working => (" working ", SKY),
                Mood::Waiting => (" your turn ", YELLOW),
            };
            let label = Rect::new(corner.x, corner.bottom().saturating_sub(1), corner.width, 1);
            frame.render_widget(Paragraph::new(Span::styled(word, Style::new().fg(Color::Black).bg(color))).centered(), label);
        }
    }
    let head = if side { 0 } else { corner.map_or(2, |c| c.height) };
    let typed = app.input.text.matches('\n').count() as u16
        + (app.input.text.len() as u16 / main.width.saturating_sub(6).max(1));
    let [top, middle, status, input, foot] = Layout::vertical([
        Constraint::Length(head),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(typed.min(5) + 3),
        Constraint::Length(1),
    ])
    .areas(main);
    if !side {
        let mut left = top;
        if let Some(corner) = corner {
            left.width = left.width.saturating_sub(corner.width + 2);
        }
        header(frame, app, left);
    }

    let lines = transcript(app, usize::from(middle.width));
    let most = lines.len().saturating_sub(usize::from(middle.height));
    app.scroll = app.scroll.min(most);
    let shown: Vec<Line> = lines.into_iter().skip(most - app.scroll).take(usize::from(middle.height)).collect();
    frame.render_widget(Paragraph::new(shown), middle);

    frame.render_widget(Paragraph::new(working(app)), status);
    composer(frame, app, input);
    footer(frame, app, foot);
    menu(frame, app, main, input.y);
    question(frame, app, main, input.y);
    keys_bar(frame, app, Rect::new(full.x, full.bottom().saturating_sub(1), full.width, 1).intersection(full));
    approval(frame, app, main, input.y);
}

pub(crate) fn draw(frame: &mut Frame, app: &mut App) {
    let elapsed = app.intro.map(|t| t.elapsed()).filter(|e| *e < INTRO);
    match elapsed {
        Some(elapsed) if elapsed < FLY => entrance(frame, app, elapsed),
        Some(elapsed) => {
            interface(frame, app, false);
            shrink(frame, app, elapsed);
        }
        None => interface(frame, app, true),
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
