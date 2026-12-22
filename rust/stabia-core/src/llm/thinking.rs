//! How hard a model thinks, and how each kind of endpoint is told. After Kodinn CLI's
//! `ReasoningDialect` and `/think`.

use serde_json::{json, Map, Value};

use super::catalog::{ProviderConfig, ProviderKind};

fn host(base_url: &str) -> String {
    let after = base_url.split_once("://").map_or(base_url, |p| p.1);
    after.split(['/', ':', '?']).next().unwrap_or_default().to_lowercase()
}

/// The levels a configured model can be set to, lowest first; an error says why there is none.
pub fn levels(config: &ProviderConfig) -> Result<Vec<&'static str>, &'static str> {
    // What the endpoint said of this model wins over what its kind usually takes.
    if let Some(said) = super::probe::known(config).and_then(|facts| facts.levels) {
        return if said.is_empty() { Err("this model offers none") } else { Ok(said) };
    }
    let usual: &'static [&'static str] = match config.kind {
        ProviderKind::Anthropic => &["off", "low", "medium", "high", "xhigh", "max"],
        ProviderKind::FreeRouter => return Err("the Free Router changes model as it goes"),
        ProviderKind::Desireeia => &["off", "low", "medium", "high"],
        _ => match host(&config.base_url).as_str() {
            "api.openai.com" => &["minimal", "low", "medium", "high"],
            "openrouter.ai" => &["off", "low", "medium", "high"],
            // llama.cpp, vLLM and most gateways only know whether to think.
            _ => &["off", "on"],
        },
    };
    Ok(usual.to_vec())
}

/// Makes `config` ask for `level`. `None` sends nothing: the model's own way.
pub fn apply(config: &mut ProviderConfig, level: Option<&str>) -> Result<(), String> {
    let Some(level) = level else {
        return Ok(());
    };
    let offered = levels(config).map_err(|why| format!("no thinking levels: {why}"))?;
    if !offered.contains(&level) {
        return Err(format!("'{level}' is not offered here. Levels: {}, default.", offered.join(", ")));
    }
    let fields = match config.kind {
        // Tokens the local engine may spend thinking.
        ProviderKind::Desireeia => {
            let budget = match level {
                "off" => 0,
                "low" => 1024,
                "medium" => 4096,
                _ => 16384,
            };
            json!({"reasoning_budget": budget})
        }
        ProviderKind::Anthropic if level == "off" => json!({"thinking": {"type": "disabled"}}),
        ProviderKind::Anthropic => {
            json!({"thinking": {"type": "adaptive", "display": "summarized"}, "output_config": {"effort": level}})
        }
        _ => match host(&config.base_url).as_str() {
            "api.openai.com" => json!({"reasoning_effort": level}),
            "openrouter.ai" if level == "off" => json!({"reasoning": {"enabled": false}}),
            "openrouter.ai" => json!({"reasoning": {"effort": level}}),
            _ => {
                let on = level == "on";
                // Both spellings: llama.cpp and vLLM read the first, Qwen's own gateways the second.
                json!({"chat_template_kwargs": {"enable_thinking": on}, "enable_thinking": on})
            }
        },
    };
    let fields: Map<String, Value> = fields.as_object().cloned().unwrap_or_default();
    config.extra_body.extend(fields);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(kind: ProviderKind, url: &str) -> ProviderConfig {
        ProviderConfig { kind, base_url: url.into(), ..Default::default() }
    }

    #[test]
    fn each_endpoint_is_told_in_its_own_words() {
        let mut anthropic = config(ProviderKind::Anthropic, "");
        apply(&mut anthropic, Some("high")).unwrap();
        assert_eq!(anthropic.extra_body["output_config"]["effort"], "high");
        assert_eq!(anthropic.extra_body["thinking"]["type"], "adaptive");

        let mut openai = config(ProviderKind::OpenaiCompatible, "https://api.openai.com/v1");
        apply(&mut openai, Some("low")).unwrap();
        assert_eq!(openai.extra_body["reasoning_effort"], "low");

        let mut gateway = config(ProviderKind::OpenaiCompatible, "http://localhost:8080/v1");
        assert!(apply(&mut gateway, Some("high")).unwrap_err().contains("off, on"));
        apply(&mut gateway, Some("off")).unwrap();
        assert_eq!(gateway.extra_body["enable_thinking"], false);
        apply(&mut gateway, None).unwrap();

        assert!(apply(&mut config(ProviderKind::FreeRouter, ""), Some("on")).is_err());
    }
}
