// CodeCompressor — Detects language from file extension, applies comment stripping
// via CommentStripper, then optionally skeletonizes code (collapses method bodies)
// and removes extra blank lines. Port of CavemanCodeCompressor.

use std::sync::LazyLock;

use super::comment_stripper::{CommentStripper, Dialect};
use super::compression_result::{CompressionResult, approx_tokens};

/// How aggressively to compress code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeCompressionLevel {
    /// Strip comments only. Keeps structure intact.
    CommentsOnly,
    /// Strip comments + collapse method bodies into signatures.
    Skeletonize,
}

/// Metadata about a detected programming language.
#[derive(Debug, Clone)]
pub struct CodeInfo {
    pub language: String,
    pub dialect: Dialect,
    pub extensions: Vec<&'static str>,
}

/// Result after code compression.
#[derive(Debug, Clone)]
pub struct CodeCompressionResult {
    /// Original line count.
    pub original_lines: usize,
    /// Compressed line count.
    pub compressed_lines: usize,
    /// Compression efficiency percentage.
    pub efficiency_pct: f64,
    /// Whether significant compression was achieved.
    pub had_effect: bool,
}

impl CodeCompressionResult {
    fn new(original_lines: usize, compressed_text: &str) -> Self {
        let compressed_lines = compressed_text.lines().count();
        if original_lines == 0 {
            return Self {
                original_lines: 0,
                compressed_lines: 0,
                efficiency_pct: 0.0,
                had_effect: false,
            };
        }
        let saved = original_lines.saturating_sub(compressed_lines);
        let pct = (saved as f64 / original_lines as f64) * 100.0;
        Self {
            original_lines,
            compressed_lines,
            efficiency_pct: pct,
            had_effect: pct > 2.0, // threshold: at least 2% saving
        }
    }
}

/// Language detection database mapping file extensions to dialects.
fn language_table() -> &'static [CodeInfo] {
    &LANGUAGE_TABLE
}

static LANGUAGE_TABLE: LazyLock<Vec<CodeInfo>> = LazyLock::new(|| {
    vec![
        CodeInfo {
            language: "C#".into(),
            dialect: Dialect::CStyle,
            extensions: vec!["cs", "csx"],
        },
        CodeInfo {
            language: "TypeScript".into(),
            dialect: Dialect::CStyle,
            extensions: vec!["ts", "tsx"],
        },
        CodeInfo {
            language: "JavaScript".into(),
            dialect: Dialect::CStyle,
            extensions: vec!["js", "jsx"],
        },
        CodeInfo {
            language: "Java".into(),
            dialect: Dialect::CStyle,
            extensions: vec!["java"],
        },
        CodeInfo {
            language: "C/C++".into(),
            dialect: Dialect::CStyle,
            extensions: vec!["c", "cpp", "h", "hpp", "cc", "cxx", "hh"].into_iter().collect(),
        },
        CodeInfo {
            language: "Go".into(),
            dialect: Dialect::CStyle,
            extensions: vec!["go"],
        },
        CodeInfo {
            language: "Rust".into(),
            dialect: Dialect::CStyle,
            extensions: vec!["rs"],
        },
        CodeInfo {
            language: "Python".into(),
            dialect: Dialect::Python,
            extensions: vec!["py", "pyw"],
        },
        CodeInfo {
            language: "Ruby".into(),
            dialect: Dialect::Ruby,
            extensions: vec!["rb", "rake"],
        },
        CodeInfo {
            language: "SQL".into(),
            dialect: Dialect::Sql,
            extensions: vec!["sql", "ddl", "dml"],
        },
        CodeInfo {
            language: "Shell".into(),
            dialect: Dialect::Shell,
            extensions: vec!["sh", "bash", "zsh", "ps1", "bat", "cmd"],
        },
    ]
});

fn detect_language_from_path(path: &str) -> Option<&'static CodeInfo> {
    let ext = path.rsplit('.').next()?;
    language_table()
        .iter()
        .find(|info| info.extensions.contains(&ext))
}

