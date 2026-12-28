//! Tool calling and reasoning for models that answer in plain text: the prompt that describes the
//! tools, the splitting of a streamed reply, and the parsing of the calls written in it.

use serde_json::{Map, Value};

use crate::llm::models::{ToolCall, ToolDefinition};

/// System prompt section describing the tools.
pub(crate) fn tool_prompt(tools: &[ToolDefinition]) -> String {
    let mut out = String::from(
        "# Tools\nYou can call tools. To call one, write EXACTLY this and nothing after it:\n\
         <tool_call>{\"name\": \"TOOL_NAME\", \"arguments\": {\"param\": \"value\"}}</tool_call>\n\
         You may write several <tool_call> blocks in one answer. Results come back in <tool_response> blocks.\n\
         Never invent a tool result; wait for it. When no tool is needed, answer normally.\n\n\
         Available tools (JSON schema of the arguments):\n",
    );
    for t in tools {
        let description: String = t.description.split_whitespace().collect::<Vec<_>>().join(" ");
        let description: String = description.chars().take(600).collect();
        out.push_str(&format!("- {}: {description}\n  arguments: {}\n", t.name, t.parameters));
    }
    out
}

#[derive(Debug, PartialEq)]
pub(crate) enum Piece {
    Text(String),
    Thinking(String),
}

const OPEN_THINK: &str = "<think>";
const CLOSE_THINK: &str = "</think>";
const CALL_MARKERS: [&str; 5] = ["<tool_call", "<function", "```json", "```tool", "[TOOL_CALL"];

/// Splits a reply as it streams: thinking apart from text, and everything from the first tool
/// call on is held until the end.
pub(crate) struct ReplySplitter {
    pending: String,
    in_think: bool,
    holding: bool,
    markers: Vec<&'static str>,
}

impl ReplySplitter {
    /// `in_think` is set when the chat template already opened the reasoning block.
    pub fn new(in_think: bool, with_tools: bool) -> Self {
        let mut markers = vec![OPEN_THINK, CLOSE_THINK];
        if with_tools {
            markers.extend(CALL_MARKERS);
        }
        Self {
            pending: String::new(),
            in_think,
            holding: false,
            markers,
        }
    }

    pub fn push(&mut self, piece: &str) -> Vec<Piece> {
        self.pending.push_str(piece);
        let mut out = Vec::new();
        while !self.holding {
            if self.in_think {
                match self.pending.find(CLOSE_THINK) {
                    Some(end) => {
                        push_piece(&mut out, Piece::Thinking(self.pending[..end].to_string()));
                        self.pending.drain(..end + CLOSE_THINK.len());
                        self.in_think = false;
                        continue;
                    }
                    None => {
                        let cut = self.safe_cut(&[CLOSE_THINK]);
                        push_piece(&mut out, Piece::Thinking(self.pending.drain(..cut).collect()));
                        break;
                    }
                }
            }
            let first = self
                .markers
                .iter()
                .filter_map(|m| self.pending.find(m).map(|at| (at, *m)))
                .min();
            match first {
                None => {
                    let cut = self.safe_cut(&self.markers);
                    push_piece(&mut out, Piece::Text(self.pending.drain(..cut).collect()));
                    break;
                }
                Some((at, marker)) => {
                    push_piece(&mut out, Piece::Text(self.pending.drain(..at).collect()));
                    if marker == OPEN_THINK || marker == CLOSE_THINK {
                        self.pending.drain(..marker.len());
                        self.in_think = marker == OPEN_THINK;
                    } else {
                        self.holding = true;
                    }
                }
            }
        }
        out
    }

    /// How much of `pending` cannot be the start of a marker.
    fn safe_cut(&self, markers: &[&str]) -> usize {
        self.pending
            .char_indices()
            .map(|(at, _)| at)
            .find(|&at| {
                let tail = &self.pending[at..];
                markers.iter().any(|m| m.starts_with(tail))
            })
            .unwrap_or(self.pending.len())
    }

    /// What is left at the end of the reply, and the calls it contains.
    pub fn finish(self) -> (Vec<Piece>, Vec<ToolCall>) {
        let mut out = Vec::new();
        if self.in_think {
            push_piece(&mut out, Piece::Thinking(self.pending));
            return (out, Vec::new());
        }
        if !self.holding {
            push_piece(&mut out, Piece::Text(self.pending));
            return (out, Vec::new());
        }
        let calls = parse_tool_calls(&self.pending);
        if calls.is_empty() {
            push_piece(&mut out, Piece::Text(self.pending));
        } else if let Some(at) = ["</tool_call>", "</function>"]
            .iter()
            .filter_map(|t| self.pending.rfind(t).map(|at| at + t.len()))
            .max()
        {
            push_piece(&mut out, Piece::Text(self.pending[at..].trim().to_string()));
        }
        (out, calls)
    }
}

