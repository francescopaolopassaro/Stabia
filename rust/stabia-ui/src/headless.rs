//! `stabia -p "goal"`: one turn without a screen, for scripts. Nothing is asked, so whatever
//! would need an approval is refused.

use std::io::Write;
use std::sync::Arc;

use serde_json::json;

use stabia_core::agents::extensions::Hooks;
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
}

struct Printer(bool);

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
    let edits = match job.mode.as_deref() {
        None | Some("always-ask") => EditMode::AlwaysAsk,
        Some("accept-edits") => EditMode::AcceptEdits,
        Some("plan") => EditMode::Plan,
        Some("auto") => EditMode::Auto,
        Some(other) => return Err(format!("unknown permission mode '{other}'")),
    };
    let rules = Arc::new(PermissionRulesStore::open(home.join("permissions.json")));
    let (_, _, posix) = shell_program();
    let policy = Arc::new(PermissionPolicy::new(root.clone(), rules, edits).with_posix_shell(posix));
    let trusted = policy.trust() == TrustState::Trusted;
    let mut tools = ToolRegistry::new(root.clone());
    register_builtins(&mut tools);
    let shield = Arc::new(Shield::open(&home)?);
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
    let mut agent = Agent::new(provider, tools, policy, gate, sink, system_prompt(&root, trusted))
        .with_max_turns(job.max_turns)
        .with_context_window(window_for(&chosen, &router))
        .with_hooks(Hooks::load(&home)?)
        .with_memory(stabia_core::agents::memory::Memory::new(&home, &root))
        .with_browser(BrowserTool::default())
        .with_squeezer(Arc::new(Squeezer::open(&home)?))
        .with_mcp(home.join("mcp.json"))
        .with_cognition(Arc::new(Cognition::for_project(&home, &root)))
        .with_decisions(Arc::new(Decisions::open(&home)));
    agent.set_roles(roles);
    Ok(agent)
}

pub async fn run(job: Headless) -> Result<bool, String> {
    if !["text", "json", "stream-json"].contains(&job.format.as_str()) {
        return Err("--output-format is text, json or stream-json".into());
    }
    let printer = Arc::new(Printer(job.format == "stream-json"));
    let mut agent = build(&job, Arc::new(PermissionGate::new(DenyAll)), printer)?;
    let result = agent.send(job.prompt.clone(), Default::default()).await.map_err(|e| e.to_string())?;
    let usage = agent.usage();
    match job.format.as_str() {
        "text" => println!("{}", result.text),
        _ => println!(
            "{}",
            json!({"type": "result", "result": result.text, "completed": result.outcome == SendOutcome::Completed,
                   "input_tokens": usage.prompt_tokens, "output_tokens": usage.completion_tokens})
        ),
    }
    Ok(result.outcome == SendOutcome::Completed)
}
