//! How the git panel looks: the list on the left, what is chosen on the right.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;

use super::{Item, Page, Panel, Part, Pick, Resolving};
use crate::view::{style, LINE, GREEN, MUTED, RED, SOFT, ACCENT};

const LANES: [Color; 6] = [SOFT, GREEN, ACCENT, Color::Rgb(244, 114, 182), Color::Rgb(167, 139, 250), Color::Rgb(34, 211, 238)];

pub(crate) fn draw(frame: &mut Frame, panel: &mut Panel, area: Rect) {
    if area.height < 8 || area.width < 30 {
        return;
    }
    let status = &panel.status;
    let mut head = format!(" ⎇ {} ", if panel.repository { status.branch.as_str() } else { "no repository" });
    if status.ahead > 0 {
        head.push_str(&format!("↑{} ", status.ahead));
    }
    if status.behind > 0 {
        head.push_str(&format!("↓{} ", status.behind));
    }
    if let Some(doing) = status.doing {
        head.push_str(&format!("· {doing} in progress: C continue, X abort "));
    }
    let outline = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(LINE))
        .title(Line::styled(head, style(ACCENT)))
        .title_bottom(Line::styled(" tab page · f fetch · l pull · P push · g reload · esc close ", style(MUTED)).right_aligned());
    let inner = outline.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(outline, area);

    let keys = panel.page.keys();
    let key_rows = (Line::raw(keys).width() as u16).div_ceil(inner.width.max(1)).clamp(1, 3);
    let [tabs, body, foot, help] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(2), Constraint::Length(key_rows)]).areas(inner);

    panel.tabs.clear();
    let mut x = tabs.x;
    for (n, page) in Page::ALL.into_iter().enumerate() {
        let text = format!(" {} {} ", n + 1, page.name());
        let rect = Rect::new(x, tabs.y, text.len() as u16, 1).intersection(tabs);
        let look = if page == panel.page {
            Style::new().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            style(MUTED)
        };
        frame.render_widget(Paragraph::new(text).style(look), rect);
        panel.tabs.push((rect, page));
        x += rect.width + 1;
    }

    if let Some(open) = &panel.resolving {
        resolving(frame, open, body);
    } else {
        // Side by side where there is room, else one above the other.
        let [list, preview] = if body.width >= 90 {
            Layout::horizontal([Constraint::Percentage(if panel.page == Page::History { 60 } else { 42 }), Constraint::Fill(1)]).areas(body)
        } else {
            Layout::vertical([Constraint::Percentage(50), Constraint::Fill(1)]).areas(body)
        };
        rows(frame, panel, list);
        let edge = Block::new().borders(ratatui::widgets::Borders::LEFT).border_style(style(MUTED));
        let shown = edge.inner(preview);
        frame.render_widget(edge, preview);
        let lines: Vec<Line> = panel.preview.iter().skip(panel.scroll).take(usize::from(shown.height)).map(|l| diff_line(l)).collect();
        frame.render_widget(Paragraph::new(lines), shown);
    }

    let said = match (&panel.input, &panel.confirm, &panel.said) {
        (Some((ask, text)), _, _) => vec![
            Line::styled(format!(" {}:", ask.label()), style(MUTED)),
            Line::styled(format!(" ❯ {text}▏"), style(ACCENT)),
        ],
        (_, Some((question, _)), _) => vec![Line::styled(format!(" {question}"), style(RED)), Line::styled(" y yes · any other key no", style(ACCENT))],
        (_, _, Some((said, failed))) => said.lines().filter(|l| !l.trim().is_empty()).take(2).map(|l| Line::styled(format!(" {l}"), style(if *failed { RED } else { GREEN }))).collect(),
        _ => Vec::new(),
    };
    frame.render_widget(Paragraph::new(said), foot);
    frame.render_widget(Paragraph::new(keys).style(style(MUTED)).wrap(ratatui::widgets::Wrap { trim: true }), help);
}