fn push_piece(out: &mut Vec<Piece>, piece: Piece) {
    let (Piece::Text(s) | Piece::Thinking(s)) = &piece;
    if !s.is_empty() {
        out.push(piece);
    }
}

/// Reads the calls of a reply in the formats local models write.
pub(crate) fn parse_tool_calls(text: &str) -> Vec<ToolCall> {
    let mut calls: Vec<(String, Value)> = Vec::new();

    for block in text.split("<tool_call>").skip(1) {
        let body = block.split("</tool_call>").next().unwrap_or(block).trim();
        if let Some(call) = json_call(body)
            .or_else(|| function_calls(body).into_iter().next())
            .or_else(|| arg_key_call(body))
        {
            calls.push(call);
        }
    }
    if calls.is_empty() {
        for fence in ["```json", "```tool_call", "```tool"] {
            for block in text.split(fence).skip(1) {
                calls.extend(json_call(block.split("```").next().unwrap_or(block).trim()));
            }
            if !calls.is_empty() {
                break;
            }
        }
    }
    if calls.is_empty() {
        calls = function_calls(text);
    }
    if calls.is_empty() {
        if let Some((_, list)) = text.split_once("[TOOL_CALLS]") {
            if let Some(Value::Array(items)) = first_json(list.trim()) {
                calls.extend(items.iter().filter_map(call_of));
            }
        }
    }
    if calls.is_empty() && text.trim_start().starts_with("{\"name\"") {
        calls.extend(json_call(text.trim()));
    }

    calls
        .into_iter()
        .map(|(name, arguments)| ToolCall {
            id: format!("local_{}", uuid::Uuid::new_v4().simple()),
            name,
            arguments,
        })
        .collect()
}

fn first_json(text: &str) -> Option<Value> {
    serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .next()?
        .ok()
}

fn json_call(body: &str) -> Option<(String, Value)> {
    if !body.starts_with('{') {
        return None;
    }
    let value = first_json(body)
        .or_else(|| first_json(&close_brackets(body)))
        .or_else(|| first_json(&close_brackets(&tidy(body))))?;
    call_of(&value)
}

/// The usual slips of a small model: a Windows path with single backslashes, a quote left behind
/// a number, a comma before a closer.
fn tidy(body: &str) -> String {
    let patterns = (
        regex::Regex::new(r#"\\\\|\\["/bfnrt]|\\u[0-9a-fA-F]{4}|\\"#),
        regex::Regex::new(r#"(:\s*(?:-?\d+(?:\.\d+)?|true|false|null))"(\s*[,}\]])"#),
        regex::Regex::new(r",(\s*[}\]])"),
    );
    let (Ok(backslash), Ok(quote), Ok(comma)) = patterns else {
        return body.to_string();
    };
    let body = backslash.replace_all(body, |found: &regex::Captures| {
        if &found[0] == "\\" { "\\\\".to_string() } else { found[0].to_string() }
    });
    let body = quote.replace_all(&body, "$1$2");
    comma.replace_all(&body, "$1").into_owned()
}

/// Where a run of twelve or more numbered words with one stem (Trash2, Trash3, Trash4…) begins in
/// the last stretch of a reply: a small model that started counting will not stop by itself.
pub(crate) fn runaway_start(text: &str) -> Option<usize> {
    let mut from = text.len().saturating_sub(1500);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    // Built once: this is asked at every token.
    static NUMBERED: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"([A-Za-z_]{3,})\d{1,4}").ok());
    let numbered = NUMBERED.as_ref()?;
    let (mut start, mut count, mut end, mut stem) = (0, 0, 0, "");
    for found in numbered.captures_iter(&text[from..]) {
        let (all, word) = (found.get(0)?, found.get(1)?.as_str());
        let near = count > 0 && all.start() - end <= 2 && word == stem;
        if near {
            count += 1;
        } else {
            (start, count, stem) = (from + all.start(), 1, word);
        }
        end = all.end();
        if count >= 12 {
            return Some(start);
        }
    }
    None
}

/// Appends the closers a model forgot. Text cut inside a string stays unreadable on purpose.
fn close_brackets(text: &str) -> String {
    let mut stack = Vec::new();
    let (mut in_string, mut escaped) = (false, false);
    for c in text.chars() {
        if in_string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                stack.pop();
            }
            _ => {}
        }
    }
    let mut out = text.to_string();
    if !in_string {
        out.extend(stack.into_iter().rev());
    }
    out
}

