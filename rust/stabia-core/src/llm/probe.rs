//! What an endpoint says about the model it serves: the context window, the price and the thinking levels.
//! Nothing here lists model names: what is not said stays unknown.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;

use super::catalog::{ProviderConfig, ProviderKind};

const WAIT: Duration = Duration::from_secs(3);
const LEVELS: [&str; 8] = ["off", "on", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub window: Option<u64>,
    /// US dollars per million tokens, input then output.
    pub price: Option<(f64, f64)>,
    pub levels: Option<Vec<&'static str>>,
}

fn cache() -> &'static Mutex<HashMap<(String, String), Facts>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, String), Facts>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn key(config: &ProviderConfig) -> (String, String) {
    (config.base_url.clone(), config.model.clone())
}

/// What an earlier probe learnt.
pub fn known(config: &ProviderConfig) -> Option<Facts> {
    cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key(config)).cloned()
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

fn window_in(value: &Value) -> Option<u64> {
    ["/meta/n_ctx", "/context_length", "/context_window", "/max_model_len", "/max_input_tokens"]
        .iter()
        .find_map(|path| value.pointer(path).and_then(number))
        .filter(|w| *w >= 1.0)
        .map(|w| w as u64)
}

/// The entry for `model` in a `/models` answer.
fn from_models(answer: &Value, model: &str) -> Facts {
    let Some(entry) = answer["data"].as_array().and_then(|all| all.iter().find(|m| m["id"] == model)) else {
        return Facts::default();
    };
    // OpenRouter prices one token at a time.
    let price = number(&entry["pricing"]["prompt"])
        .zip(number(&entry["pricing"]["completion"]))
        .filter(|(i, o)| *i >= 0.0 && *o >= 0.0)
        .map(|(i, o)| (i * 1e6, o * 1e6));
    let reasoning = entry["reasoning"].as_object().map(|r| {
        let efforts: Vec<&str> = r.get("supported_efforts").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let mandatory = r.get("mandatory").and_then(Value::as_bool) == Some(true);
        let mut levels: Vec<&'static str> = LEVELS.into_iter().filter(|l| efforts.contains(l) && *l != "off").collect();
        if !mandatory {
            if levels.is_empty() {
                levels.push("on");
            }
            levels.insert(0, "off");
        }
        levels
    });
    Facts { window: window_in(entry), price, levels: reasoning }
}

/// Anthropic's `/models/{id}`.
fn from_anthropic(answer: &Value) -> Facts {
    let capabilities = &answer["capabilities"];
    let supported = |path: String| capabilities.pointer(&path).and_then(Value::as_bool) == Some(true);
    let levels = (supported("/thinking/types/adaptive/supported".into())).then(|| {
        let mut levels: Vec<&'static str> = ["low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .filter(|l| supported(format!("/effort/{l}/supported")))
            .collect();
        if supported("/thinking/types/disabled/supported".into()) {
            levels.insert(0, "off");
        }
        levels
    });
    Facts { window: window_in(answer), price: None, levels: levels.filter(|l| !l.is_empty()) }
}

/// `<architecture>.context_length` of a GGUF file, read from its header.
fn trained_context(path: &std::path::Path) -> Option<u64> {
    let mut file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    if read_u32(&mut file)? != 0x4655_4747 || read_u32(&mut file)? < 2 {
        return None;
    }
    let _tensors = read_u64(&mut file)?;
    let mut architecture = String::new();
    for _ in 0..read_u64(&mut file)?.min(10_000) {
        let key = read_text(&mut file)?;
        let kind = read_u32(&mut file)?;
        if kind == 8 && key == "general.architecture" {
            architecture = read_text(&mut file)?;
        } else if key == format!("{architecture}.context_length") {
            return match kind {
                4 | 5 => read_u32(&mut file).map(u64::from),
                10 | 11 => read_u64(&mut file),
                _ => None,
            };
        } else {
            skip(&mut file, kind, 0)?;
        }
    }
    None
}

fn read_u32(file: &mut impl Read) -> Option<u32> {
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes).ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u64(file: &mut impl Read) -> Option<u64> {
    let mut bytes = [0; 8];
    file.read_exact(&mut bytes).ok()?;
    Some(u64::from_le_bytes(bytes))
}

fn read_text(file: &mut impl Read) -> Option<String> {
    let length = read_u64(file)?;
    let mut bytes = Vec::new();
    file.take(length.min(1 << 20)).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == length).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// Passes over a value of the header. The file is not trusted: sizes and nesting are bounded.
fn skip(file: &mut (impl Read + Seek), kind: u32, depth: u32) -> Option<()> {
    let size = |kind| match kind {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    };
    if let Some(bytes) = size(kind) {
        file.seek(SeekFrom::Current(bytes)).ok()?;
        return Some(());
    }
    match kind {
        8 => {
            let length = i64::try_from(read_u64(file)?).ok()?;
            file.seek(SeekFrom::Current(length)).ok()?;
        }
        9 if depth < 4 => {
            let element = read_u32(file)?;
            let count = read_u64(file)?;
            match size(element) {
                Some(bytes) => {
                    let length = i64::try_from(count).ok()?.checked_mul(bytes)?;
                    file.seek(SeekFrom::Current(length)).ok()?;
                }
                None => {
                    for _ in 0..count.min(2_000_000) {
                        skip(file, element, depth + 1)?;
                    }
                }
            }
        }
        _ => return None,
    }
    Some(())
}

