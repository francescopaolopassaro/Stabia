//! What a provider's `/models` says it offers, and how that corrects the catalog.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::catalog::ModelEntry;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    pub name: Option<String>,
    /// `Some(true)`: declared free; `Some(false)`: paid; `None`: no prices declared.
    pub free: Option<bool>,
    pub context: Option<u64>,
    pub tools: bool,
    pub vision: bool,
    pub video: bool,
    pub reasoning: bool,
    /// Produces text: not music, images or embeddings.
    pub chat: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredSet {
    pub at: DateTime<Utc>,
    pub has_pricing: bool,
    pub models: Vec<DiscoveredModel>,
}

fn flag(node: &Value, names: &[&str]) -> bool {
    names.iter().any(|n| node[n].as_bool() == Some(true))
}

fn lists(node: &Value, names: &[&str]) -> bool {
    node.as_array().is_some_and(|a| {
        a.iter()
            .filter_map(Value::as_str)
            .any(|x| names.iter().any(|n| x.eq_ignore_ascii_case(n)))
    })
}

fn number(node: &Value) -> Option<f64> {
    node.as_f64().or_else(|| node.as_str().and_then(|s| s.trim().parse().ok()))
}

fn free_by_declaration(m: &Value) -> Option<bool> {
    if let Some(b) = m["isFree"].as_bool().or_else(|| m["is_free"].as_bool()) {
        return Some(b);
    }
    let pricing = &m["pricing"];
    if let Some(b) = pricing["free"].as_bool() {
        return Some(b);
    }
    if let Some(s) = pricing.as_str() {
        return Some(s.eq_ignore_ascii_case("free"));
    }
    const PAID: [&str; 8] = ["pro", "paid", "premium", "plus", "enterprise", "business", "max", "ultimate"];
    for key in ["tier", "access_tier", "min_plan"] {
        if let Some(tier) = m[key].as_str() {
            if tier.eq_ignore_ascii_case("free") {
                return Some(true);
            }
            if PAID.iter().chain(&["team"]).any(|p| tier.eq_ignore_ascii_case(p)) {
                return Some(false);
            }
        }
    }
    let first = |names: [&str; 3]| names.iter().find_map(|n| number(&pricing[n]));
    if let (Some(a), Some(b)) = (
        first(["prompt", "input_per_million_usd", "input"]),
        first(["completion", "output_per_million_usd", "output"]),
    ) {
        return Some(a == 0.0 && b == 0.0);
    }
    let cost = &m["cost"]["text"];
    match (number(&cost["input"]["price"]), number(&cost["output"]["price"])) {
        (Some(a), Some(b)) => Some(a == 0.0 && b == 0.0),
        _ => None,
    }
}

fn has_modality(m: &Value, kind: &str) -> bool {
    [
        &m["architecture"]["input_modalities"],
        &m["input_modalities"],
        &m["modalities"]["input"],
        &m["modalities"],
    ]
    .iter()
    .any(|n| lists(n, &[kind]))
}

fn is_chat(m: &Value, id: &str) -> bool {
    if m["supports_chat"].as_bool() == Some(false) {
        return false;
    }
    const TEXT_KINDS: [&str; 6] = ["chat", "text", "llm", "language", "completion", "model"];
    for key in ["model_type", "type", "kind", "category"] {
        if let Some(t) = m[key].as_str().filter(|t| !t.is_empty()) {
            if !TEXT_KINDS.iter().any(|k| t.eq_ignore_ascii_case(k)) {
                return false;
            }
        }
    }
    let outputs = [
        &m["architecture"]["output_modalities"],
        &m["output_modalities"],
        &m["modalities"]["output"],
    ]
    .into_iter()
    .find(|n| !n.is_null());
    if let Some(outputs) = outputs.and_then(Value::as_array).filter(|a| !a.is_empty()) {
        if !outputs.iter().any(|o| o.as_str() == Some("text")) {
            return false;
        }
    }
    const NOT_CHAT: [&str; 14] = [
        "embed", "whisper", "tts", "moderation", "rerank", "stable-diffusion", "flux", "dall-e",
        "imagen", "sora", "veo-", "lyria", "-image", "text-to-",
    ];
    let id = id.to_lowercase();
    !NOT_CHAT.iter().any(|x| id.contains(x))
}

