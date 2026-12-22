//! Local decision models, after Kodinn's `DecisionEngine` and `DecisionAdvisor`: a small encoder
//! (Laya, run by DesireeIA) that never writes text but picks among options with a probability.
//!
//! It only advises: it can add caution or a hint, never approve anything. Everything it decides
//! stays on this machine.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};

use desireeia::{ExecutionPlan, LocalModel};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::oneshot;

/// The published checkpoints.
pub const REPOSITORY: &str = "convaiinnovations/laya";
/// name, folder in the repository, what it is.
pub const MODELS: [(&str, &str, &str); 3] = [
    ("multilingual", "multilingual", "many languages, ~650 MB"),
    ("typed-decisions", "typed-decisions", "English, typed decisions, ~850 MB"),
    ("base", "", "English, ~850 MB"),
];
const FILES: [&str; 4] = ["rl_agent_config.json", "encoder/config.json", "tokenizer/tokenizer.json", "model.safetensors"];
pub const LEVELS: [&str; 5] = ["none", "low", "medium", "high", "critical"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DecisionConfig {
    pub enabled: bool,
    pub model: String,
    /// The least probability of the winning option for it to be acted on.
    pub min_confidence: f64,
    pub risk: bool,
    pub routing: bool,
    pub tool_pick: bool,
    pub triage: bool,
}

impl Default for DecisionConfig {
    fn default() -> Self {
        Self { enabled: false, model: "multilingual".into(), min_confidence: 0.6, risk: true, routing: true, tool_pick: false, triage: true }
    }
}

#[derive(Debug, Clone)]
pub struct Answer {
    pub choice: String,
    pub probability: f64,
    pub ms: f64,
}

struct Ask {
    state: String,
    question: Value,
    reply: oneshot::Sender<Result<Answer, String>>,
}

pub struct Decisions {
    home: PathBuf,
    config: Mutex<DecisionConfig>,
    worker: Mutex<Option<(String, mpsc::Sender<Ask>)>>,
    calls: AtomicU64,
    acted: AtomicU64,
}

pub fn folder(home: &Path, model: &str) -> PathBuf {
    home.join("models").join("decision").join(model)
}

pub fn installed(home: &Path, model: &str) -> bool {
    FILES.iter().all(|f| folder(home, model).join(f).is_file())
}

/// Fetches a checkpoint; `progress` hears of each file and every 100 MB.
pub async fn download(home: &Path, model: &str, progress: impl Fn(String)) -> Result<(), String> {
    use std::io::Write;
    let (_, sub, _) = MODELS.iter().find(|m| m.0 == model).ok_or("unknown decision model")?;
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .user_agent("stabia")
        .build()
        .map_err(|e| e.to_string())?;
    for file in FILES {
        let target = folder(home, model).join(file);
        if target.is_file() {
            continue;
        }
        let parent = target.parent().ok_or("bad path")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let prefix = if sub.is_empty() { String::new() } else { format!("{sub}/") };
        let url = format!("https://huggingface.co/{REPOSITORY}/resolve/main/{prefix}{file}");
        progress(format!("downloading {file}"));
        let mut response = http.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.to_string())?;
        // Written aside, then renamed: a broken download is never taken for a model.
        let part = target.with_extension("part");
        let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let (mut got, mut told) = (0u64, 0u64);
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            out.write_all(&chunk).map_err(|e| e.to_string())?;
            got += chunk.len() as u64;
            if got / 100_000_000 > told {
                told = got / 100_000_000;
                progress(format!("{file}: {} MB", got / 1_000_000));
            }
        }
        std::fs::rename(&part, &target).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn serve(folder: PathBuf, asks: mpsc::Receiver<Ask>) {
    let mut model: Option<LocalModel> = None;
    for ask in asks {
        if model.is_none() {
            match LocalModel::load(&folder, &ExecutionPlan::default()) {
                Ok(loaded) => model = Some(loaded),
                Err(e) => {
                    let _ = ask.reply.send(Err(format!("the decision model could not be loaded: {e}")));
                    continue;
                }
            }
        }
        let Some(model) = model.as_mut() else { continue };
        let started = std::time::Instant::now();
        let answer = model
            .decide(&json!(ask.state), &json!([ask.question]), true, false)
            .map_err(|e| e.to_string())
            .and_then(|result| {
                let answer = &result["answers"][0];
                let at = answer["index"].as_u64().unwrap_or(0) as usize;
                Ok(Answer {
                    choice: answer["choice"].as_str().ok_or("the model gave no choice")?.to_string(),
                    probability: answer["probabilities"][at].as_f64().unwrap_or(0.0),
                    ms: started.elapsed().as_secs_f64() * 1000.0,
                })
            });
        let _ = ask.reply.send(answer);
    }
}

/// The first and last part of a long text.
fn clip(text: &str) -> String {
    let count = text.chars().count();
    if count <= 1800 {
        return text.into();
    }
    let head: String = text.chars().take(900).collect();
    let tail: String = text.chars().skip(count - 900).collect();
    format!("{head}\n…\n{tail}")
}

impl Decisions {
    /// Reads `decision.json` of `home`; off when there is none.
    pub fn open(home: &Path) -> Self {
        let config = std::fs::read_to_string(home.join("decision.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Self { home: home.into(), config: Mutex::new(config), worker: Mutex::new(None), calls: AtomicU64::new(0), acted: AtomicU64::new(0) }
    }

    pub fn config(&self) -> DecisionConfig {
        self.config.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_config(&self, config: DecisionConfig) -> Result<(), String> {
        std::fs::create_dir_all(&self.home).map_err(|e| e.to_string())?;
        let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
        std::fs::write(self.home.join("decision.json"), text).map_err(|e| e.to_string())?;
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = config;
        Ok(())
    }

    /// On, and its model is on disk.
    pub fn ready(&self) -> bool {
        let config = self.config();
        config.enabled && installed(&self.home, &config.model)
    }

    /// (asked, confident enough to act on)
    pub fn counts(&self) -> (u64, u64) {
        (self.calls.load(Ordering::Relaxed), self.acted.load(Ordering::Relaxed))
    }

    /// One question; `options` are objects for a choice, a list for a score.
    pub async fn ask(&self, state: &str, kind: &str, instruction: &str, options: Value) -> Result<Answer, String> {
        let model = self.config().model;
        if !installed(&self.home, &model) {
            return Err(format!("the model '{model}' is not downloaded"));
        }
        let (reply, answer) = oneshot::channel();
        let ask = Ask { state: clip(state), question: json!({"type": kind, "instruction": instruction, "options": options}), reply };
        {
            let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            if worker.as_ref().is_none_or(|(loaded, _)| *loaded != model) {
                let (sender, asks) = mpsc::channel();
                let folder = folder(&self.home, &model);
                std::thread::Builder::new()
                    .name("decisions".into())
                    .spawn(move || serve(folder, asks))
                    .map_err(|e| e.to_string())?;
                *worker = Some((model, sender));
            }
            if let Some((_, sender)) = worker.as_ref() {
                sender.send(ask).map_err(|_| "the decision thread stopped")?;
            }
        }
        self.calls.fetch_add(1, Ordering::Relaxed);
        answer.await.map_err(|_| "the decision thread stopped".to_string())?
    }

    /// An answer only when the point is on and the model is sure enough.
    async fn sure(&self, on: bool, state: &str, kind: &str, instruction: &str, options: Value) -> Option<Answer> {
        if !on || !self.ready() {
            return None;
        }
        let answer = self.ask(state, kind, instruction, options).await.ok()?;
        (answer.probability >= self.config().min_confidence).then(|| {
            self.acted.fetch_add(1, Ordering::Relaxed);
            answer
        })
    }

    pub async fn risky(&self, tool: &str, target: &str) -> Option<bool> {
        let options = json!({
            "safe": "read-only or routine and easily reversible",
            "risky": "deletes data, overwrites configuration, changes permissions, installs software or reaches the network in a hard to undo way"
        });
        let answer = self.sure(self.config().risk, &format!("{tool}: {target}"), "choice", "Is this operation safe to run?", options).await?;
        Some(answer.choice == "risky")
    }

    pub async fn specialist(&self, task: &str, roles: &[(String, String)]) -> Option<String> {
        if roles.len() < 2 {
            return None;
        }
        let options: serde_json::Map<String, Value> = roles.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        let answer = self.sure(self.config().routing, task, "choice", "Which specialist should handle this task?", options.into()).await?;
        roles.iter().any(|r| r.0 == answer.choice).then_some(answer.choice)
    }

    pub async fn next_tool(&self, situation: &str, tools: &[(String, String)]) -> Option<String> {
        if tools.len() < 2 {
            return None;
        }
        let options: serde_json::Map<String, Value> = tools.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        let answer = self.sure(self.config().tool_pick, situation, "choice", "What is the best next step?", options.into()).await?;
        tools.iter().any(|t| t.0 == answer.choice).then_some(answer.choice)
    }

    /// 0 (none) to 4 (critical).
    pub async fn severity(&self, outcome: &str) -> Option<usize> {
        let answer = self.sure(self.config().triage, outcome, "score", "How critical is this result?", json!(LEVELS)).await?;
        answer.choice.parse().ok().filter(|l| *l < LEVELS.len()).or_else(|| LEVELS.iter().position(|l| *l == answer.choice))
    }
}
