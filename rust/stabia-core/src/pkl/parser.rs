use serde_json::Value;

pub fn parse_pkl(text: &str) -> anyhow::Result<Value> {
    let buf: Box<[u8]> = text.as_bytes().into();
    let mut pos = Position::new(buf);
    skip_comments_and_whitespace(&mut pos);
    let result = parse_value(&mut pos)?;
    skip_comments_and_whitespace(&mut pos);
    if !pos.is_at_end() {
        anyhow::bail!(
            "PKL parsing error at byte {}: unexpected content after top-level value",
            pos.offset
        );
    }
    Ok(result)
}

struct Position {
    /// Owned backing store; Position never outlives the vec it points into,
    /// so &'static [u8] is sound via cast (lifetime elision trick).
    input: Box<[u8]>,
    offset: usize,
}

impl Position {
    fn new(input: Box<[u8]>) -> Self {
        Self { input, offset: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.input.get(self.offset).copied()
    }

    fn peek_n(&self, n: usize) -> Option<&[u8]> {
        self.input.get(self.offset..self.offset + n)
    }

    fn advance(&mut self) {
        self.offset += 1;
    }

    fn advance_by(&mut self, n: usize) {
        self.offset += n;
    }

    fn is_at_end(&self) -> bool {
        self.offset >= self.input.len()
    }

    fn expect(&mut self, expected: &[u8]) -> Result<(), String> {
        let len = expected.len();
        if self.peek_n(len) == Some(expected) {
            self.advance_by(len);
            Ok(())
        } else {
            let got_bytes = &self.input[self.offset..self.offset.min(self.input.len())];
            Err(format!(
                "Expected {:?}, got {:?}",
                expected,
                std::str::from_utf8(got_bytes).unwrap_or("<invalid utf8>")
            ))
        }
    }

    fn read_as_while<F: FnMut(u8) -> bool>(&mut self, mut f: F) -> Vec<u8> {
        let start = self.offset;
        while let Some(byte) = self.input.get(self.offset) {
            if !f(*byte) { break; }
            self.offset += 1;
        }
        self.input[start..self.offset].to_vec()
    }

    /// Return a reference-backed view for contexts where the caller knows the
    /// data will not be accessed after the position advances.  Only safe to use
    /// immediately — do NOT store the returned slice across further reads.
    #[inline]
    fn read_while_ref<F: FnMut(u8) -> bool>(&mut self, mut f: F) -> &'static [u8] {
        let start = self.offset;
        while let Some(byte) = self.input.get(self.offset) {
            if !f(*byte) { break; }
            self.offset += 1;
        }
        // SAFETY: `start..self.offset` is within `self.input`, which lives at
        // least as long as `&mut self`.  We return a `'static` reference via
        // transmute so that the wider API (e.g. `expect` accepting `[u8]`) can
        // consume it.  The reference must not escape the scope that also holds
        // `&mut Position`.
        let slice = &self.input[start..self.offset];
        unsafe { std::mem::transmute::<&[u8], &'static [u8]>(slice) }
    }
}

fn skip_comments_and_whitespace(pos: &mut Position) {
    loop {
        skip_whitespace(pos);

        if pos.peek_n(2) == Some(b"//") {
            pos.advance_by(2);
            while let Some(byte) = pos.peek() {
                if byte == b'\n' || byte == b'\r' { break; }
                pos.advance();
            }
            if pos.peek() == Some(b'\r') { pos.advance(); }
            if pos.peek() == Some(b'\n') { pos.advance(); }
        } else if pos.peek_n(2) == Some(b"/*") {
            pos.advance_by(2);
            while pos.peek().is_some() {
                if pos.peek_n(2) == Some(b"*/") {
                    pos.advance_by(2);
                    break;
                }
                pos.advance();
            }
        } else {
            break;
        }
    }
}

fn skip_whitespace(pos: &mut Position) {
    pos.read_as_while(|b| b == b' ' || b == b'\t' || b == b'\n' || b == b'\r');
}

fn parse_value(pos: &mut Position) -> anyhow::Result<Value> {
    skip_comments_and_whitespace(pos);
    match pos.peek() {
        Some(b'{') => parse_object(pos).map(Value::Object),
        Some(b'[') => parse_array(pos).map(Value::Array),
        Some(b'"') => parse_string_literal(pos).map(Value::String),
        Some(b'\'') => parse_single_quoted_string(pos).map(Value::String),
        _ => parse_primitive(pos),
    }
}

fn parse_object(pos: &mut Position) -> anyhow::Result<serde_json::Map<String, Value>> {
    pos.expect(b"{")?;
    skip_comments_and_whitespace(pos);

    let mut map = serde_json::Map::new();

    loop {
        skip_comments_and_whitespace(pos);

        if pos.peek() == Some(b'}') {
            pos.advance();
            return Ok(map);
        }

        let key = if pos.peek() == Some(b'"') {
            pos.advance();
            parse_double_quoted_string(pos)?
        } else if let Some(ident) = read_identifier(pos) {
            String::from_utf8(ident).map_err(|e| e.to_string())
        } else {
            anyhow::bail!("Expected string key or identifier at byte {}", pos.offset);
        };

        skip_comments_and_whitespace(pos);
        pos.expect(b":")?;
        skip_comments_and_whitespace(pos);

        let value = parse_value(pos)?;
        map.insert(key, value);

        skip_comments_and_whitespace(pos);

        if pos.peek() == Some(b',') {
            pos.advance();
            continue;
        } else if pos.peek() == Some(b'}') {
            pos.advance();
            return Ok(map);
        } else {
            anyhow::bail!(
                "Expected ',' or '}}' at byte {}, got {:?}",
                pos.offset,
                pos.peek()
            );
        }
    }
}

fn parse_array(pos: &mut Position) -> anyhow::Result<Vec<Value>> {
    pos.expect(b"[")?;
    skip_comments_and_whitespace(pos);

    let mut items = Vec::new();

    loop {
        skip_comments_and_whitespace(pos);

        if pos.peek() == Some(b']') {
            pos.advance();
            return Ok(items);
        }

        items.push(parse_value(pos)?);

        skip_comments_and_whitespace(pos);

        if pos.peek() == Some(b',') {
            pos.advance();
            continue;
        } else if pos.peek() == Some(b']') {
            pos.advance();
            return Ok(items);
        } else {
            anyhow::bail!(
                "Expected ',' or ']' at byte {}, got {:?}",
                pos.offset,
                pos.peek()
            );
        }
    }
}

fn parse_string_literal(pos: &mut Position) -> anyhow::Result<String> {
    pos.expect(b"\"")?;
    let s = parse_double_quoted_string(pos)?;
    pos.expect(b"\"")?;
    Ok(s)
}

fn parse_double_quoted_string(pos: &mut Position) -> Result<String, String> {
    let mut s = String::new();
    loop {
        let byte = pos.peek().ok_or_else(|| {
            format!("Unterminated string at byte {}", pos.offset)
        })?;
        if byte == b'"' { break; }
        if byte == b'\\' {
            pos.advance();
            let next = pos.peek().ok_or_else(|| {
                format!("Unterminated escape at byte {}", pos.offset)
            })?;
            match next {
                b'"' => s.push('"'),
                b'\\' => s.push('\\'),
                b'/' => s.push('/'),
                b'n' => s.push('\n'),
                b'r' => s.push('\r'),
                b't' => s.push('\t'),
                b'u' => {
                    let hex_bytes = pos.read_as_while(u8::is_ascii_hexdigit);
                    if hex_bytes.len() != 4 {
                        let bad = String::from_utf8_lossy(&hex_bytes);
                        return Err(format!(
                            "Unicode escape must be 4 hex digits, got \\u{}",
                            bad
                        ));
                    }
                    let hex_str = String::from_utf8(hex_bytes)
                        .map_err(|_| "Invalid UTF-8 in unicode escape".to_string())?;
                    let codepoint = u32::from_str_radix(&hex_str, 16)
                        .map_err(|_| {
                            format!("Invalid hex in \\u{} at byte {}", hex_str, pos.offset)
                        })?;
                    if let Some(ch) = char::from_u32(codepoint) {
                        s.push(ch);
                    } else {
                        return Err(format!(
                            "Invalid unicode escape \\u{} at byte {}",
                            hex_str, pos.offset
                        ));
                    }
                }
                _ => {
                    s.push(char::from(next));
                }
            }
        } else {
            s.push(byte as char);
        }
        pos.advance();
    }
    Ok(s)
}

fn parse_single_quoted_string(pos: &mut Position) -> Result<String, String> {
    pos.expect(b"'")?;
    let mut s = String::new();
    loop {
        let byte = pos.peek().ok_or_else(|| {
            format!("Unterminated string at byte {}", pos.offset)
        })?;
        if byte == b'\'' {
            pos.advance();
            break;
        }
        if byte == b'\\' {
            pos.advance();
            let next = pos.peek().ok_or_else(|| {
                format!("Unterminated escape at byte {}", pos.offset)
            })?;
            match next {
                b'"' => s.push('"'),
                b'\\' => s.push('\\'),
                b'n' => s.push('\n'),
                b'r' => s.push('\r'),
                b't' => s.push('\t'),
                _ => {
                    s.push(char::from(next));
                }
            }
        } else {
            s.push(byte as char);
        }
        pos.advance();
    }
    Ok(s)
}

fn read_identifier(pos: &mut Position) -> Option<Vec<u8>> {
    let bytes = pos.read_as_while(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if bytes.is_empty() { None } else { Some(bytes) }
}

fn parse_primitive(pos: &mut Position) -> anyhow::Result<Value> {
    skip_comments_and_whitespace(pos);

    if pos.peek_n(4) == Some(b"null") {
        let ident = read_identifier(pos);
        if ident.as_ref().map(|b| b.as_slice()) == Some(b"null") {
            return Ok(Value::Null);
        }
        // Not an exact match — rewind.
        if let Some(id) = ident {
            pos.offset -= id.len();
        }
    }

    if pos.peek() == Some(b'~') {
        pos.advance();
        return Ok(Value::Null);
    }

    if let Some(v) = try_match_keyword(pos, b"true") { return Ok(Value::Bool(v)); }
    if let Some(v) = try_match_keyword(pos, b"false") { return Ok(Value::Bool(v)); }

    if let Some(num_text) = try_parse_number(pos) {
        let num_str = String::from_utf8(num_text)
            .map_err(|e| anyhow::anyhow!("Invalid UTF-8 in number at byte {}: {}", pos.offset, e))?;
        if let Ok(n) = num_str.parse::<i64>() {
            return Ok(Value::Number(n.into()));
        }
        if let Ok(f) = num_str.parse::<f64>() {
            if let Some(n) = serde_json::Number::from_f64(f) {
                return Ok(Value::Number(n));
            }
        }
    }

    if let Some(ident) = read_identifier(pos) {
        let text = String::from_utf8(ident)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        anyhow::bail!(
            "Unexpected bare identifier '{}' at byte {}. Expected a quoted string, number, boolean, null, '{{', or '['.",
            text,
            pos.offset - text.len()
        );
    }

    anyhow::bail!("Unexpected character at byte {}", pos.offset);
}

fn try_match_keyword(pos: &mut Position, keyword: &[u8]) -> Option<bool> {
    if pos.peek_n(keyword.len()) != Some(keyword) {
        return None;
    }
    let ident = read_identifier(pos);

    if ident.as_ref().map(|v| v.len()) != Some(keyword.len()) {
        if let Some(id) = ident {
            pos.offset -= id.len();
        }
        return None;
    }
    Some(keyword == b"true")
}

fn try_parse_number(pos: &mut Position) -> Option<Vec<u8>> {
    let start = pos.offset;

    if pos.peek() == Some(b'-') {
        pos.advance();
    }

    let int_start = pos.offset;
    let int_bytes = pos.read_as_while(u8::is_ascii_digit);

    if pos.peek() == Some(b'.') {
        pos.advance();
        let frac_start = pos.offset;
        let frac_bytes = pos.read_as_while(u8::is_ascii_digit);

        if !int_bytes.is_empty() && !frac_bytes.is_empty() {
            return Some(pos.input[start..pos.offset].to_vec());
        }
    }

    if let Some(b'e') | Some(b'E') = pos.peek() {
        pos.advance();
        if pos.peek() == Some(b'+') || pos.peek() == Some(b'-') {
            pos.advance();
        }
        let exp_start = pos.offset;
        pos.read_as_while(u8::is_ascii_digit);
        if pos.offset == exp_start {
            pos.offset = start;
            return None;
        }
        return Some(pos.input[start..pos.offset].to_vec());
    }

    if !int_bytes.is_empty() {
        Some(pos.input[start..pos.offset].to_vec())
    } else {
        pos.offset = start;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_parse_simple_object() {
        let input = r#"{ name: "Stabia", version: 1, enabled: true, description: null }"#;
        let result = parse_pkl(input).expect("Parse simple object");
        assert_eq!(result["name"], json!("Stabia"));
        assert_eq!(result["version"], json!(1));
        assert_eq!(result["enabled"], json!(true));
        assert!(result["description"].is_null());
    }

    #[test]
    fn test_parse_array() {
        let input = r#"[1, 2, 3, "hello", true, null]"#;
        let result = parse_pkl(input).expect("Parse array");
        assert_eq!(result, json!([1, 2, 3, "hello", true, null]));
    }

    #[test]
    fn test_parse_nested_structure() {
        let input = r#"
countries: [
    { code: "IT", label: "Italy", active: true },
    { code: "US", label: "United States", active: false }
]
global_negative_keywords: ["invoice", "order"]
"#;
        let result = parse_pkl(input).expect("Parse nested");
        assert_eq!(result["countries"][0]["code"], json!("IT"));
        assert_eq!(result["countries"][1]["label"], json!("United States"));
        assert_eq!(result["global_negative_keywords"][0], json!("invoice"));
    }

    #[test]
    fn test_parse_with_comments() {
        let input = r#"
{

    name: "Test",

    value: 42
}
"#;
        let result = parse_pkl(input).expect("Parse with comments");
        assert_eq!(result["name"], json!("Test"));
        assert_eq!(result["value"], json!(42));
    }

    #[test]
    fn test_parse_floats() {
        let input = r#"values: [3.14, -2.5, 1e10, 1.5E-3]"#;
        let result = parse_pkl(input).expect("Parse floats");
        assert!((result["values"][0].as_f64().unwrap() - 3.14).abs() < f64::EPSILON);
        assert!((result["values"][1].as_f64().unwrap() - (-2.5)).abs() < f64::EPSILON);
        assert!((result["values"][2].as_f64().unwrap() - 1e10).abs() < f64::EPSILON);
        assert!((result["values"][3].as_f64().unwrap() - 1.5e-3).abs() < f64::EPSILON);
    }

    #[test]
    fn test_parse_escaped_strings() {
        let input = r#"{msg: "line\nbreak\ttab\\"}"#;
        let result = parse_pkl(input).expect("Parse escaped strings");
        assert_eq!(result["msg"], json!("line\nbreak\ttab\\"));
    }

    #[test]
    fn test_parse_unicode_escape() {
        let input = r#"{emoji: "\u0048\u0065\u006c\u006c\u006f"}"#;
        let result = parse_pkl(input).expect("Parse unicode escape");
        assert_eq!(result["emoji"], json!("Hello"));
    }

    #[test]
    fn test_parse_trailing_commas() {
        let input = r#"{a: 1, b: 2, c: 3,}"#;
        let result = parse_pkl(input).expect("Parse trailing commas");
        assert_eq!(result["c"], json!(3));
    }

    #[test]
    fn test_parse_single_quoted_strings() {
        let input = r#"{msg: 'hello world'}"#;
        let result = parse_pkl(input).expect("Parse single quoted");
        assert_eq!(result["msg"], json!("hello world"));
    }

    #[test]
    fn test_parse_tilde_as_null() {
        let input = r#"{x: ~}"#;
        let result = parse_pkl(input).expect("Parse tilde null");
        assert!(result["x"].is_null());
    }

    #[test]
    fn test_roundtrip_complex_rules() {
        let input = r#"
countries: [
    {
        code: "IT",
        label: "Italy",
        rules: [
            {
                category: "Email",
                pattern: "[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}",
                baseWeight: 15,
                validatorName: "",
                contextKeywords: [],
                isHighConfidence: true,
                complianceTags: ["GDPR"],
                requiresContext: false,
                negativeKeywords: null
            }
        ]
    },
    {
        code: "US",
        label: "United States",
        rules: [
            {
                category: "Credit Card",
                pattern: "\d{4}[- ]?\d{4}[- ]?\d{4}[- ]?\d{4}",
                baseWeight: 75,
                validatorName: "LUHN",
                contextKeywords: ["payment", "card"],
                isHighConfidence: false,
                complianceTags: ["PCI-DSS"],
                requiresContext: true,
                negativeKeywords: ["receipt"]
            }
        ]
    }
]
global_negative_keywords: ["invoice", "order", "reference"]
"#;
        let result = parse_pkl(input).expect("Parse complex rules");
        assert_eq!(result["countries"].as_array().unwrap().len(), 2);
        assert_eq!(result["countries"][0]["code"], json!("IT"));
        assert_eq!(result["countries"][0]["rules"].as_array().unwrap().len(), 1);
        assert_eq!(result["countries"][0]["rules"][0]["baseWeight"], json!(15));
        assert_eq!(result["global_negative_keywords"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn test_bare_null_not_a_word() {
        let result = parse_pkl(r#"{state: nullified}"#);
        assert!(result.is_err(), "Should fail on bare word starting with null");
    }

    #[test]
    fn test_parse_invalid_unclosed_string() {
        let result = parse_pkl(r#"{msg: "unterminated}"#);
        assert!(result.is_err(), "Should fail on unterminated string");
    }

    #[test]
    fn test_parse_invalid_garbage_after_value() {
        let result = parse_pkl(r#"{"key": "value"} extra_stuff"#);
        assert!(result.is_err(), "Should fail on garbage after value");
    }
}