fn context(m: &Value) -> Option<u64> {
    [
        &m["context_length"],
        &m["context_window"],
        &m["max_model_len"],
        &m["engine_context_window"],
        &m["top_provider"]["context_length"],
        &m["limit"]["context"],
        &m["tokens"],
    ]
    .into_iter()
    .find_map(|n| {
        let n = if n.is_object() { &n["tokens"] } else { n };
        number(n).filter(|v| *v > 0.0).map(|v| v as u64)
    })
}

/// Reads the shapes `/models` answers come in; `None` when there is no model in it.
pub fn parse_model_list(json: &str) -> Option<DiscoveredSet> {
    let root: Value = serde_json::from_str(json).ok()?;
    let data = root["data"]
        .as_array()
        .or_else(|| root["models"].as_array())
        .or_else(|| root.as_array())?;
    const TOOL_FLAGS: [&str; 6] = [
        "tools", "supports_tools", "tools_calling", "supports_function_calling", "tool_calls",
        "function_calling",
    ];
    let mut models: Vec<DiscoveredModel> = data
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str().filter(|i| !i.trim().is_empty())?;
            let caps = &m["capabilities"];
            let params = &m["supported_parameters"];
            Some(DiscoveredModel {
                id: id.to_string(),
                name: ["name", "display_name", "title"].iter().find_map(|k| m[*k].as_str()).map(str::to_string),
                free: free_by_declaration(m),
                context: context(m),
                tools: flag(m, &TOOL_FLAGS)
                    || flag(caps, &["tools", "tool_calling", "function_calling"])
                    || lists(caps, &["tool_calling", "tools", "function_calling"])
                    || lists(params, &["tools"]),
                vision: has_modality(m, "image")
                    || flag(m, &["vision", "supports_vision"])
                    || flag(caps, &["vision"]),
                video: has_modality(m, "video"),
                reasoning: flag(m, &["reasoning", "supports_reasoning"])
                    || lists(params, &["reasoning", "include_reasoning"])
                    || lists(caps, &["reasoning"]),
                chat: is_chat(m, id),
            })
        })
        .collect();
    if models.is_empty() {
        return None;
    }
    // Some lists only mark their free models in the name.
    let marked = |id: &str| {
        let id = id.to_lowercase();
        id.ends_with(":free") || id.ends_with("-free") || id.starts_with("free/")
    };
    if models.iter().any(|m| m.free.is_none() && marked(&m.id)) {
        for m in models.iter_mut().filter(|m| m.free.is_none()) {
            m.free = Some(marked(&m.id));
        }
    }
    Some(DiscoveredSet {
        at: Utc::now(),
        has_pricing: models.iter().any(|m| m.free.is_some()),
        models,
    })
}

/// Some providers list `models/name`.
fn normal(id: &str) -> String {
    let id = id.to_lowercase();
    id.strip_prefix("models/").map(str::to_string).unwrap_or(id)
}

/// The catalog's models of a provider, corrected by what it really lists. With declared prices
/// only the free ones count, known or not; without them never a model the catalog lacks.
pub fn merge(provider: &str, baseline: Vec<ModelEntry>, set: &DiscoveredSet) -> Vec<ModelEntry> {
    let listed: HashSet<String> = set.models.iter().map(|m| normal(&m.id)).collect();
    let still = |baseline: Vec<ModelEntry>| -> Vec<ModelEntry> {
        baseline.into_iter().filter(|m| listed.contains(&normal(&m.id))).collect()
    };
    if set.has_pricing {
        let known: HashMap<String, &ModelEntry> = baseline.iter().map(|m| (normal(&m.id), m)).collect();
        let mut rank = 500;
        let mut result = Vec::new();
        for d in set.models.iter().filter(|m| m.free == Some(true) && m.chat) {
            if let Some(k) = known.get(&normal(&d.id)) {
                result.push((*k).clone());
                continue;
            }
            result.push(ModelEntry {
                provider: provider.to_string(),
                id: d.id.clone(),
                name: d.name.clone().unwrap_or_else(|| d.id.clone()),
                intelligence_rank: rank,
                speed_rank: rank,
                context_window: d.context,
                tools: d.tools,
                vision: d.vision,
                video: d.video,
                reasoning: d.reasoning,
                source: Some("live".into()),
                ..Default::default()
            });
            rank += 1;
        }
        // No free model may mean a format not understood: do not empty the provider on a doubt.
        return if result.is_empty() { still(baseline) } else { result };
    }
    let kept = still(baseline.clone());
    if kept.is_empty() {
        baseline
    } else {
        kept
    }
}