fn detect_language_from_content(content: &str) -> Option<&'static CodeInfo> {
    // Heuristic: look for shebang or first meaningful identifier pattern
    for line in content.lines().take(5) {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#!/usr/bin/env python") || trimmed.starts_with("#!/usr/bin/python") {
            return language_table().iter().find(|i| i.language == "Python");
        }
        if trimmed.starts_with("#!/usr/bin/env ruby") || trimmed.starts_with("#!/usr/bin/ruby") {
            return language_table().iter().find(|i| i.language == "Ruby");
        }
        if trimmed.starts_with("#!/bin/bash") || trimmed.starts_with("#!/bin/sh") {
            return language_table().iter().find(|i| i.language == "Shell");
        }
    }
    None
}

/// Main code compressor. Detects language, strips comments, optionally skeletonizes.
pub struct CodeCompressor;

impl CodeCompressor {
    /// Compress code from a single string with optional skeletonization.
    /// Returns the compressed text plus metadata.
    pub fn compress(
        content: &str,
        level: CodeCompressionLevel,
        path_hint: Option<&str>,
    ) -> (String, Option<CodeCompressionResult>) {
        let orig_lines = content.lines().count();

        // Detect language
        let lang_info = path_hint
            .and_then(detect_language_from_path)
            .or_else(|| detect_language_from_content(content));

        let dialect = lang_info.map_or(Dialect::CStyle, |info| info.dialect);

        // Step 1: strip comments
        let stripper = CommentStripper::new(dialect);
        let stripped_result = stripper.strip(content);
        let mut result = stripped_result.stripped_text.clone();

        // Step 2: skeletonize if requested
        if level == CodeCompressionLevel::Skeletonize {
            result = Self::skeletonize(&result, dialect);
        }

        // Step 3: remove consecutive blank lines
        result = Self::compact_blank_lines(&result);

        let mut meta = CodeCompressionResult::new(orig_lines, &result);
        // Removing inline comments saves text without saving lines.
        meta.had_effect |= result.len() * 50 < content.len() * 49;
        (result, Some(meta))
    }

    /// Compress all code files in a multi-file prompt text.
    /// Files are detected by common fencing patterns or markers.
    pub fn compress_multi(
        content: &str,
        level: CodeCompressionLevel,
    ) -> CompressionResult {
        let chunks: Vec<String> = Self::split_into_code_chunks(content);
        let mut compressed_parts = Vec::with_capacity(chunks.len());
        let mut total_original_bytes = 0usize;

        for chunk in chunks {
            total_original_bytes += chunk.len();
            let (compressed, _) = Self::compress(&chunk, level, None);
            compressed_parts.push(compressed);
        }

        let compressed_text = compressed_parts.join("\n\n---\n\n");

        let mut cr = CompressionResult::new(compressed_text, content);
        cr.compute_tokens();
        cr
    }

