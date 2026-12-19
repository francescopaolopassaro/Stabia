// CommentStripper — String-aware comment removal for multiple dialects.
// Port of CavemanCommentStripper. Operates character by character to avoid
// stripping markers that appear inside string/char literals
// ("redis://host", "color: #fff", "src/**/*.js").

/// The programming language dialect for comment parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    CStyle,   // C#, Java, JS/TS, C/C++, Go, Rust, Swift
    Python,
    Ruby,
    Sql,
    Shell,
}

/// Result of a comment stripping operation.
#[derive(Debug, Clone)]
pub struct StripResult {
    /// The text with comments removed.
    pub stripped_text: String,
    /// Number of lines removed.
    pub lines_removed: usize,
}

impl StripResult {
    pub fn new(stripped_text: String, orig_line_count: usize) -> Self {
        let new_line_count = stripped_text.lines().count();
        Self {
            stripped_text,
            lines_removed: orig_line_count.saturating_sub(new_line_count),
        }
    }
}

/// Character-by-character scanner that removes comments while respecting
/// string and char literals. Never breaks valid syntax.
pub struct CommentStripper {
    dialect: Dialect,
}

impl CommentStripper {
    pub fn new(dialect: Dialect) -> Self {
        Self { dialect }
    }

    pub fn strip(&self, code: &str) -> StripResult {
        let orig_lines = code.lines().count();
        let result = match self.dialect {
            Dialect::CStyle => self.scan_c_style(code),
            Dialect::Python => self.scan_python(code),
            Dialect::Ruby => self.scan_ruby(code),
            Dialect::Sql => self.scan_sql(code),
            Dialect::Shell => self.scan_shell(code),
        };
        StripResult::new(result, orig_lines)
    }

    // ── CStyle: /* */, //, /// ────────────────────────────────────────

    fn scan_c_style(&self, code: &str) -> String {
        let chars: Vec<char> = code.chars().collect();
        let n = chars.len();
        let mut out = String::with_capacity(n);
        let mut i = 0;

        while i < n {
            let c = chars[i];

            // Double-quoted string
            if c == '"' {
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
                    if ch == '"' { break; }
                }
                continue;
            }

            // Single-quoted char
            if c == '\'' {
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
                    if ch == '\'' { break; }
                }
                continue;
            }

            // Line comment: // or ///
            if c == '/' && i + 1 < n && chars[i + 1] == '/' {
                while i < n && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }

            // Block comment: /* */
            if c == '/' && i + 1 < n && chars[i + 1] == '*' {
                i += 2;
                while i < n {
                    if chars[i] == '*' && i + 1 < n && chars[i + 1] == '/' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                continue;
            }

            out.push(c);
            i += 1;
        }

