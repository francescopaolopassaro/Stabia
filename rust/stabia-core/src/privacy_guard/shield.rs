//! Keeps personal data and secrets on this computer: they are replaced by placeholders in what
//! goes to the model, and put back in what comes from it. The rules are the user's to change,
//! in `privacy.json`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::detector::{self, Rule};
use super::PrivacySession;
use crate::llm::{ChatMessage, LlmProvider, LlmStream, LlmStreamChunk, ProviderError, ToolDefinition};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomRule {
    pub category: String,
    /// Regular expression. With a group named `value`, only that part is hidden.
    pub pattern: String,
}

/// `privacy.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    pub enabled: bool,
    /// Built-in categories to leave alone.
    pub disabled: Vec<String>,
    /// Values that may always be sent.
    pub allow: Vec<String>,
    pub rules: Vec<CustomRule>,
}

#[derive(Default)]
struct State {
    config: PrivacyConfig,
    /// The user's own, compiled.
    custom: Vec<Rule>,
}

pub struct Shield {
    file: Option<PathBuf>,
    state: RwLock<State>,
    session: PrivacySession,
}

fn compile(config: &PrivacyConfig) -> Result<Vec<Rule>, String> {
    config.rules.iter().map(|r| Rule::custom(&r.category, &r.pattern)).collect()
}

impl Shield {
    /// A shield kept in memory only.
    pub fn new(config: PrivacyConfig) -> Result<Self, String> {
        let custom = compile(&config)?;
        Ok(Self { file: None, state: RwLock::new(State { config, custom }), session: PrivacySession::new() })
    }

    /// Reads `privacy.json` of `home`; switched off when there is none.
    pub fn open(home: &Path) -> Result<Self, String> {
        let file = home.join("privacy.json");
        let mut shield = Self::new(PrivacyConfig::default())?;
        shield.file = Some(file);
        shield.reload()?;
        Ok(shield)
    }

    /// Takes up what was changed in the file.
    pub fn reload(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let config = match std::fs::read_to_string(file) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("privacy.json: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => PrivacyConfig::default(),
            Err(e) => return Err(format!("privacy.json: {e}")),
        };
        let custom = compile(&config)?;
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = State { config, custom };
        Ok(())
    }

    pub fn config(&self) -> PrivacyConfig {
        self.state.read().unwrap_or_else(|e| e.into_inner()).config.clone()
    }

    pub fn enabled(&self) -> bool {
        self.state.read().unwrap_or_else(|e| e.into_inner()).config.enabled
    }

    /// Changes the settings and keeps them. Nothing changes when a rule is not valid.
    pub fn change(&self, edit: impl FnOnce(&mut PrivacyConfig)) -> Result<(), String> {
        let mut config = self.config();
        edit(&mut config);
        let custom = compile(&config)?;
        if let Some(file) = &self.file {
            let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(file, text).map_err(|e| format!("privacy.json: {e}"))?;
        }
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = State { config, custom };
        Ok(())
    }

    /// How many different values have been hidden so far.
    pub fn hidden(&self) -> usize {
        self.session.get_all().len()
    }

    pub fn categories(&self) -> Vec<(String, usize)> {
        let mut counts = std::collections::BTreeMap::new();
        for entry in self.session.get_all().into_values() {
            *counts.entry(entry.category).or_insert(0) += 1;
        }
        counts.into_iter().collect()
    }

    pub fn mask(&self, text: &str) -> String {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        if !state.config.enabled {
            return text.to_string();
        }
        let allowed = |value: &str| state.config.allow.iter().any(|a| a.eq_ignore_ascii_case(value));
        let rules = state
            .custom
            .iter()
            .chain(detector::library())
            .filter(|r| !state.config.disabled.iter().any(|d| d.eq_ignore_ascii_case(&r.category)));
        let mut out = text.to_string();
        // Numbered in the order they are met, replaced from the end so positions stay right.
        let found: Vec<(usize, usize, String)> = detector::find(text, rules)
            .into_iter()
            // Not an allowed value, and not a placeholder already there.
            .filter(|(start, end, _)| !allowed(&text[*start..*end]) && !text[*start..*end].starts_with("PG_"))
            .map(|(start, end, category)| (start, end, self.session.add_or_get(category, &text[start..end])))
            .collect();
        for (start, end, placeholder) in found.into_iter().rev() {
            out.replace_range(start..end, &placeholder);
        }
        out
    }