    /// Split a multi-file text into per-file code chunks.
    /// Supports patterns like:
    ///   - ```language filename.ext ... ```
    ///   - File: path/to/file.ext markers
    ///   - FILE_PATH: prefix
    fn split_into_code_chunks(text: &str) -> Vec<String> {
        let mut chunks = Vec::new();
        let mut current_filename = String::from("unknown.txt");

        // State machine tokenizer
        enum Mode {
            Text,
            CodeBlock { lang: String, fence_len: usize },
        }

        let mut mode = Mode::Text;
        let mut buf = String::new();
        let lines: Vec<&str> = text.split('\n').collect();

        for line in lines {
            match &mut mode {
                Mode::Text => {
                    if line.trim_start().starts_with("```") {
                        let lang_and_file: Vec<&str> = line[3..].trim().split_whitespace().collect();
                        let lang = lang_and_file.first().cloned().unwrap_or("");
                        let file_hint = lang_and_file.get(1).cloned();
                        mode = Mode::CodeBlock {
                            lang: lang.to_string(),
                            fence_len: lang_and_file.first().map_or(3, |l| l.len()),
                        };
                        if let Some(f) = file_hint {
                            current_filename = f.to_string();
                        }
                        buf.clear();
                        continue;
                    }
                }
                Mode::CodeBlock { .. } => {
                    if line.trim_start().starts_with("```") {
                        // End of code block
                        let trimmed = buf.trim_end();
                        if !trimmed.is_empty() {
                            chunks.push(trimmed.to_string());
                        }
                        mode = Mode::Text;
                        buf.clear();
                        continue;
                    }
                    buf.push_str(line);
                    buf.push('\n');
                    continue;
                }
            }
        }

        // Flush any remaining buffer
        if !buf.trim().is_empty() && matches!(mode, Mode::CodeBlock { .. }) {
            chunks.push(buf.trim_end().to_string());
        }

        if chunks.is_empty() {
            // No code blocks found — treat entire text as one chunk
            chunks.push(text.to_string());
        }

        chunks
    }

    /// Collapse method bodies into their signatures (class-like languages).
    fn skeletonize(code: &str, dialect: Dialect) -> String {
        if dialect != Dialect::CStyle && dialect != Dialect::Python {
            // Only C-style languages have recognizable method structures
            return Self::remove_extra_blanks(code);
        }

        // For Python: collapse function bodies indented under def/class
        if dialect == Dialect::Python {
            return Self::skeletonize_python(code);
        }

        // For C-style: collapse { } method bodies
        Self::skeletonize_c_style(code)
    }

    /// C-style skeletonize: find balanced {} blocks that follow method-like signatures,
    /// collapse body into "...".
    fn skeletonize_c_style(code: &str) -> String {
        let chars: Vec<char> = code.chars().collect();
        let n = chars.len();
        let mut out = String::with_capacity(n);
        let mut i = 0;
        let mut in_string = false;

        while i < n {
            let c = chars[i];

            // Track strings
            if !in_string && (c == '"' || c == '\'') {
                in_string = true;
                out.push(c);
                i += 1;
                while i < n {
                    let ch = chars[i];
                    out.push(ch);
                    if ch == '\\' && i + 1 < n {
                        i += 1;
                        out.push(chars[i]);
                    }
                    i += 1;
                    if ch == c { break; }
                }
                in_string = false;
                continue;
            }

            // Opening brace — potential method start
            if c == '{' && !in_string {
                // Look back to see if this looks like a method opening
                // (e.g., preceded by ), possibly with access modifiers)
                let before = out.trim_end();
                let is_method_open = before.ends_with(')') || before.ends_with(',') || before.ends_with('&');
                
                if is_method_open {
                    // Find matching closing brace
                    let depth = Self::find_matching_brace(&chars, i);
                    if depth >= 0 {
                        // Write signature hint instead of body
                        out.push_str(" /* ... */ ");
                        i = (depth as usize) + 1;
                        continue;
                    }
                }
            }

            out.push(c);
            i += 1;
        }

        out
    }

    /// Find the matching closing brace index.
    fn find_matching_brace(chars: &[char], start: usize) -> isize {
        if start >= chars.len() || chars[start] != '{' {
            return -1;
        }
        let mut depth = 0isize;
        let mut i = start;
        let mut in_string = false;

        while i < chars.len() {
            let c = chars[i];
            if !in_string && (c == '"' || c == '\'') {
                in_string = true;
                i += 1;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch == '\\' && i + 1 < chars.len() {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    if ch == c { break; }
                }
                in_string = false;
                continue;
            }

            if !in_string {
                if c == '{' {
                    depth += 1;
                } else if c == '}' {
                    depth -= 1;
                    if depth == 0 {
                        return i as isize;
                    }
                }
            }
            i += 1;
        }

        -1
    }

