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
            Entry::Info(t) => block(&mut lines, "●", t, style(SKY), width),
            Entry::Error(t) => block(&mut lines, "✗", t, style(RED), width),
        }
        lines.push(Line::default());
    }
    lines
}

/// Where the wasp lives once the entrance is over: the top left corner.
fn avatar(area: Rect) -> Option<Rect> {
    (area.width >= 60 && area.height >= 22).then(|| Rect::new(area.x, area.y, AVATAR.0, AVATAR.1))
}

const AVATAR: (u16, u16) = (16, 7);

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

/// Draws STABIA; returns the rows used.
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
                // White, a little softer at the bottom.
                if py * 2 >= height { [214, 222, 236] } else { [255, 255, 255] }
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

/// The colour at `t` of the way from blue, through sky, to yellow.
fn blend(t: f32) -> Color {
    const STOPS: [[f32; 3]; 3] = [[59.0, 130.0, 246.0], [125.0, 211.0, 252.0], [250.0, 204.0, 21.0]];
    let t = t.clamp(0.0, 1.0) * 2.0;
    let (a, b, t) = if t < 1.0 { (STOPS[0], STOPS[1], t) } else { (STOPS[1], STOPS[2], t - 1.0) };
    let mix = |i: usize| (a[i] + (b[i] - a[i]) * t) as u8;
    Color::Rgb(mix(0), mix(1), mix(2))
}

/// Paints what is already drawn in `area` with that run of colours.
fn gradient(buffer: &mut ratatui::buffer::Buffer, area: Rect) {
    for x in area.left()..area.right() {
        let color = blend(f32::from(x - area.x) / f32::from(area.width.max(2) - 1));
        for y in area.top()..area.bottom() {
            if let Some(cell) = buffer.cell_mut((x, y)) {
                cell.set_fg(color);
            }
        }
    }
}

/// What an empty conversation shows: the name and what to try.
fn greeting(frame: &mut Frame, area: Rect) {
    const TIPS: [(&str, &str); 4] = [
        ("Ask", "explain this project · fix the failing test · add a feature"),
        ("/", "every command, with completion"),
        ("⇧Tab", "ask → accept edits → plan → auto"),
        ("F2", "panels: tokens, tasks, swarm, privacy, models…"),
    ];
    let big = area.width >= 40 && area.height >= 12;
    let height = if big { 11 } else { TIPS.len() as u16 };
    let top = area.y + area.height.saturating_sub(height) / 2;
    let mut y = top;
    if big {
        y += name(frame, area, y) + 1;
        let line = Line::styled("your coding agent, on your terms", style(MUTED).add_modifier(Modifier::ITALIC));
        frame.render_widget(Paragraph::new(line).centered(), Rect::new(area.x, y, area.width, 1).intersection(area));
        y += 2;
    }
    let widest = TIPS.iter().map(|t| t.1.chars().count()).max().unwrap_or(0) as u16 + 8;
    let left = area.x + area.width.saturating_sub(widest) / 2;
    for (key, what) in TIPS {
        let line = Line::from(vec![
            Span::styled(format!("{key:>5}  "), style(YELLOW).add_modifier(Modifier::BOLD)),
            Span::styled(what, style(MUTED)),
        ]);
        frame.render_widget(Paragraph::new(line), Rect::new(left, y, widest, 1).intersection(area));
        y += 1;
    }
}

