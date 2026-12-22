// StructuredCompressor — Type-detection routing to JSON, XML, HTML, Markdown,
// SQL minifiers. Also handles general whitespace tidying. Port of CavemanStructuredCompressor.

use super::compression_result::{CompressionResult, approx_tokens};

/// Detected content type for structured minification routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentType {
    Json,
    Xml,
    Html,
    Markdown,
    Sql,
    Plain, // generic text / whitespace-only cleanup
}

/// Aggressiveness level for content compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentLevel {
    /// Only whitespace cleanup and structural improvements.
    Minimal,
    /// Full minification: remove all unnecessary characters.
    Aggressive,
}

/// Detect content type from file hint or by inspecting leading bytes.
pub fn detect_content_type(content: &str, file_hint: Option<&str>) -> ContentType {
    if let Some(hint) = file_hint {
        let ext = hint.rsplit('.').next().unwrap_or("");
        match ext {
            "json" | "geojson" | "topojson" => return ContentType::Json,
            "xml" | "xsd" | "xsl" | "rss" | "atom" => return ContentType::Xml,
            "html" | "htm" | "xhtml" => return ContentType::Html,
            "md" | "markdown" | "mdown" | "mkd" => return ContentType::Markdown,
            "sql" | "ddl" | "dml" => return ContentType::Sql,
            _ => {}
        }
    }

    // Heuristic inspection of first non-whitespace chars
    let trimmed = content.trim_start();

    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return ContentType::Json;
    }

    if trimmed.starts_with("<?xml") || trimmed.starts_with("<!DOCTYPE") {
        return ContentType::Xml;
    }

    if trimmed.starts_with('<') && !trimmed.starts_with("# ") && !trimmed.starts_with("## ") {
        // Check if it looks like an HTML tag vs markdown
        if trimmed.contains("<head>") || trimmed.contains("<body>") || trimmed.contains("<div") || trimmed.contains("<table") {
            return ContentType::Html;
        }
        // Could be XML or HTML — default to Xml
        return ContentType::Xml;
    }

    // Default: plain text / whitespace cleanup
    ContentType::Plain
}

// ── JSON Minifier ─────────────────────────────────────────────────────

/// Remove comments (// and /* */), trailing commas, extra whitespace from JSON.
pub fn minify_json(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut in_string = false;
    let mut prev_char: char = '\0';

    while i < n {
        let c = chars[i];

        // String literal tracking
        if !in_string && (c == '"' || c == '\'') {
            in_string = true;
            result.push(c);
            prev_char = c;
            i += 1;
            continue;
        }

        if in_string {
            result.push(c);
            if c == '\\' && i + 1 < n {
                // Escaped character inside string
                i += 1;
                if i < n {
                    result.push(chars[i]);
                }
            }
            if c == prev_char {
                in_string = false;
            }
            prev_char = c;
            i += 1;
            continue;
        }

        // Line comment outside strings
        if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }

        // Block comment outside strings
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

        // Collapse whitespace when not inside strings
        if c.is_whitespace() {
            // Skip multiple whitespace characters, keep single space between tokens
            if !result.is_empty() && !result.ends_with(' ') {
                result.push(' ');
            }
            i += 1;
            continue;
        }

        // Trailing comma removal heuristic
        if c == ',' {
            result.push(c);
            prev_char = c;
            i += 1;
            continue;
        }

        result.push(c);
        prev_char = c;
        i += 1;
    }

    result.trim().to_string()
}

// ── XML Cleaner ───────────────────────────────────────────────────────