    pub fn restore(&self, text: &str) -> String {
        self.session.restore(text)
    }

    fn walk(value: &mut Value, change: &dyn Fn(&str) -> String) {
        match value {
            Value::String(s) => *s = change(s),
            Value::Array(a) => a.iter_mut().for_each(|v| Self::walk(v, change)),
            Value::Object(o) => o.values_mut().for_each(|v| Self::walk(v, change)),
            _ => {}
        }
    }

    fn outgoing(&self, messages: &[ChatMessage]) -> Vec<ChatMessage> {
        let mut messages = messages.to_vec();
        for message in &mut messages {
            message.content = self.mask(&message.content);
            for call in &mut message.tool_calls {
                Self::walk(&mut call.arguments, &|s| self.mask(s));
            }
        }
        messages
    }
}

/// How much of the end of a piece of text could be the start of a placeholder.
fn unfinished(text: &str) -> usize {
    let Some(at) = text.rfind('[') else {
        return 0;
    };
    let tail = &text[at + 1..];
    let digits = tail.strip_prefix("PG_").is_some_and(|d| d.bytes().all(|b| b.is_ascii_digit()));
    if digits || "PG_".starts_with(tail) {
        text.len() - at
    } else {
        0
    }
}

/// A provider that only ever sees placeholders.
pub struct Shielded {
    inner: Arc<dyn LlmProvider>,
    shield: Arc<Shield>,
}

impl Shielded {
    pub fn new(inner: Arc<dyn LlmProvider>, shield: Arc<Shield>) -> Self {
        Self { inner, shield }
    }
}

#[async_trait]
impl LlmProvider for Shielded {
    fn provider_id(&self) -> &str {
        self.inner.provider_id()
    }

    fn display_name(&self) -> &str {
        self.inner.display_name()
    }

    fn model_id(&self) -> &str {
        self.inner.model_id()
    }

    fn supports_tool_calling(&self) -> bool {
        self.inner.supports_tool_calling()
    }

