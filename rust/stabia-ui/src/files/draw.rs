//! How the files panel looks.

use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use super::{Confirm, Files};
use crate::view::{style, LINE, GREEN, MUTED, RED, ACCENT};

pub(crate) fn draw(frame: &mut Frame, files: &mut Files, area: Rect) {
    if area.height < 8 || area.width < 30 {
        return;
    }
    files.follow();
    let outline = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(LINE))
        .title(Line::styled(format!(" ▤ {} ", files.root.display()), style(ACCENT)))
        .title_bottom(Line::styled(" ^S save · ^Z undo · ^W close file · alt←→ file · ^E mention · esc tree, then close ", style(MUTED)).right_aligned());
    let inner = outline.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(outline, area);
    let [body, foot] = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(inner);
    let wide = (body.width / 4).clamp(18, 36);
    // With little room the tree gives way to the file being written.
    let narrow = body.width < 60 && !files.in_tree;
    let [left, right] = Layout::horizontal([Constraint::Length(if narrow { 0 } else { wide }), Constraint::Fill(1)]).areas(body);

    let height = usize::from(left.height);
    let first = (files.selected + 1).saturating_sub(height);
    files.tree_at = (left, first);
    let rows: Vec<Line> = files
        .entries
        .iter()
        .enumerate()
        .skip(first)
        .take(height)
        .map(|(i, entry)| {
            let colour = if entry.folder.is_some() { style(ACCENT) } else { Style::new() };
            let line = Line::styled(entry.text(), colour);
            match i == files.selected {
                true if files.in_tree => line.style(colour.add_modifier(Modifier::REVERSED)),
                true => line.style(colour.add_modifier(Modifier::UNDERLINED)),
                false => line,
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), left);

    let edge = Block::new().borders(if narrow { Borders::NONE } else { Borders::LEFT }).border_style(style(MUTED));
    let shown = edge.inner(right);
    frame.render_widget(edge, right);
    let [tabs, text] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(shown);

    files.tabs.clear();
    let mut x = tabs.x;
    for (i, file) in files.files.iter().enumerate() {
        let label = format!(" {}{} ", file.name(), if file.dirty() { " ●" } else { "" });
        let width = Span::raw(label.as_str()).width() as u16;
        // The file in front is always in sight.
        if x + width > tabs.right() && i != files.active {
            continue;
        }
        let rect = Rect::new(x, tabs.y, width, 1).intersection(tabs);
        let look = if i == files.active { Style::new().fg(Color::Black).bg(ACCENT) } else { style(MUTED) };
        frame.render_widget(Paragraph::new(label).style(look), rect);
        files.tabs.push((rect, i));
        x += rect.width + 1;
    }

    let in_tree = files.in_tree;
    match files.files.get_mut(files.active) {
        Some(file) => {
            let gutter = file.lines.len().to_string().len() + 2;
            let (rows, columns) = (usize::from(text.height).max(1), usize::from(text.width).saturating_sub(gutter).max(1));
            // The cursor stays on screen.
            file.top = file.top.min(file.row).max((file.row + 1).saturating_sub(rows));
            file.left = file.left.min(file.column).max((file.column + 1).saturating_sub(columns));
            files.text_at = (text, gutter);
            let lines: Vec<Line> = file
                .lines
                .iter()
                .enumerate()
                .skip(file.top)
                .take(rows)
                .map(|(n, line)| {
                    let seen: String = line.chars().skip(file.left).take(columns).map(|c| if c.is_control() { ' ' } else { c }).collect();
                    Line::from(vec![Span::styled(format!("{:>width$}  ", n + 1, width = gutter - 2), style(MUTED)), Span::raw(seen)])
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), text);
            if !in_tree {
                let at = Position::new(text.x + (gutter + file.column - file.left) as u16, text.y + (file.row - file.top) as u16);
                if text.contains(at) {
                    frame.set_cursor_position(at);
                }
            }
        }
        None => {
            files.text_at = Default::default();
            frame.render_widget(Paragraph::new("  Choose a file on the left: Enter or a click.").style(style(MUTED)), text);
        }
    }

    let line = match (files.confirm, &files.said) {
        (Some(Confirm::Overwrite), _) => Line::styled(" The file changed on disk. Overwrite it? y yes · any other key no", style(RED)),
        (Some(Confirm::CloseFile), _) => Line::styled(" Close without saving the changes? y yes · any other key no", style(RED)),
        (None, Some((said, failed))) => Line::styled(format!(" {said}"), style(if *failed { RED } else { GREEN })),
        (None, None) => Line::default(),
    };
    frame.render_widget(Paragraph::new(line), foot);
}
