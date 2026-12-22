//! Markdown text helpers — ported from [`Md`](../../../../extern/KodinnCli/KodinnCli.Core/Commands/Md.cs).

/// Escapes Markdown special characters by prefixing them with a backslash.
///
/// Characters escaped: `\`, `` ` ``, `*`, `_`, `[`, `]`.
///
/// Returns the original string unchanged when it is empty or contains only
/// non-special characters.
pub fn escape(text: &str) -> String {
    if text.is_empty() {
        return text.to_owned();
    }

    let mut out = String::with_capacity(text.len());

    for ch in text.chars() {
        // Match against the special set; everything else passes through.
        match ch {
            '\\' | '`' | '*' | '_' | '[' | ']' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }

    out
}

/// Escapes pipe delimiters so a value can be placed safely inside a table cell.
///
/// Equivalent to calling [`escape`] first, then replacing every literal `|`
/// with `\|`.  Pipes are ordinary punctuation in prose but act as column
/// separators in CommonMark tables, hence the separate contract.
pub fn escape_cell(text: &str) -> String {
    let escaped = escape(text);
    if !escaped.contains("|") {
        return escaped;
    }

    let mut out = String::with_capacity(escaped.len() + escaped.matches('|').count());
    for ch in escaped.chars() {
        match ch {
            '|' => {
                out.push_str("\\|");
            }
            c => out.push(c),
        }
    }

    out
}

/// Wraps *text* in an inline code span (backticks).
///
/// The number of enclosing backticks equals the longest run of consecutive
/// backticks found inside the text plus one, so the opening delimiter can
/// never be mistaken for content.  When the text starts or ends with a
/// backtick, a single space is padded around the content so that the
/// delimiters and content do not visually merge.
///
/// Empty input returns `` "``" ``.
pub fn code_span(text: &str) -> String {
    if text.is_empty() {
        return "``".to_owned();
    }

    let len_ticks = max_consecutive_ticks(text);
    let ticks: String = "`".repeat(len_ticks + 1);

    // A space when the value's own edge is a backtick, so markdown delimiters
    // and content don't visually merge — matching the C# pad /$"{ticks}{pad}{text}{pad}{ticks}".
    let pad = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };

    format!("{ticks}{pad}{text}{pad}{ticks}")
}

/// Wraps *body* in a fenced-code block.
///
/// Uses triple-backtick fences by default.  If the body itself contains
/// backticks, the fence length is raised to `longest_backtick_run + 1`
/// (minimum 3) so the renderer can still locate the closing fence.
pub fn fence(body: &str, language: &str) -> String {
    let len_ticks = max_consecutive_ticks(body);
    let num_ticks = std::cmp::max(3, len_ticks + 1);
    let ticks: String = "`".repeat(num_ticks);

    format!("{ticks}{language}\n{body}\n{ticks}")
}

// ---------------------------------------------------------------------------
// Private helpers
// ---------------------------------------------------------------------------

/// Counts the longest consecutive run of backtick (`) characters in *s*.
fn max_consecutive_ticks(s: &str) -> usize {
    let mut longest = 0usize;
    let mut current = 0usize;

    for ch in s.chars() {
        if ch == '`' {
            current += 1;
            if current > longest {
                longest = current;
            }
        } else {
            current = 0;
        }
    }

    longest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_nothing() {
        assert_eq!(escape(""), "");
        assert_eq!(escape("hello"), "hello");
    }

    #[test]
    fn escape_chars() {
        assert_eq!(escape(r"\*_[]"), r"\\\*\_\[\]");
    }

    #[test]
    fn escape_cell_escapes_pipe() {
        assert_eq!(escape_cell("a|b"), "a\\|b");
    }

    #[test]
    fn code_span_simple() {
        assert_eq!(code_span("foo"), "`foo`");
    }

    #[test]
    fn code_span_longer_ticks() {
        assert_eq!(code_span("```"), "```` ``` ````");
    }

    #[test]
    fn code_span_empty() {
        assert_eq!(code_span(""), "``");
    }

    #[test]
    fn fence_simple() {
        assert_eq!(
            fence("code", "rust"),
            "```rust\ncode\n```"
        );
    }

    #[test]
    fn fence_with_ticks_in_body() {
        let body = "let x = 1;\n```\ncode";
        let res = fence(body, "bash");
        assert!(res.starts_with("````"));
        assert!(res.ends_with("````"));
    }
}

/// `{env:NAME}` and `{file:PATH}` (`~` is the home folder) replaced by what they name, so that a
/// credential need not be written in a configuration file. What is missing becomes empty.
pub fn substitute(text: &str) -> String {
    if !text.contains("{env:") && !text.contains("{file:") {
        return text.to_string();
    }
    let pattern = regex::Regex::new(r"\{(env|file):([^}]+)\}").expect("a fixed pattern");
    pattern
        .replace_all(text, |found: &regex::Captures| {
            let name = found[2].trim();
            let value = if &found[1] == "env" {
                std::env::var(name).ok()
            } else {
                let path = match name.strip_prefix("~/").or_else(|| name.strip_prefix("~\\")) {
                    Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
                    None => name.into(),
                };
                std::fs::read_to_string(path).ok().map(|t| t.trim().to_string())
            };
            value.unwrap_or_else(|| {
                tracing::warn!("{} names nothing: left empty", &found[0]);
                String::new()
            })
        })
        .into_owned()
}