    fn supports_streaming(&self) -> bool {
        self.inner.supports_streaming()
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        let stream = self.inner.chat_stream(&self.shield.outgoing(messages), tools, cancel).await?;
        let shield = Arc::clone(&self.shield);
        let mut held = (String::new(), String::new());
        let restored = stream.flat_map(move |chunk| {
            let mut out = Vec::new();
            let mut text = |held: &mut String, piece: String| {
                held.push_str(&piece);
                let keep = unfinished(held);
                let rest = held.split_off(held.len() - keep);
                shield.restore(&std::mem::replace(held, rest))
            };
            match chunk {
                Ok(LlmStreamChunk::TextDelta(piece)) => {
                    out.push(Ok(LlmStreamChunk::TextDelta(text(&mut held.0, piece))));
                }
                Ok(LlmStreamChunk::ThinkingDelta(piece)) => {
                    out.push(Ok(LlmStreamChunk::ThinkingDelta(text(&mut held.1, piece))));
                }
                Ok(LlmStreamChunk::ToolCall(mut call)) => {
                    Shield::walk(&mut call.arguments, &|s| shield.restore(s));
                    out.push(Ok(LlmStreamChunk::ToolCall(call)));
                }
                Ok(done @ LlmStreamChunk::Done { .. }) => {
                    if !held.0.is_empty() {
                        out.push(Ok(LlmStreamChunk::TextDelta(shield.restore(&std::mem::take(&mut held.0)))));
                    }
                    out.push(Ok(done));
                }
                other => out.push(other),
            }
            futures::stream::iter(out)
        });
        Ok(Box::pin(restored))
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        self.inner.list_models().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> Shield {
        Shield::new(PrivacyConfig { enabled: true, ..Default::default() }).unwrap()
    }

    #[test]
    fn what_is_personal_is_hidden_and_comes_back() {
        let shield = on();
        let text = "mail a.rossi@example.it, IBAN IT60X0542811101000000123456, card 4111 1111 1111 1111, \
                    CF RSSMRA80A01H501U, password = hunter2secret, key sk-abcdefghijklmnop1234";
        let masked = shield.mask(text);
        for secret in ["a.rossi@example.it", "IT60X054", "4111", "RSSMRA80", "hunter2secret", "sk-abcdef"] {
            assert!(!masked.contains(secret), "{secret} in {masked}");
        }
        assert_eq!(shield.restore(&masked), text);
        assert_eq!(shield.mask("order 1234 5678 9012 3456"), "order 1234 5678 9012 3456", "not a card");
    }

    #[test]
    fn rules_are_the_users() {
        let shield = on();
        shield
            .change(|c| {
                c.allow.push("public@example.it".into());
                c.disabled.push("Phone E.164".into());
                c.rules.push(CustomRule { category: "project".into(), pattern: "Zeus-\\d+".into() });
            })
            .unwrap();
        let masked = shield.mask("public@example.it +39 333 1234567 Zeus-42");
        assert_eq!(masked, "public@example.it +39 333 1234567 [PG_1]");
        assert!(shield.change(|c| c.rules.push(CustomRule { category: "bad".into(), pattern: "(".into() })).is_err());
        shield.change(|c| c.enabled = false).unwrap();
        assert_eq!(shield.mask("Zeus-42"), "Zeus-42");
    }

    #[test]
    fn a_placeholder_cut_in_two_is_held_back() {
        assert_eq!(unfinished("see [PG_1"), 5);
        assert_eq!(unfinished("see ["), 1);
        assert_eq!(unfinished("see [PG_1] ok"), 0);
        assert_eq!(unfinished("a[0]"), 0);
    }
}

#[cfg(test)]
mod provider_tests {
    use super::*;
    use crate::llm::{LlmUsage, StopReason, ToolCall};

    /// Answers with the placeholder it was sent, cut in two, and remembers what it saw.
    struct Echo(std::sync::Mutex<String>);

    #[async_trait]
    impl LlmProvider for Echo {
        fn provider_id(&self) -> &str {
            "echo"
        }
        fn display_name(&self) -> &str {
            "echo"
        }
        fn model_id(&self) -> &str {
            "echo"
        }
        async fn chat_stream(
            &self,
            messages: &[ChatMessage],
            _: &[ToolDefinition],
            _: CancellationToken,
        ) -> Result<LlmStream, ProviderError> {
            *self.0.lock().unwrap() = messages[0].content.clone();
            let chunks = vec![
                LlmStreamChunk::TextDelta("to [PG".into()),
                LlmStreamChunk::TextDelta("_1] ok [".into()),
                LlmStreamChunk::ToolCall(ToolCall {
                    id: "1".into(),
                    name: "file_write".into(),
                    arguments: serde_json::json!({"content": "[PG_1]"}),
                }),
                LlmStreamChunk::Done { stop_reason: StopReason::EndTurn, usage: LlmUsage::default() },
            ];
            Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))))
        }
    }

    #[tokio::test]
    async fn the_model_sees_placeholders_and_the_user_sees_the_values() {
        let shield = Arc::new(Shield::new(PrivacyConfig { enabled: true, ..Default::default() }).unwrap());
        let echo = Arc::new(Echo(Default::default()));
        let provider = Shielded::new(echo.clone(), shield);
        let messages = [ChatMessage::user("write to mario@example.it")];
        let response = provider.chat(&messages, &[], CancellationToken::new()).await.unwrap();
        assert_eq!(*echo.0.lock().unwrap(), "write to [PG_1]");
        assert_eq!(response.text, "to mario@example.it ok [");
        assert_eq!(response.tool_calls[0].arguments["content"], "mario@example.it");
    }
}
