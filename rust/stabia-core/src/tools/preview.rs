//! What a write is about to change, as a diff with line numbers, worked out before it happens.

use std::path::Path;

use serde_json::Value;
use similar::{ChangeTag, TextDiff};

const MOST_BYTES: u64 = 2_000_000;
const MOST_LINES: usize = 400;
const AROUND: usize = 2;

/// The content after `file_replace`, and what each replacement did. The tool itself uses this, so
/// what is shown is what is written.
pub(crate) fn replaced(content: &str, replacements: &[Value]) -> Result<(String, Vec<String>), String> {
    let mut modified = content.to_string();
    let mut said = Vec::new();
    for item in replacements {
        let find = item["find"].as_str().ok_or("Each replacement must have a 'find' string")?;
        let replacement = item["replacement"].as_str().ok_or("Each replacement must have a 'replacement' string")?;
        let flags = if item["case_sensitive"].as_bool() == Some(false) { "(?i)" } else { "" };
        let first = item["scope"].as_str() == Some("first_occurrence");
        let before = modified.len() as isize;
        // The text itself first: code is full of characters that mean something in a pattern.
        let exact = regex::Regex::new(&format!("{flags}{}", regex::escape(find))).map_err(|e| e.to_string())?;
        let pattern = regex::Regex::new(&format!("{flags}{find}"));
        let count = if !find.is_empty() && exact.is_match(&modified) {
            let count = if first { 1 } else { exact.find_iter(&modified).count() };
            modified = exact.replacen(&modified, usize::from(first), regex::NoExpand(replacement)).into_owned();
            count
        } else if let Some(re) = pattern.as_ref().ok().filter(|re| re.is_match(&modified)) {
            let count = if first { 1 } else { re.find_iter(&modified).count() };
            modified = re.replacen(&modified, usize::from(first), replacement).into_owned();
            count
        } else if let Some((changed, count)) = by_lines(&modified, find, replacement, first) {
            modified = changed;
            count
        } else {
            if let Err(e) = pattern {
                return Err(format!("'{find}' is not in the file, and as a pattern it is invalid: {e}"));
            }
            said.push(format!("Pattern '{find}' — no matches"));
            continue;
        };
        let each = (modified.len() as isize - before) / count as isize;
        let times = if count == 1 { "occurrence" } else { "occurrences" };
        said.push(format!("Replaced {count} {times} of '{find}' ({each:+} chars)"));
    }
    Ok((modified, said))
}

fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// The indentation all the written lines share.
fn shared<'a>(lines: &[&'a str]) -> &'a str {
    lines.iter().filter(|l| !l.trim().is_empty()).map(|l| indent(l)).min_by_key(|i| i.len()).unwrap_or("")
}

/// Whole lines that differ only in spacing: the replacement takes the file's indentation.
fn by_lines(content: &str, find: &str, replacement: &str, first: bool) -> Option<(String, usize)> {
    let squash = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
    let wanted: Vec<String> = find.lines().map(squash).collect();
    if wanted.iter().all(String::is_empty) {
        return None;
    }
    let lines: Vec<&str> = content.split('\n').collect();
    let end = if content.contains("\r\n") { "\r" } else { "" };
    let (mut out, mut at, mut count) = (Vec::new(), 0, 0);
    while at < lines.len() {
        let here = lines.get(at..at + wanted.len());
        if (!first || count == 0) && here.is_some_and(|w| w.iter().map(|l| squash(l)).eq(wanted.iter().cloned())) {
            let asked: Vec<&str> = find.lines().collect();
            let (theirs, sent) = (shared(here.unwrap_or_default()), shared(&asked));
            for line in replacement.lines() {
                let moved = if line.trim().is_empty() {
                    String::new()
                } else {
                    format!("{theirs}{}", line.strip_prefix(sent).unwrap_or_else(|| line.trim_start()))
                };
                out.push(format!("{moved}{end}"));
            }
            at += wanted.len();
            count += 1;
        } else {
            out.push(lines[at].to_string());
            at += 1;
        }
    }
    (count > 0).then(|| (out.join("\n"), count))
}

/// Lines of the diff: a mark (`-`, `+` or space), the line number and the text; `⋮` between parts.
pub fn lines(old: &str, new: &str) -> Vec<String> {
    let diff = TextDiff::from_lines(old, new);
    let mut out = Vec::new();
    for group in diff.grouped_ops(AROUND) {
        if !out.is_empty() {
            out.push(" ⋮".to_string());
        }
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            let (mark, index) = match change.tag() {
                ChangeTag::Delete => ('-', change.old_index()),
                ChangeTag::Insert => ('+', change.new_index()),
                ChangeTag::Equal => (' ', change.new_index()),
            };
            let text = change.value().trim_end_matches(['\r', '\n']).replace('\t', "    ");
            out.push(format!("{mark}{:>4}  {text}", index.map_or(0, |i| i + 1)));
            if out.len() == MOST_LINES {
                out.push(" … the rest is not shown".to_string());
                return out;
            }
        }
    }
    out
}

/// What `tool` would change with these arguments; empty when it writes no text or cannot be told.
pub fn of(root: &Path, tool: &str, args: &Value) -> Vec<String> {
    if !matches!(tool, "file_write" | "file_replace") {
        return Vec::new();
    }
    let Some(file) = args["file"].as_str() else { return Vec::new() };
    let path = root.join(file);
    let old = match std::fs::metadata(&path) {
        Ok(meta) if meta.len() > MOST_BYTES => return vec![" (file too large to preview)".into()],
        Ok(_) => match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(_) => return Vec::new(),
        },
        Err(_) => String::new(),
    };
    let new = if tool == "file_write" {
        let content = args["content"].as_str().unwrap_or_default();
        if args["mode"].as_str() == Some("append") {
            format!("{old}{content}")
        } else {
            content.to_string()
        }
    } else {
        match args["replacements"].as_array().map(|r| replaced(&old, r)) {
            Some(Ok((new, _))) => new,
            _ => return Vec::new(),
        }
    };
    lines(&old, &new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_write_is_shown_before_it_happens() {
        let root = std::env::temp_dir().join(format!("stabia-preview-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.rs"), "one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\n").unwrap();
        let args = json!({"file": "a.rs", "replacements": [{"find": "four", "replacement": "4"}]});
        let shown = of(&root, "file_replace", &args);
        assert_eq!(shown, ["    2  two", "    3  three", "-   4  four", "+   4  4", "    5  five", "    6  six"]);
        assert!(std::fs::read_to_string(root.join("a.rs")).unwrap().contains("four"), "nothing is written");
        assert_eq!(of(&root, "file_write", &json!({"file": "new.txt", "content": "hi"})), ["+   1  hi"]);
        assert!(of(&root, "file_read", &args).is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_replacement_survives_wrong_spacing_and_code_characters() {
        let file = "fn a() {\r\n        if x(1) {\r\n            go();\r\n        }\r\n}\r\n";
        let change = |find: &str, with: &str| replaced(file, &[json!({"find": find, "replacement": with})]).unwrap().0;
        assert!(change("x(1)", "y(2)").contains("if y(2) {"), "the text itself, not a pattern");
        let moved = change("if x(1) {\n    go();\n}", "if x(1) {\n    stop();\n}");
        assert_eq!(moved, file.replace("go()", "stop()"));
        assert!(change("g.\\(\\)", "end()").contains("end();"), "a pattern still works");
    }
}
