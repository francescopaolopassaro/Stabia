//! `stabia -p "goal"`: one turn without a screen, for scripts. Nothing is asked, so whatever
//! would need an approval is refused.

use std::io::Write;
use std::sync::Arc;

use serde_json::json;

use stabia_core::browser::BrowserTool;
use stabia_core::agents::cognition::Cognition;
use stabia_core::decision::Decisions;
use stabia_core::llm::LlmProvider;
use stabia_core::llm::guard::{Guard, Guarded, Tpm};
use stabia_core::agents::{Agent, AgentEvent, AgentSink, SendOutcome};
use stabia_core::compressor::squeeze::Squeezer;
use stabia_core::privacy_guard::shield::{Shield, Shielded};
use stabia_core::free_router::FreeRouter;
use stabia_core::jobs::builtin_tools::{register_builtins, shell_program};
use stabia_core::jobs::ToolRegistry;
use stabia_core::permissions::{
    DenyAll, EditMode, PermissionGate, PermissionPolicy, PermissionRulesStore, TrustState,
};

use crate::app::{model_config, provider_for, system_prompt, window_for};
use stabia_core::llm::catalog::ProviderKind;
use crate::overrides;
use stabia_core::agents::background::Jobs;
use crate::sessions::Store;
use crate::settings::{self, Settings};

pub struct Headless {
    pub prompt: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    /// `text`, `json` or `stream-json`.
    pub format: String,
    /// `always-ask`, `accept-edits`, `plan` or `auto`.
    pub mode: Option<String>,
    pub max_turns: usize,
    /// The shape of the answer, as JSON Schema.
    pub json_schema: Option<String>,
    /// A saved conversation to go on with, by id.
    pub resume: Option<String>,
    /// `text` or `stream-json`.
    pub input_format: String,
    /// US dollars after which the work stops.
    pub max_budget: Option<f64>,
}

pub(crate) struct Printer(pub(crate) bool);

impl AgentSink for Printer {
    fn event(&self, event: AgentEvent) {
        let line = match event {
            AgentEvent::Text(text) => json!({"type": "text", "text": text}),
            AgentEvent::ToolStarted { name, arguments, .. } => json!({"type": "tool", "name": name, "arguments": arguments}),
            AgentEvent::ToolFinished { name, ok, output, .. } => {
                json!({"type": "tool_result", "name": name, "ok": ok, "output": output})
            }
            AgentEvent::Notice(text) => {
                eprintln!("{text}");
                return;
            }
            _ => return,
        };
        if self.0 {
            println!("{line}");
            let _ = std::io::stdout().flush();
        }
    }
}

pub(crate) fn edit_mode(name: Option<&str>) -> Result<EditMode, String> {
    Ok(match name {
        None | Some("always-ask") => EditMode::AlwaysAsk,
        Some("accept-edits") => EditMode::AcceptEdits,
        Some("plan") => EditMode::Plan,
        Some("auto") => EditMode::Auto,
        Some(other) => return Err(format!("unknown permission mode '{other}'")),
    })
}