/// The two lines beside the wasp: who answers, and where.
fn header(frame: &mut Frame, app: &App, area: Rect) {
    let outline = Block::bordered().border_type(BorderType::Rounded);
    let framed = area.height >= 4;
    let inner = if framed { outline.inner(area) } else { area };
    if framed {
        frame.render_widget(outline, area);
        gradient(frame.buffer_mut(), area);
    }
    let white = Style::new().fg(Color::White).add_modifier(Modifier::BOLD);
    let (word, color) = match mood(app) {
        Mood::Idle => (" ready ", GREEN),
        Mood::Working => (" working ", SKY),
        Mood::Waiting => (" your turn ", YELLOW),
    };
    let first = Line::from(vec![
        Span::styled(" ✻ STABIA", white),
        Span::styled("  IA AGENT", white),
        Span::styled(format!("   {} · {}", app.provider_name, app.model), style(SKY)),
    ]);
    let room = Rect { width: inner.width.saturating_sub(word.len() as u16 + 1), ..inner };
    let version = concat!(" v", env!("CARGO_PKG_VERSION"), "  ");
    let second = Line::from(vec![
        Span::styled(version, style(YELLOW)),
        Span::styled(
            where_and_help(&app.policy.root().display().to_string(), usize::from(room.width).saturating_sub(version.len())),
            style(MUTED),
        ),
    ]);
    frame.render_widget(Paragraph::new(vec![first, second]), room);
    if inner.width > 40 && inner.height > 0 {
        let chip = Rect::new(inner.right() - word.len() as u16 - 1, inner.y, word.len() as u16, 1);
        frame.render_widget(Paragraph::new(Span::styled(word, Style::new().fg(Color::Black).bg(color))), chip);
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
        let look = Style::new().fg(Color::Rgb(170, 182, 204));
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
        Some(template) if template.starts_with('!') => format!("{trust}{} ", clean(&app.status_command.line())),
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
    // On a narrow window the reminder of the key gives way to what is at the right.
    let mode = if mode.chars().count() + right.chars().count() + 3 > usize::from(area.width) {
        mode.split(" (").next().and_then(|m| m.split(" · ").next()).unwrap_or(mode)
    } else {
        mode
    };
    let [left, end] = Layout::horizontal([Constraint::Min(1), Constraint::Length(right.chars().count() as u16)]).areas(area);
    frame.render_widget(Paragraph::new(Line::styled(format!("  {mode}"), style(color))), left);
    frame.render_widget(Paragraph::new(Line::styled(right, style(MUTED))).right_aligned(), end);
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
        let (mark, look) = if i == ask.selected { ("❯", style(SKY)) } else { (" ", Style::new()) };
        let label = clean(&label).replace('\n', " ");
        choices.push(Line::styled(format!(" {mark} {}. {label}", i + 1), look));
    }
    body.extend(ask.request.preview.iter().map(|change| changed_line(change, inside, " ")));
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
        .map(|(i, row)| {
            let look = if i == chosen { style(SKY) } else { style(MUTED) };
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
    frame.render_widget(Paragraph::new(Line::styled(" ❯ ", style(YELLOW).add_modifier(Modifier::BOLD))), inner);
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

fn interface(frame: &mut Frame, app: &mut App, with_avatar: bool) {
    let full = frame.area();
    app.hits.clear();
    // The bottom row is for the function keys.
    let area = Rect { height: full.height.saturating_sub(1), ..full };
    // The top: the wasp on the left, beside it the header and under that the menu of the panels.
    let corner = avatar(area);
    let left = corner.map_or(0, |c| c.width + 1);
    let beside = Rect { x: area.x + left, width: area.width - left, ..area };
    let title = if area.height >= 16 { 4 } else { 2 };
    let chips = dock::menu_height(app, beside.width).min(area.height / 4);
    // A row of air under the top, when there is room for it.
    let head = corner.map_or(0, |c| c.height).max(title + chips) + u16::from(area.height >= 24);
    header(frame, app, Rect { height: title.min(area.height), ..beside });
    dock::menu(frame, app, Rect { y: beside.y + title, height: chips, ..beside }.intersection(area));
    if let Some(corner) = corner.filter(|_| with_avatar) {
        wasp::render(frame.buffer_mut(), corner, wasp::HEAD, pose(app));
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
    let high = if middle.width >= 40 && middle.height >= 12 { 11 } else { 4 };
    let clear = lines.len() <= usize::from(middle.height.saturating_sub(high) / 2);
    let shown: Vec<Line> = lines.into_iter().skip(most - app.scroll).take(usize::from(middle.height)).collect();
    frame.render_widget(Paragraph::new(shown), middle);
    if clear && app.entries.iter().all(|e| matches!(e, Entry::Info(_) | Entry::Notice(_))) && !app.dock_shown {
        greeting(frame, middle);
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
        Some(elapsed) if elapsed < FLY => entrance(frame, app, elapsed),
        Some(elapsed) => {
            interface(frame, app, false);
            shrink(frame, app, elapsed);
        }
        None => interface(frame, app, true),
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
        crate::theme::apply(app.settings.theme.as_deref().unwrap_or("default"), frame.buffer_mut());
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