fn call_of(value: &Value) -> Option<(String, Value)> {
    let value = value.get("function").filter(|f| f.is_object()).unwrap_or(value);
    let name = value.get("name")?.as_str().filter(|n| !n.is_empty())?;
    let arguments = ["arguments", "parameters", "args"]
        .iter()
        .find_map(|k| value.get(*k));
    let arguments = match arguments {
        Some(Value::String(s)) => serde_json::from_str(s).ok()?,
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Object(Map::new()),
    };
    Some((name.to_string(), arguments))
}

/// A parameter written as bare text: JSON when it parses as one, a string otherwise.
fn loose_value(raw: &str) -> Value {
    let v = raw.trim();
    serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_string()))
}

/// `<function=name><parameter=key>value</parameter></function>`
fn function_calls(text: &str) -> Vec<(String, Value)> {
    let pattern = regex::Regex::new(r#"(?s)<function(?:=|\s+name=)"?([\w.\-]+)"?\s*>(.*?)</function>"#);
    let parameter = regex::Regex::new(
        r#"(?s)<param(?:eter)?(?:=|\s+name=)"?([\w.\-]+)"?\s*>(.*?)</param(?:eter)?>"#,
    );
    let (Ok(pattern), Ok(parameter)) = (pattern, parameter) else {
        return Vec::new();
    };
    pattern
        .captures_iter(text)
        .map(|c| {
            let args: Map<String, Value> = parameter
                .captures_iter(&c[2])
                .map(|p| (p[1].to_string(), loose_value(&p[2])))
                .collect();
            (c[1].to_string(), Value::Object(args))
        })
        .collect()
}

/// `name<arg_key>k</arg_key><arg_value>v</arg_value>`
fn arg_key_call(body: &str) -> Option<(String, Value)> {
    let name = body.split("<arg_key>").next()?.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || "_.-".contains(c)) {
        return None;
    }
    let pair = regex::Regex::new(r"(?s)<arg_key>(.*?)</arg_key>\s*<arg_value>(.*?)</arg_value>").ok()?;
    let args: Map<String, Value> = pair
        .captures_iter(body)
        .map(|p| (p[1].trim().to_string(), loose_value(&p[2])))
        .collect();
    (!args.is_empty()).then(|| (name.to_string(), Value::Object(args)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(pieces: &[&str], in_think: bool) -> (String, String, Vec<ToolCall>) {
        let mut splitter = ReplySplitter::new(in_think, true);
        let mut out: Vec<Piece> = pieces.iter().flat_map(|p| splitter.push(p)).collect();
        let (rest, calls) = splitter.finish();
        out.extend(rest);
        let (mut text, mut thinking) = (String::new(), String::new());
        for piece in out {
            match piece {
                Piece::Text(t) => text.push_str(&t),
                Piece::Thinking(t) => thinking.push_str(&t),
            }
        }
        (text, thinking, calls)
    }

    #[test]
    fn slips_are_repaired_and_counting_is_noticed() {
        let calls = parse_tool_calls(r#"<tool_call>{"name":"read","arguments":{"path":"C:\sorgenti\x","offset":5",}}</tool_call>"#);
        assert_eq!(calls[0].arguments["path"], "C:\\sorgenti\\x");
        assert_eq!(calls[0].arguments["offset"], 5);
        let counting: String = (1..20).map(|n| format!("Trash{n}|")).collect();
        assert_eq!(runaway_start(&format!("ok {counting}")), Some(3));
        assert_eq!(runaway_start("step1, step2 and then x86 utf8 sha256"), None);
    }

    #[test]
    fn markers_split_across_pieces() {
        let (text, thinking, calls) = run(
            &["<thi", "nk>why</th", "ink>ok <tool", "_call>{\"name\":\"read\",\"arguments\":{\"p\":\"é\"}}</tool_call>"],
            false,
        );
        assert_eq!((text.as_str(), thinking.as_str()), ("ok ", "why"));
        assert_eq!(calls[0].name, "read");
        assert_eq!(calls[0].arguments["p"], "é");
    }

    #[test]
    fn other_formats() {
        let calls = parse_tool_calls("<tool_call><function=read><parameter=path>a.rs</parameter></function></tool_call>");
        assert_eq!(calls[0].arguments["path"], "a.rs");
        let calls = parse_tool_calls("<tool_call>read<arg_key>path</arg_key><arg_value>a</arg_value></tool_call>");
        assert_eq!(calls[0].arguments["path"], "a");
        let calls = parse_tool_calls("<tool_call>{\"name\":\"x\",\"arguments\":{\"a\":1}</tool_call>");
        assert_eq!(calls[0].arguments["a"], 1);
    }

    #[test]
    fn plain_text_that_looks_like_a_marker_is_kept() {
        let (text, _, calls) = run(&["a < b and ", "```json\n[1]\n```"], false);
        assert_eq!(text, "a < b and ```json\n[1]\n```");
        assert!(calls.is_empty());
    }
}