/// The agent both `-p` and `serve` drive, with whoever approves for it.
pub(crate) fn build(job: &Headless, gate: Arc<PermissionGate>, sink: Arc<dyn AgentSink>) -> Result<Agent, String> {
    let root = std::env::current_dir().map_err(|e| e.to_string())?;
    let home = settings::home();
    let saved = Settings::load(&home)?;
    let chosen = job.provider.clone().or_else(|| saved.default_provider.clone()).unwrap_or_else(|| "free-router".into());
    let router = Arc::new(FreeRouter::open_or_recover(&home.join("freerouter"))?);
    let provider = provider_for(&chosen, job.model.as_deref(), job.base_url.as_deref(), &router, &saved)?;
    // A model on this machine may be slow to start answering: it gets the longer watchdog.
    let local = model_config(&chosen, job.model.as_deref(), job.base_url.as_deref(), &saved)
        .is_ok_and(|c| matches!(c.kind, ProviderKind::Ollama | ProviderKind::Desireeia));
    let edits = edit_mode(job.mode.as_deref())?;
    let rules = Arc::new(PermissionRulesStore::open(home.join("permissions.json")));
    let (_, _, posix) = shell_program();
    let policy = Arc::new(
        PermissionPolicy::new(root.clone(), rules, edits)
            .with_posix_shell(posix)
            .with_read_folders(&overrides::get().add_dirs),
    );
    let trusted = policy.trust() == TrustState::Trusted;
    let mut tools = ToolRegistry::new(root.clone());
    register_builtins(&mut tools);
    let shield = Arc::new(Shield::open(&home)?);
    let masking = Arc::clone(&shield);
    stabia_core::a365::telemetry::mask_with(Arc::new(move |text| masking.mask(text)));
    let guard = Arc::new(Guard { tpm: Tpm::load(home.join("tpm.json")), ..Default::default() });
    let provider = Arc::new(Guarded::new(Arc::new(Shielded::new(provider, Arc::clone(&shield))), Arc::clone(&guard), local));
    let saved_roles = crate::roles::load(&home);
    let (built, problems) = crate::roles::build(&saved_roles, |choice| {
        provider_for(&choice.provider, choice.model.as_deref(), None, &router, &saved)
            .map(|p| Box::new(crate::roles::Held(p)) as Box<dyn LlmProvider>)
    });
    problems.iter().for_each(|p| eprintln!("{p}"));
    let roles = crate::roles::shared(built)
        .into_iter()
        .map(|(role, p)| {
            let masked = Arc::new(Shielded::new(p, Arc::clone(&shield)));
            (role, Arc::new(Guarded::new(masked, Arc::clone(&guard), false)) as Arc<dyn LlmProvider>)
        })
        .collect();
    let mut agent = Agent::new(provider, tools, policy, gate, sink, overrides::prompt(system_prompt(&root, trusted)))
        .with_max_turns(job.max_turns)
        .with_context_window(window_for(&chosen, &router))
        .with_reviewer(saved.reviewer.as_ref().and_then(|name| {
            let provider = provider_for(name, None, None, &router, &saved).ok()?;
            let masked = Arc::new(Shielded::new(Arc::from(provider), Arc::clone(&shield)));
            Some(Arc::new(Guarded::new(masked, Arc::clone(&guard), false)) as Arc<dyn LlmProvider>)
        }))
        .with_probe(model_config(&chosen, job.model.as_deref(), job.base_url.as_deref(), &saved).ok())
        .with_advisor(saved.advisor.as_ref().and_then(|settings| {
            crate::app::advisor(settings, |name| {
                let provider = provider_for(name, None, None, &router, &saved).ok()?;
                let masked = Arc::new(Shielded::new(Arc::from(provider), Arc::clone(&shield)));
                Some(Arc::new(Guarded::new(masked, Arc::clone(&guard), false)) as Arc<dyn LlmProvider>)
            })
        }))
        .with_hooks(crate::parity::hooks_for(&home, &root, trusted).0?)
        .with_hook_models(crate::app::hook_models(&router, &saved))
        .with_memory(stabia_core::agents::memory::Memory::new(&home, &root))
        .with_browser(BrowserTool::default())
        .with_squeezer(Arc::new(Squeezer::open(&home)?))
        .with_mcp(home.join("mcp.json"))
        .with_cognition(Arc::new(Cognition::for_project(&home, &root)))
        .with_decisions(Arc::new(Decisions::open(&home)));
    agent.set_roles(roles);
    if let Some(dollars) = job.max_budget {
        agent = agent.with_max_budget(dollars);
    }
    if let Some(native) = crate::app::native_plugins(&root, None) {
        agent = agent.with_native(native);
    }
    // Background workers and teams work here too.
    let agent = agent.with_jobs(Jobs::default());
    Ok(overrides::apply(agent))
}

pub async fn run(job: Headless) -> Result<bool, String> {
    if !["text", "json", "stream-json"].contains(&job.format.as_str()) {
        return Err("--output-format is text, json or stream-json".into());
    }
    match job.input_format.as_str() {
        "text" => {}
        "stream-json" if job.format == "stream-json" => return crate::control::run(job).await,
        "stream-json" => return Err("--input-format stream-json needs --output-format stream-json".into()),
        _ => return Err("--input-format is text or stream-json".into()),
    }
    let printer = Arc::new(Printer(job.format == "stream-json"));
    let mut agent = build(&job, Arc::new(PermissionGate::new(DenyAll)), printer)?;
    let schema = match &job.json_schema {
        Some(text) => Some(serde_json::from_str::<serde_json::Value>(text).map_err(|e| format!("--json-schema: {e}"))?),
        None => None,
    };
    if let Some(schema) = schema.clone() {
        agent = agent.with_output_schema(schema);
    }
    if let Some(id) = &job.resume {
        let (_, messages) = Store::open(&settings::home())?.load(id)?;
        agent.restore(messages);
    }
    let mut result = agent.send(job.prompt.clone(), Default::default()).await.map_err(|e| e.to_string())?;
    // One task and out: what the workers still owe would be lost.
    for _ in 0..3 {
        if agent.workers_running() == 0 {
            break;
        }
        let ask = "Your background workers are still running: use the workers tool with action=wait, then answer.";
        result = agent.send(ask.to_string(), Default::default()).await.map_err(|e| e.to_string())?;
    }
    // A required shape the model did not give is asked for twice more.
    for _ in 0..2 {
        if schema.is_none() || agent.structured().is_some() {
            break;
        }
        let ask = "Give the final answer now by calling structured_output.".to_string();
        result = agent.send(ask, Default::default()).await.map_err(|e| e.to_string())?;
    }
    agent.end_session("other").await;
    let structured = agent.structured();
    if schema.is_some() {
        match &structured {
            Some(value) => result.text = value.to_string(),
            None => return Err("the model did not give an answer matching --json-schema".into()),
        }
    }
    let usage = agent.usage();
    match job.format.as_str() {
        "text" => println!("{}", result.text),
        _ => println!(
            "{}",
            json!({"type": "result", "result": result.text, "completed": result.outcome == SendOutcome::Completed,
                   "structured_output": structured,
                   "input_tokens": usage.prompt_tokens, "output_tokens": usage.completion_tokens,
                   "tokens_per_second": usage.pace.rounded(),
                   "total_cost_usd": usage.cost})
        ),
    }
    Ok(result.outcome == SendOutcome::Completed)
}