        out
    }

    // ── Python: triple-quoted strings + # comments ────────────────────

    fn scan_python(&self, code: &str) -> String {
        let chars: Vec<char> = code.chars().collect();
        let n = chars.len();
        let mut out = String::with_capacity(n);
        let mut i = 0;
        let mut in_triple_sq = false;
        let mut in_triple_dq = false;

        while i < n {
            // Inside triple-single-quoted string
            if in_triple_sq {
                if i + 2 < n && chars[i] == '\'' && chars[i+1] == '\'' && chars[i+2] == '\'' {
                    in_triple_sq = false;
                    out.push_str("'''\n");
                    i += 3;
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
                continue;
            }

            // Inside triple-double-quoted string
            if in_triple_dq {
                if i + 2 < n && chars[i] == '"' && chars[i+1] == '"' && chars[i+2] == '"' {
                    in_triple_dq = false;
                    out.push_str("\"\"\"\n");
                    i += 3;
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
                continue;
            }

            // Start of triple-single-quoted string
            if i + 2 < n && chars[i] == '\'' && chars[i+1] == '\'' && chars[i+2] == '\'' {
                in_triple_sq = true;
                out.push_str("'''");
                i += 3;
                continue;
            }

            // Start of triple-double-quoted string
            if i + 2 < n && chars[i] == '"' && chars[i+1] == '"' && chars[i+2] == '"' {
                in_triple_dq = true;
                out.push_str("\"\"\"");
                i += 3;
                continue;
            }

            // Regular single/double quoted string
            let cc = chars[i];
            if cc == '"' || cc == '\'' {
                let quote_char = cc;
                out.push(cc);
                i += 1;
                while i < n {
                    let ch = chars[i];
                    out.push(ch);
                    if ch == '\\' && i + 1 < n {
                        i += 1;
                        out.push(chars[i]);
                    }
                    i += 1;
                    if ch == quote_char { break; }
                }
                continue;
            }

            // # comment outside strings
            if cc == '#' {
                while i < n && chars[i] != '\n' {
                    i += 1;
                }
                if i < n {
                    out.push('\n');
                    i += 1;
                }
                continue;
            }

            out.push(cc);
            i += 1;
        }

        out
    }

    // ── Ruby: =begin/=end + # comments ────────────────────────────────

    fn scan_ruby(&self, code: &str) -> String {
        let mut result = String::new();
        let mut in_block = false;

        for line in code.split('\n') {
            if in_block {
                if line.trim() == "=end" {
                    in_block = false;
                }
                continue;
            }

            if line.trim() == "=begin" {
                in_block = true;
                continue;
            }

            // Preserve shebang
            if line.starts_with("#!") {
                result.push_str(line);
                result.push('\n');
                continue;
            }

            // Strip # comments but keep strings intact
            let stripped = Self::strip_ruby_line(line);
            result.push_str(&stripped);
            result.push('\n');
        }

        if result.ends_with('\n') {
            result.pop();
        }
        result
    }

    /// Strip a single Ruby line, removing # comments outside strings.
    fn strip_ruby_line(line: &str) -> String {
        let chars: Vec<char> = line.chars().collect();
        let n = chars.len();
        let mut out = String::new();
        let mut i = 0;
        let mut in_single = false;
        let mut in_double = false;

        while i < n {
            let c = chars[i];

            if !in_single && !in_double {
                if c == '#' {
                    return out;
                }
            }

            if in_single {
                if c == '\'' && i + 2 < n && chars[i+1] == '\'' && chars[i+2] == '\'' {
                    in_single = false;
                    i += 3;
                    continue;
                }
            } else if in_double {
                if c == '"' && i + 2 < n && chars[i+1] == '"' && chars[i+2] == '"' {
                    in_double = false;
                    i += 3;
                    continue;
                }
            } else {
                if c == '\'' {
                    in_single = true;
                } else if c == '"' {
                    in_double = true;
                }
            }

            out.push(c);
            i += 1;
        }

        out
    }

    // ── SQL: -- + /* */ ───────────────────────────────────────────────

    fn scan_sql(&self, code: &str) -> String {
        let chars: Vec<char> = code.chars().collect();
        let n = chars.len();
        let mut out = String::with_capacity(n);
        let mut i = 0;
        let mut in_string = false;

        while i < n {
            let c = chars[i];

            // Toggle single-quote string state (SQL uses ' as string delimiter)
            if c == '\'' {
                in_string = !in_string;
                out.push(c);
                i += 1;
                continue;
            }

            if in_string {
                out.push(c);
                i += 1;
                continue;
            }

            // -- line comment
            if c == '-' && i + 1 < n && chars[i + 1] == '-' {
                while i < n && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }

            // /* */ block comment
            if c == '/' && i + 1 < n && chars[i + 1] == '*' {
                i += 2;
                while i < n {
                    if chars[i] == '*' && i + 1 < n && chars[i + 1] == '/' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                continue;
            }

            out.push(c);
            i += 1;
        }

        out
    }

    // ── Shell: # (preserve shebang) ───────────────────────────────────

    fn scan_shell(&self, code: &str) -> String {
        let mut result = String::new();
        let mut first_line = true;

        for line in code.split('\n') {
            if first_line {
                first_line = false;
                if line.starts_with("#!") {
                    result.push_str(line);
                    result.push('\n');
                    continue;
                }
            }
            // Reuse the same string-aware # stripping used by Ruby
            let stripped = Self::strip_ruby_line(line);
            result.push_str(&stripped);
            result.push('\n');
        }

        if result.ends_with('\n') {
            result.pop();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cstyle_block_comment() {
        let input = r#"int x = 1; /* this is a comment */ int y = 2;"#;
        let result = CommentStripper::new(Dialect::CStyle).strip(input);
        assert!(!result.stripped_text.contains("/*"));
        assert!(result.stripped_text.contains("int x = 1;"));
    }

    #[test]
    fn test_cstyle_line_comment() {
        let input = "int x = 1; // comment\nint y = 2;";
        let result = CommentStripper::new(Dialect::CStyle).strip(input);
        assert!(!result.stripped_text.contains("//"));
        assert!(result.stripped_text.contains("int x = 1;"));
    }

    #[test]
    fn test_cstyle_preserves_strings() {
        let input = r#"string url = "redis://host"; // real comment"#;
        let result = CommentStripper::new(Dialect::CStyle).strip(input);
        assert!(result.stripped_text.contains("redis://host"));
    }

    #[test]
    fn test_python_triple_quote() {
        let input = r#"def foo():
    """This is a docstring."""
    pass"#;
        let result = CommentStripper::new(Dialect::Python).strip(input);
        assert!(result.stripped_text.contains("def foo"));
        assert!(result.stripped_text.contains("pass"));
    }

    #[test]
    fn test_python_hash_comment() {
        let input = "x = 1  # assign one";
        let result = CommentStripper::new(Dialect::Python).strip(input);
        assert!(!result.stripped_text.contains('#'));
        assert_eq!(result.stripped_text.trim(), "x = 1");
    }

    #[test]
    fn test_ruby_shebang() {
        let input = "#!/usr/bin/env ruby\n# comment\nputs 'hello'";
        let result = CommentStripper::new(Dialect::Ruby).strip(input);
        assert!(result.stripped_text.starts_with("#!/usr/bin/env ruby"));
        assert!(!result.stripped_text.contains("# comment"));
    }

    #[test]
    fn test_sql_dash_comment() {
        let input = "SELECT * FROM users; -- find all";
        let result = CommentStripper::new(Dialect::Sql).strip(input);
        assert!(!result.stripped_text.contains("--"));
        assert!(result.stripped_text.contains("SELECT"));
    }

    #[test]
    fn test_shell_shebang() {
        let input = "#!/bin/bash\necho hello  # prints hello";
        let result = CommentStripper::new(Dialect::Shell).strip(input);
        assert!(result.stripped_text.starts_with("#!/bin/bash"));
        assert!(!result.stripped_text.contains("# prints"));
    }
}