fn rows(frame: &mut Frame, panel: &mut Panel, area: Rect) {
    let height = usize::from(area.height);
    // The chosen row stays in sight, with its heading when it is the first of its group.
    let first = (panel.selected + 1).saturating_sub(height);
    panel.list = (area, first);
    let graph_width = panel.rows.iter().map(|r| r.graph.len()).max().unwrap_or(0).min(usize::from(area.width) / 3);
    let lines: Vec<Line> = panel
        .rows
        .iter()
        .enumerate()
        .skip(first)
        .take(height)
        .map(|(i, row)| {
            let mut spans = vec![Span::raw(" ")];
            if graph_width > 0 {
                for n in 0..=graph_width {
                    let (shape, lane) = row.graph.get(n).copied().unwrap_or((' ', 0));
                    spans.push(Span::styled(shape.to_string(), style(LANES[lane % LANES.len()])));
                }
            }
            let look = match &row.item {
                Item::Head => style(ACCENT).add_modifier(Modifier::BOLD),
                Item::File(f) => match f.mark {
                    '!' | 'D' => style(RED),
                    '?' | 'A' => style(GREEN),
                    _ => Style::new(),
                },
                Item::Branch { current: true, .. } => style(GREEN),
                Item::Branch { remote: true, .. } => style(MUTED),
                _ => Style::new(),
            };
            spans.push(Span::styled(row.text.clone(), look));
            let line = Line::from(spans);
            if i == panel.selected && row.item != Item::Head {
                line.style(Style::new().add_modifier(Modifier::REVERSED))
            } else {
                line
            }
        })
        .collect();
    if lines.is_empty() {
        frame.render_widget(Paragraph::new(" nothing here").style(style(MUTED)), area);
    } else {
        frame.render_widget(Paragraph::new(lines), area);
    }
}

fn diff_line(line: &str) -> Line<'_> {
    let look = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") || line.starts_with("commit ") {
        style(ACCENT)
    } else if line.starts_with('+') {
        style(GREEN)
    } else if line.starts_with('-') {
        style(RED)
    } else if line.starts_with("@@") {
        style(SOFT)
    } else {
        Style::new()
    };
    Line::styled(format!(" {line}"), look)
}

fn resolving(frame: &mut Frame, open: &Resolving, area: Rect) {
    let mut lines = vec![Line::styled(format!(" {} · o ours · t theirs · b both · ↑↓ conflict · enter save · esc leave", open.path), style(ACCENT))];
    let mut chosen = 0;
    for (i, part) in open.parts.iter().enumerate() {
        match part {
            Part::Same(same) => {
                // Only the lines around a conflict.
                let n = same.len();
                for (at, line) in same.iter().enumerate() {
                    if (i > 0 && at < 2) || (i + 1 < open.parts.len() && at + 2 >= n) {
                        lines.push(Line::styled(format!("   {}", line.trim_end()), style(MUTED)));
                    }
                }
            }
            Part::Conflict { ours, theirs, pick } => {
                if i == open.at {
                    chosen = lines.len();
                }
                let mark = if i == open.at { "▶" } else { " " };
                let choice = match pick {
                    Some(Pick::Ours) => "ours",
                    Some(Pick::Theirs) => "theirs",
                    Some(Pick::Both) => "both",
                    None => "to choose",
                };
                lines.push(Line::styled(format!("{mark}━━ conflict: {choice}"), style(ACCENT)));
                for (side, colour, kept) in [(ours, GREEN, *pick != Some(Pick::Theirs)), (theirs, SOFT, *pick != Some(Pick::Ours))] {
                    for line in side {
                        let look = if kept { style(colour) } else { style(MUTED).add_modifier(Modifier::CROSSED_OUT) };
                        lines.push(Line::styled(format!(" │ {}", line.trim_end()), look));
                    }
                    lines.push(Line::styled(" ├──", style(MUTED)));
                }
                lines.pop();
            }
        }
    }
    let first = chosen.saturating_sub(3).min(lines.len().saturating_sub(usize::from(area.height)));
    frame.render_widget(Paragraph::new(lines.into_iter().skip(first).collect::<Vec<_>>()), area);
}