async fn get(request: reqwest::RequestBuilder) -> Option<Value> {
    let response = request.timeout(WAIT).send().await.ok()?.error_for_status().ok()?;
    response.json().await.ok()
}

/// Asks the endpoint, once per base URL and model. An endpoint that does not answer is asked again later.
pub async fn probe(config: &ProviderConfig) -> Facts {
    if let Some(facts) = known(config) {
        return facts;
    }
    let client = reqwest::Client::new();
    let base = config.base_url.trim_end_matches('/');
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let authorised = |url: String| {
        let mut request = client.get(url);
        if let Some(api_key) = &config.api_key {
            request = request.bearer_auth(api_key);
        }
        config.headers.iter().fold(request, |r, (name, value)| r.header(name, value))
    };
    let (mut facts, answered) = match config.kind {
        ProviderKind::Anthropic => {
            let base = if base.is_empty() { "https://api.anthropic.com/v1" } else { base };
            let request = client
                .get(format!("{base}/models/{}", config.model))
                .header("anthropic-version", "2023-06-01")
                .header("x-api-key", config.api_key.clone().unwrap_or_default());
            match get(request).await {
                Some(answer) => (from_anthropic(&answer), true),
                None => (Facts::default(), false),
            }
        }
        // The file says what the model was trained for; the engine rarely loads more than 32k.
        ProviderKind::Desireeia => {
            let dir = config.models_dir.clone().unwrap_or_else(|| {
                dirs::home_dir().unwrap_or_default().join(".stabia").join("models")
            });
            let window = trained_context(&dir.join(&config.model)).map(|w| w.min(32_768));
            return Facts { window, ..Facts::default() };
        }
        ProviderKind::FreeRouter => return Facts::default(),
        _ if base.is_empty() => return Facts::default(),
        _ => match get(authorised(format!("{base}/models"))).await {
            Some(answer) => (from_models(&answer, &config.model), true),
            None => (Facts::default(), false),
        },
    };
    let local = base.contains("://localhost") || base.contains("://127.0.0.1") || base.contains("://[::1]");
    // Ollama and llama.cpp-style servers on this machine say more elsewhere.
    if local && facts.window.is_none() {
        let show = client.post(format!("{root}/api/show")).json(&serde_json::json!({"model": config.model}));
        if let Some(answer) = get(show).await {
            facts.window = answer["model_info"]
                .as_object()
                .and_then(|info| info.iter().find(|(k, _)| k.ends_with(".context_length")))
                .and_then(|(_, v)| v.as_u64());
        }
    }
    if local && facts.levels.is_none() {
        if let Some(template) = get(authorised(format!("{root}/props"))).await.and_then(|p| p["chat_template"].as_str().map(str::to_string)) {
            facts.levels = Some(if template.contains("enable_thinking") { vec!["off", "on"] } else { Vec::new() });
        }
    }
    if answered {
        cache().lock().unwrap_or_else(|e| e.into_inner()).insert(key(config), facts.clone());
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_model_file_says_its_context() {
        let text = |s: &str| [(s.len() as u64).to_le_bytes().to_vec(), s.as_bytes().to_vec()].concat();
        let mut file = [0x4655_4747u32.to_le_bytes(), 3u32.to_le_bytes()].concat();
        file.extend([0u64.to_le_bytes(), 3u64.to_le_bytes()].concat());
        file.extend([text("general.architecture"), 8u32.to_le_bytes().to_vec(), text("qwen3")].concat());
        file.extend([text("tokens"), 9u32.to_le_bytes().to_vec(), 8u32.to_le_bytes().to_vec(), 1u64.to_le_bytes().to_vec(), text("a")].concat());
        file.extend([text("qwen3.context_length"), 4u32.to_le_bytes().to_vec(), 40_960u32.to_le_bytes().to_vec()].concat());
        let path = std::env::temp_dir().join(format!("stabia-probe-{}.gguf", std::process::id()));
        std::fs::write(&path, file).unwrap();
        assert_eq!(trained_context(&path), Some(40_960));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_endpoint_says_the_window_price_and_levels() {
        let listed = json!({"data": [{"id": "a/b", "context_length": 200000, "pricing": {"prompt": "0.000002", "completion": "0.00001"},
            "reasoning": {"supported_efforts": ["high", "low"]}}]});
        let facts = from_models(&listed, "a/b");
        assert_eq!(facts.window, Some(200_000));
        let (input, output) = facts.price.unwrap();
        assert!((input - 2.0).abs() < 1e-9 && (output - 10.0).abs() < 1e-9);
        assert_eq!(facts.levels, Some(vec!["off", "low", "high"]));
        assert_eq!(from_models(&listed, "other"), Facts::default());
        assert_eq!(from_models(&json!({"data": [{"id": "q", "meta": {"n_ctx": 8192}}]}), "q").window, Some(8192));
        let claude = json!({"max_input_tokens": 1000000, "capabilities": {"thinking": {"types": {"adaptive": {"supported": true}}},
            "effort": {"low": {"supported": true}, "max": {"supported": true}}}});
        assert_eq!(from_anthropic(&claude).levels, Some(vec!["low", "max"]));
    }
}
