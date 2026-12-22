//! `stabia import-kodinn`: providers and Free Router keys exported by `tools/kodinn-export`, read
//! from standard input so that no key is written to a file or a command line, and sealed here.

use std::collections::BTreeMap;

use serde_json::Value;
use stabia_core::free_router::FreeRouter;
use stabia_core::llm::catalog::ProviderKind;

use crate::settings::{Provider, Settings};

/// `{env:NAME}`, which Kodinn's settings may hold in place of a key.
fn expand(value: &str) -> String {
    match value.strip_prefix("{env:").and_then(|v| v.strip_suffix('}')) {
        Some(name) => std::env::var(name).unwrap_or_default(),
        None => value.to_string(),
    }
}

/// Takes what Stabia does not have yet, and says by name what was taken. No key is ever shown.
pub(crate) fn merge(export: &Value, settings: &mut Settings, router: &FreeRouter) -> Result<String, String> {
    let kodinn = &export["kodinn"];
    if !kodinn.is_object() {
        return Err("this is not an export of tools/kodinn-export".into());
    }
    let mut said = Vec::new();
    for (name, entry) in kodinn["settings"]["providers"].as_object().into_iter().flatten() {
        if settings.providers.contains_key(name) {
            said.push(format!("provider {name}: already there, left as it is"));
            continue;
        }
        let text = |key: &str| entry[key].as_str().unwrap_or_default();
        let Ok(kind) = serde_json::from_value::<ProviderKind>(Value::from(text("kind"))) else {
            said.push(format!("provider {name}: kind '{}' is not supported", text("kind")));
            continue;
        };
        if kind == ProviderKind::FreeRouter {
            continue;
        }
        let key = expand(text("apiKey"));
        let provider = Provider::new(kind, text("model").into(), text("baseUrl").into(), Some(&key))?;
        settings.providers.insert(name.clone(), provider);
        said.push(format!("provider {name}: imported"));
    }
    let known = |settings: &Settings, name: &str| settings.providers.contains_key(name) || name == "free-router";
    if let Some(name) = kodinn["settings"]["defaultProvider"].as_str() {
        if settings.default_provider.is_none() && known(settings, name) {
            settings.default_provider = Some(name.into());
        }
    }
    if let Some(name) = kodinn["settings"]["classifier"].as_str() {
        if settings.reviewer.is_none() && known(settings, name) {
            settings.reviewer = Some(name.into());
            said.push(format!("reviewer of auto mode: {name}"));
        }
    }
    let mut keys = 0;
    for key in kodinn["freeRouterKeys"].as_array().into_iter().flatten() {
        let text = |name: &str| key[name].as_str().unwrap_or_default();
        let fields: BTreeMap<String, String> = serde_json::from_value(key["settings"].clone()).unwrap_or_default();
        let models: Vec<String> = serde_json::from_value(key["models"].clone()).unwrap_or_default();
        let enabled = key["enabled"].as_bool() != Some(false);
        if router.import_key(text("provider"), text("apiKey"), fields, text("label"), enabled, models)? {
            keys += 1;
        }
    }
    said.push(format!("Free Router keys imported: {keys}"));
    Ok(said.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn providers_and_keys_are_taken_once_and_sealed() {
        let dir = std::env::temp_dir().join(format!("stabia-import-{}", std::process::id()));
        let router = FreeRouter::open(&dir).unwrap();
        let export = json!({"kodinn": {
            "settings": {"defaultProvider": "work", "providers": {
                "work": {"kind": "openai-compatible", "model": "m", "apiKey": "made-up-secret-1", "baseUrl": "https://x.invalid/v1"},
                "odd": {"kind": "something-else", "model": "m"}}},
            "freeRouterKeys": [{"provider": "groq", "label": "g", "apiKey": "made-up-secret-2", "enabled": false}]}});
        let mut settings = Settings::default();
        let said = merge(&export, &mut settings, &router).unwrap();
        assert!(said.contains("work: imported") && said.contains("keys imported: 1") && !said.contains("secret"), "{said}");
        assert_eq!(settings.default_provider.as_deref(), Some("work"));
        assert!(!serde_json::to_string(&settings).unwrap().contains("made-up-secret"));
        assert_eq!(router.keys().len(), 1);
        assert!(!router.keys()[0].enabled);
        assert!(merge(&export, &mut settings, &router).unwrap().contains("keys imported: 0"));
        assert!(merge(&json!({}), &mut settings, &router).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