    /// Python skeletonize: collapse indented method bodies.
    fn skeletonize_python(code: &str) -> String {
        let lines: Vec<&str> = code.split('\n').collect();
        let mut out_lines: Vec<String> = Vec::new();
        let mut pending_def = None::<String>;
        let mut skip_block = false;
        let mut block_indent: Option<usize> = None;

        for line in lines {
            let trimmed = line.trim_start();
            let indent = line.len() - line.trim_start().len();

            // Is this a def or class line?
            if trimmed.starts_with("def ") || trimmed.starts_with("class ") || trimmed.starts_with("async def ") {
                // Flush previous pending
                if let Some(def_line) = pending_def.take() {
                    out_lines.push(format!("{}: ...", def_line));
                }
                pending_def = Some(format!("{}", trimmed.trim_end_matches(':')));
                block_indent = Some(indent);
                skip_block = true;
                continue;
            }

            if skip_block {
                if let Some(base) = block_indent {
                    if line.trim().is_empty() {
                        continue; // skip blank lines within block
                    }
                    if indent > base && indent <= base + 4 {
                        // Still inside the block
                        continue;
                    }
                }
                // Block ended
                if let Some(def_line) = pending_def.take() {
                    out_lines.push(format!("{}: ...", def_line));
                }
                skip_block = false;
                block_indent = None;
            }

            out_lines.push(line.to_string());
        }

        // Flush final pending
        if let Some(def_line) = pending_def.take() {
            out_lines.push(format!("{}: ...", def_line));
        }

        out_lines.join("\n")
    }

    /// Remove consecutive blank lines down to a single empty line.
    fn compact_blank_lines(code: &str) -> String {
        Self::remove_extra_blanks(code)
    }

    /// Remove more than 2 consecutive blank lines.
    fn remove_extra_blanks(code: &str) -> String {
        let mut result = String::new();
        let mut blank_count = 0;

        for line in code.split('\n') {
            if line.trim().is_empty() {
                blank_count += 1;
                if blank_count <= 2 {
                    if !result.is_empty() && result.ends_with('\n') {
                        // Already has trailing newline from previous line
                    }
                    result.push('\n');
                }
            } else {
                blank_count = 0;
                result.push_str(line);
                result.push('\n');
            }
        }

        // Remove trailing newline if present
        if result.ends_with('\n') && !result.is_empty() {
            result.pop();
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compress_csharp_comments_only() {
        let code = r#"public class Foo { // inline comment
    public int Bar() {
        /* block comment */
        return 42; // another comment
    }
}"#;
        let (result, meta) = CodeCompressor::compress(code, CodeCompressionLevel::CommentsOnly, Some("Foo.cs"));
        assert!(meta.unwrap().had_effect);
        assert!(!result.contains("//"));
        assert!(!result.contains("/*"));
        assert!(result.contains("return 42"));
    }

    #[test]
    fn test_detect_language_by_extension() {
        assert!(detect_language_from_path("file.cs").is_some());
        assert!(detect_language_from_path("script.py").is_some());
        assert!(detect_language_from_path("data.sql").is_some());
        assert!(detect_language_from_path("makefile").is_none());
    }

    #[test]
    fn test_split_code_blocks() {
        let text = r#"Here's the code:

```python main.py
x = 1  # comment
y = 2
```

Some explanation:

```javascript app.js
const a = 3; // js comment
```"#;
        let chunks = CodeCompressor::split_into_code_chunks(text);
        assert_eq!(chunks.len(), 2);
        assert!(chunks[0].contains("x = 1"));
        assert!(chunks[1].contains("const a = 3"));
    }

    #[test]
    fn test_skeletonize_python() {
        let code = "def foo():\n    x = 1\n    y = 2\n    return x + y\n\ndef bar():\n    z = 3\n    return z";
        let result = CodeCompressor::skeletonize_python(code);
        assert!(result.contains("foo()"));
        assert!(result.contains(": ..."));
    }
}
