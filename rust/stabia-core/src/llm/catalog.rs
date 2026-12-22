//! Provider kinds, the ready-made presets and the factory that builds a provider from its
//! configuration.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::providers::*;
use super::traits::{LlmProvider, ProviderError};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    Anthropic,
    #[default]
    OpenaiCompatible,
    Ollama,
    Desireeia,
    FreeRouter,
    Mock,
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: ProviderKind,
    /// Empty when the user has to give it, or none is needed.
    pub base_url: &'static str,
    /// A model to suggest; empty when there is no obvious one.
    pub model: &'static str,
}

const fn preset(
    id: &'static str,
    name: &'static str,
    kind: ProviderKind,
    base_url: &'static str,
    model: &'static str,
) -> ProviderPreset {
    ProviderPreset { id, name, kind, base_url, model }
}

use ProviderKind::{Anthropic, Desireeia, FreeRouter, Ollama, OpenaiCompatible as Compatible};

const PRESETS: &[ProviderPreset] = &[
    preset("anthropic", "Anthropic", Anthropic, "https://api.anthropic.com/v1", "claude-sonnet-5-5"),
    preset("openrouter", "OpenRouter", Compatible, "https://openrouter.ai/api/v1", "anthropic/claude-sonnet-5-5"),
    preset("openai", "OpenAI", Compatible, "https://api.openai.com/v1", "gpt-5"),
    preset("ollama", "Ollama", Ollama, "http://localhost:11434", "llama3.1"),
    preset("ollama-cloud", "Ollama Cloud", Ollama, "https://ollama.com/v1", ""),
    preset("desireeia", "DesireeIA (local)", Desireeia, "", ""),
    preset("free-router", "Free Router", FreeRouter, "", "auto"),
    preset("gemini", "Google Gemini", Compatible, "https://generativelanguage.googleapis.com/v1beta/openai", "gemini-2.5-pro"),
    preset("deepseek", "DeepSeek", Compatible, "https://api.deepseek.com", "deepseek-chat"),
    preset("groq", "Groq", Compatible, "https://api.groq.com/openai/v1", ""),
    preset("mistral", "Mistral", Compatible, "https://api.mistral.ai/v1", ""),
    preset("together", "Together", Compatible, "https://api.together.xyz/v1", ""),
    preset("perplexity", "Perplexity", Compatible, "https://api.perplexity.ai", ""),
    preset("xai", "xAI", Compatible, "https://api.x.ai/v1", ""),
    preset("cohere", "Cohere", Compatible, "https://api.cohere.ai/v1", ""),
    preset("nvidia", "NVIDIA", Compatible, "https://integrate.api.nvidia.com/v1", ""),
    preset("fireworks", "Fireworks", Compatible, "https://api.fireworks.ai/inference/v1", ""),
    preset("cerebras", "Cerebras", Compatible, "https://api.cerebras.ai/v1", ""),
    preset("deepinfra", "DeepInfra", Compatible, "https://api.deepinfra.com/v1/openai", ""),
    preset("sambanova", "SambaNova", Compatible, "https://api.sambanova.ai/v1", ""),
    preset("baseten", "Baseten", Compatible, "https://app.baseten.co/api/v1", ""),
    preset("modal", "Modal", Compatible, "https://api.modal.xyz/v1", ""),
    preset("anyscale", "Anyscale", Compatible, "https://api.endpoints.anyscale.com/v1", ""),
    preset("lepton", "Lepton", Compatible, "https://api.lepton.ai/api/v1", ""),
    preset("predibase", "Predibase", Compatible, "https://api.predibase.com/v1", ""),
    preset("openai-compatible", "OpenAI compatible", Compatible, "", ""),
];

pub fn presets() -> &'static [ProviderPreset] {
    PRESETS
}

/// One configured provider instance.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    pub model: String,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub extra_body: Map<String, Value>,
    pub cache_control: bool,
    pub max_tokens: Option<u32>,
    /// Where DesireeIA looks for GGUF files.
    pub models_dir: Option<PathBuf>,
    /// Where the Free Router keeps keys and quotas; `None` for the default folder.
    pub free_router_dir: Option<std::path::PathBuf>,
}

impl ProviderConfig {
    pub fn from_preset(id: &str) -> Option<Self> {
        let p = PRESETS.iter().find(|p| p.id == id)?;
        let mut config = Self {
            id: p.id.into(),
            name: p.name.into(),
            kind: p.kind,
            base_url: p.base_url.into(),
            model: p.model.into(),
            cache_control: p.kind == Anthropic,
            ..Default::default()
        };
        if p.id == "openrouter" {
            config.headers.insert("X-Title".into(), "Stabia".into());
        }
        Some(config)
    }
}

pub fn create_provider(config: ProviderConfig) -> Result<Box<dyn LlmProvider>, ProviderError> {
    let options = |config: ProviderConfig| OpenAiOptions {
        provider_id: config.id,
        display_name: config.name,
        model: config.model,
        base_url: config.base_url,
        api_key: config.api_key,
        extra_headers: config.headers.into_iter().collect(),
        extra_body: config.extra_body,
        cache_control: config.cache_control,
        ..Default::default()
    };
    Ok(match config.kind {
        Anthropic => {
            let mut p = AnthropicProvider::new(config.model, config.api_key.unwrap_or_default());
            p.provider_id = config.id;
            p.display_name = config.name;
            p.cache_control = config.cache_control;
            p.extra_body = config.extra_body;
            if !config.base_url.is_empty() {
                p.base_url = config.base_url;
            }
            if let Some(max) = config.max_tokens {
                p.max_tokens = max;
            }
            Box::new(p)
        }
        Compatible => {
            if config.base_url.is_empty() {
                return Err(ProviderError::Other(format!("provider '{}' needs a base URL", config.id)));
            }
            Box::new(OpenAiCompatibleProvider::new(options(config)))
        }
        Ollama => Box::new(OllamaProvider::new(options(config))),
        Desireeia => {
            let dir = config.models_dir.unwrap_or_else(|| {
                dirs::home_dir().unwrap_or_default().join(".stabia").join("models")
            });
            let budget = config.extra_body.get("reasoning_budget").and_then(serde_json::Value::as_i64);
            Box::new(
                DesireeIaProvider::new(config.id, config.name, config.model, dir, config.max_tokens.map(|m| m as usize))
                    .with_reasoning_budget(budget.map(|b| b as i32)),
            )
        }
        FreeRouter => {
            let dir = config.free_router_dir.unwrap_or_else(crate::free_router::FreeRouter::default_dir);
            let router = crate::free_router::FreeRouter::open_or_recover(&dir).map_err(ProviderError::Other)?;
            let router = std::sync::Arc::new(router);
            // Ends by itself when the provider is dropped.
            if tokio::runtime::Handle::try_current().is_ok() {
                router.start_auto_update();
            }
            Box::new(FreeRouterProvider::new(config.id, config.name, config.model, router))
        }
        ProviderKind::Mock => Box::new(MockProvider::default()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_builds() {
        for p in presets() {
            let mut config = ProviderConfig::from_preset(p.id).unwrap();
            if config.base_url.is_empty() {
                config.base_url = "http://localhost:1/v1".into();
            }
            config.free_router_dir = Some(std::env::temp_dir().join(format!("stabia-preset-{}", uuid::Uuid::new_v4())));
            assert!(create_provider(config).is_ok(), "{}", p.id);
        }
    }

    #[test]
    fn keys_are_never_serialized() {
        let config = ProviderConfig { api_key: Some("secret".into()), ..Default::default() };
        assert!(!serde_json::to_string(&config).unwrap().contains("secret"));
    }
}