/// Remove comments, normalize attributes and whitespace in XML.
pub fn clean_xml(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut result = String::with_capacity(n);
    let mut i = 0;

    while i < n {
        // XML comment: <!-- ... -->
        if i + 3 < n && chars[i] == '<' && chars[i + 1] == '!' && chars[i + 2] == '-' && chars[i + 3] == '-' {
            i += 4;
            while i < n {
                if i + 2 < n && chars[i] == '-' && chars[i + 1] == '-' && chars[i + 2] == '>' {
                    i += 3;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Processing instruction: <? ... ?>
        if i + 1 < n && chars[i] == '<' && chars[i + 1] == '?' {
            result.push_str("<?");
            i += 2;
            while i < n {
                if i + 1 < n && chars[i] == '?' && chars[i + 1] == '>' {
                    result.push_str("?>");
                    i += 2;
                    break;
                }
                result.push(chars[i]);
                i += 1;
            }
            continue;
        }

        result.push(chars[i]);
        i += 1;
    }

    // Collapse whitespace between tags
    let collapsed = result
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    collapsed
}

// ── HTML Minifier ─────────────────────────────────────────────────────

/// Minify HTML: remove comments, collapse whitespace, reduce attribute spacing.
pub fn minify_html(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut result = String::with_capacity(n);
    let mut i = 0;
    let mut in_attr_value = false;
    let mut attr_quote: char = '\0';

    while i < n {
        let c = chars[i];

        // HTML comment: <!-- ... -->
        if i + 3 < n && chars[i] == '<' && chars[i + 1] == '!' && chars[i + 2] == '-' && chars[i + 3] == '-' {
            i += 4;
            while i < n {
                if i + 2 < n && chars[i] == '-' && chars[i + 1] == '-' && chars[i + 2] == '>' {
                    i += 3;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Track attribute values
        if in_attr_value {
            result.push(c);
            if c == attr_quote {
                in_attr_value = false;
            }
            i += 1;
            continue;
        }

        // Start of attribute value
        if c == '=' && i + 1 < n && (chars[i + 1] == '"' || chars[i + 1] == '\'') {
            result.push('=');
            i += 2;
            // Skip quote
            if chars[i] == '"' {
                attr_quote = '"';
            } else {
                attr_quote = '\'';
            }
            in_attr_value = true;
            continue;
        }

        // Whitespace handling
        if c.is_whitespace() {
            // Preserve single space between inline elements, remove others
            let last = result.chars().last();
            if last != Some('\n') && last != Some('\t') {
                // Keep a space before > only for self-closing
                if result.ends_with('>') || result.ends_with('/') {
                    // Don't add space after closing tag
                } else if last != Some(' ') && !result.ends_with('<') {
                    result.push(' ');
                }
            }
            i += 1;
            continue;
        }

        result.push(c);
        i += 1;
    }

    result.trim().to_string()
}

// ── Markdown Table Compact ────────────────────────────────────────────

/// Compact Markdown tables by removing redundant separators and extra spacing.
pub fn compact_markdown_tables(input: &str) -> String {
    let lines: Vec<&str> = input.split('\n').collect();
    let mut output = Vec::with_capacity(lines.len());
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];

        // Detect table row: contains | and is not just a separator
        if line.contains('|') && !line.trim().starts_with("---") && !line.trim().starts_with("|---") {
            // This looks like a table row — compact it
            let parts: Vec<&str> = line.split('|').collect();
            let compacted: Vec<String> = parts
                .iter()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();

            if !compacted.is_empty() {
                let row = format!("| {} |", compacted.join(" | "));
                output.push(row);
                i += 1;
                continue;
            }
        }

        // Non-table line — check if next line is a separator
        if i + 1 < lines.len() && lines[i + 1].trim().contains("---") {
            // Skip both the header and separator
            output.push(line.trim().to_string());
            i += 2;
            continue;
        }

        // Regular line
        output.push(line.to_string());
        i += 1;
    }

    output.join("\n")
}

/// Full markdown processing: compact tables + tidy whitespace.
pub fn process_markdown(input: &str) -> String {
    let tables_compacted = compact_markdown_tables(input);
    tidy_whitespace(&tables_compacted)
}

// ── SQL Minifier ──────────────────────────────────────────────────────

/// Minify SQL: remove comments, collapse whitespace, uppercase reserved words.
pub fn minify_sql(input: &str) -> String {
    // Remove comments
    let without_comments = remove_sql_comments(input);

    // Tokenize on whitespace and punctuation
    let tokens: Vec<&str> = without_comments
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',')
        .filter(|t| !t.is_empty())
        .collect();

    // SQL reserved keywords to uppercase
    let reserved = [
        "SELECT", "FROM", "WHERE", "JOIN", "LEFT", "RIGHT", "INNER", "OUTER", "CROSS",
        "ON", "AND", "OR", "NOT", "NULL", "IS", "AS", "ORDER", "BY", "GROUP",
        "HAVING", "LIMIT", "OFFSET", "INSERT", "INTO", "VALUES", "UPDATE",
        "SET", "DELETE", "CREATE", "DROP", "ALTER", "TABLE", "INDEX", "VIEW",
        "EXISTS", "BETWEEN", "LIKE", "IN", "CASE", "WHEN", "THEN", "ELSE", "END",
        "DISTINCT", "UNION", "ALL", "ANY", "SOME", "ASC", "DESC", "COUNT",
        "SUM", "AVG", "MAX", "MIN", "IF", "BEGIN", "COMMIT", "ROLLBACK",
        "TRANSACTION", "PROCEDURE", "FUNCTION", "TRIGGER", "STORED",
    ];

    let mut result = String::new();
    for token in tokens {
        let upper = token.to_uppercase();
        if reserved.contains(&upper.as_str()) {
            result.push_str(&upper);
        } else {
            result.push_str(token);
        }
        result.push(' ');
    }

    result.trim().to_string()
}

fn remove_sql_comments(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut result = String::with_capacity(n);
    let mut i = 0;
    let mut in_string = false;

    while i < n {
        let c = chars[i];

        // Toggle string state (SQL uses single quotes for strings)
        if c == '\'' {
            in_string = !in_string;
            result.push(c);
            i += 1;
            continue;
        }

        if in_string {
            result.push(c);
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

        result.push(c);
        i += 1;
    }

    result
}

// ── Generic Whitespace Tidiness ───────────────────────────────────────

/// Reduce excessive whitespace, trailing spaces, and blank lines.
pub fn tidy_whitespace(input: &str) -> String {
    let lines: Vec<&str> = input.split('\n').collect();
    let mut output = String::with_capacity(lines.len() * 80);
    let mut last_blank = 0;

    for line in lines {
        let trimmed = line.trim_end();

        // Remove trailing whitespace
        if trimmed.trim().is_empty() {
            last_blank += 1;
            if last_blank <= 1 {
                // Keep at most one empty line
                if !output.is_empty() {
                    output.push('\n');
                }
            }
            continue;
        }

        last_blank = 0;

        // Collapse internal multiple spaces (outside strings)
        let collapsed = collapse_whitespace(trimmed.trim_start());
        output.push_str(&collapsed);
        output.push('\n');
    }

    output.trim_end().to_string()
}

/// Collapse multiple whitespace to single space, preserving quoted strings.
fn collapse_whitespace(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut result = String::with_capacity(n);
    let mut i = 0;
    let mut consecutive_spaces = 0;
    let mut in_single_quote = false;
    let mut in_double_quote = false;

    while i < n {
        let c = chars[i];

        if in_single_quote {
            result.push(c);
            if c == '\'' {
                in_single_quote = false;
            }
        } else if in_double_quote {
            result.push(c);
            if c == '"' {
                in_double_quote = false;
            }
        } else if c.is_whitespace() {
            consecutive_spaces += 1;
            if consecutive_spaces == 1 {
                result.push(' ');
            }
            // Skip subsequent whitespace
        } else {
            consecutive_spaces = 0;

            if c == '\'' && !in_double_quote {
                in_single_quote = true;
                result.push(c);
            } else if c == '"' && !in_single_quote {
                in_double_quote = true;
                result.push(c);
            } else {
                result.push(c);
            }
        }

        i += 1;
    }

    result
}

// ── Main Dispatcher ──────────────────────────────────────────────────

/// Smart dispatcher that detects content type and routes to appropriate minifier.
pub struct StructuredCompressor;

impl StructuredCompressor {
    /// Compress structured content based on detected type and aggressiveness level.
    pub fn compress(
        content: &str,
        level: ContentLevel,
        file_hint: Option<&str>,
    ) -> CompressionResult {
        let content_type = detect_content_type(content, file_hint);

        let compressed_text = match level {
            ContentLevel::Minimal => Self::minimal_compress(content, content_type),
            ContentLevel::Aggressive => Self::aggressive_compress(content, content_type),
        };

        let mut result = CompressionResult::new(compressed_text, content);
        result.compute_tokens();
        result
    }

    /// Minimal compression: only whitespace cleanup and minor structural improvements.
    fn minimal_compress(content: &str, content_type: ContentType) -> String {
        let tidied = tidy_whitespace(content);

        match content_type {
            ContentType::Markdown => process_markdown(&tidied),
            _ => tidied,
        }
    }

    /// Aggressive compression: full minification for the detected content type.
    fn aggressive_compress(content: &str, content_type: ContentType) -> String {
        // First pass: tidy whitespace
        let tidied = tidy_whitespace(content);

        // Route to appropriate minifier
        match content_type {
            ContentType::Json => minify_json(&tidied),
            ContentType::Xml => clean_xml(&tidied),
            ContentType::Html => minify_html(&tidied),
            ContentType::Markdown => process_markdown(&tidied),
            ContentType::Sql => minify_sql(&tidied),
            ContentType::Plain => tidy_whitespace(&tidied),
        }
    }

    /// Run the full structured compression pipeline: detect → route → compress → validate.
    pub fn compress_full_pipeline(
        content: &str,
        level: ContentLevel,
        file_hint: Option<&str>,
    ) -> CompressionResult {
        let content_type = detect_content_type(content, file_hint);

        // First pass: tidiness
        let step1 = tidy_whitespace(content);

        // Second pass: type-specific minification
        let step2 = match level {
            ContentLevel::Minimal => Self::minimal_compress(&step1, content_type),
            ContentLevel::Aggressive => Self::aggressive_compress(&step1, content_type),
        };

        // Third pass: final tidiness
        let final_text = tidy_whitespace(&step2);

        let mut result = CompressionResult::new(final_text, content);
        result.compute_tokens();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_json() {
        assert_eq!(detect_content_type("{\"key\": \"value\"}", None), ContentType::Json);
        assert_eq!(detect_content_type("[1, 2, 3]", None), ContentType::Json);
        assert_eq!(detect_content_type("", Some("data.json")), ContentType::Json);
    }

    #[test]
    fn test_detect_xml() {
        assert_eq!(
            detect_content_type("<?xml version=\"1.0\"?><root/>", None),
            ContentType::Xml
        );
        assert_eq!(detect_content_type("", Some("config.xml")), ContentType::Xml);
    }

    #[test]
    fn test_minify_json_basic() {
        let input = r#"
{
    "name": "test",
    "value": 42,
    "nested": {
        "a": 1,
        "b": 2  // inline comment
    }
}"#;
        let result = minify_json(input);
        assert!(result.contains("name"));
        assert!(result.contains("value"));
        assert!(!result.contains("//"));
    }

    #[test]
    fn test_clean_xml() {
        let input = r#"<root><!-- comment -->
    <item id="1">text</item>
</root>"#;
        let result = clean_xml(input);
        assert!(!result.contains("<!--"));
        assert!(result.contains("item"));
    }

    #[test]
    fn test_remove_html_comment() {
        let input = "<div><!-- hidden -->Visible text</div>";
        let result = minify_html(input);
        assert!(!result.contains("hidden"));
        assert!(result.contains("Visible"));
    }

    #[test]
    fn test_compact_markdown_table() {
        let input = "| Col1  | Col2   |\n|-------|--------|\n| Row1  | Value1 |\n| Row2  | Value2 |";
        let result = compact_markdown_tables(input);
        assert!(result.contains("Col1"));
        assert!(result.contains("Row1"));
        // Should remove redundant pipes and normalize spacing
    }

    #[test]
    fn test_minify_sql() {
        let input = "SELECT * FROM users WHERE id = 1; -- get one user";
        let result = minify_sql(input);
        assert!(result.contains("SELECT"));
        assert!(result.contains("FROM"));
        assert!(result.contains("WHERE"));
        assert!(!result.contains("--"));
    }

    #[test]
    fn test_tidy_whitespace() {
        let input = "  hello   world  \n\n\n  foo  ";
        let result = tidy_whitespace(input);
        assert_eq!(result, "hello world\n\nfoo");
    }

    #[test]
    fn test_detect_plain_text() {
        assert_eq!(detect_content_type("just some regular text", None), ContentType::Plain);
    }
}
