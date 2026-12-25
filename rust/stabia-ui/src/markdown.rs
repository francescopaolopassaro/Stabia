//! The little Markdown models write: headings, lists, code, bold.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::view::{style, wrap, MUTED, SOFT, ACCENT};

/// Splits `**bold**` and `` `code` `` into styled spans, dropping the marks.
fn inline(row: &str, base: Style, bold: &mut bool, code: &mut bool) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut current = String::new();
    let mut chars = row.chars().peekable();
    let look = |bold: bool, code: bool| {
        let style_ = if code { base.patch(style(SOFT)) } else { base };
        if bold {
            style_.add_modifier(Modifier::BOLD)
        } else {
            style_
        }
    };
    while let Some(c) = chars.next() {
        let mark = c == '`' || (!*code && c == '*' && chars.peek() == Some(&'*'));
        if !mark {
            current.push(c);
            continue;
        }
        if !current.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut current), look(*bold, *code)));
        }
        if c == '`' {
            *code = !*code;
        } else {
            chars.next();
            *bold = !*bold;
        }
    }
    if !current.is_empty() {
        spans.push(Span::styled(current, look(*bold, *code)));
    }
    spans
}

/// The rows of a reply, `width` columns wide.
pub(crate) fn render(text: &str, width: usize) -> Vec<Vec<Span<'static>>> {
    let mut rows = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if let Some(language) = line.trim_start().strip_prefix("```") {
            fenced = !fenced;
            let label = if fenced { language.trim() } else { "" };
            rows.push(vec![Span::styled(format!("┄┄ {label}"), style(MUTED))]);
            continue;
        }
        if fenced {
            for row in wrap(line, width.saturating_sub(2)) {
                rows.push(vec![Span::styled("│ ", style(MUTED)), Span::styled(row, style(ACCENT))]);
            }
            continue;
        }
        let heading = line.starts_with('#');
        let shown = if heading {
            line.trim_start_matches('#').trim_start().to_string()
        } else {
            let indent = line.len() - line.trim_start().len();
            match line.trim_start().strip_prefix("- ").or_else(|| line.trim_start().strip_prefix("* ")) {
                Some(item) => format!("{}• {item}", " ".repeat(indent)),
                None => line.to_string(),
            }
        };
        let base = if heading { style(SOFT).add_modifier(Modifier::BOLD) } else { Style::new() };
        let (mut bold, mut code) = (false, false);
        for row in wrap(&shown, width) {
            rows.push(inline(&row, base, &mut bold, &mut code));
        }
    }
    rows.into_iter().map(|r| if r.is_empty() { vec![Span::raw(String::new())] } else { r }).collect()
}

pub(crate) fn line(mark: Span<'static>, spans: Vec<Span<'static>>) -> Line<'static> {
    let mut all = vec![mark];
    all.extend(spans);
    Line::from(all)
}
