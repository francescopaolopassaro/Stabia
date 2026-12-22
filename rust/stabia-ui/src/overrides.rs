//! What the command line says about this run only: it holds for every agent started.

use std::path::PathBuf;
use std::sync::OnceLock;

use stabia_core::agents::Agent;

#[derive(Debug, Default, Clone)]
pub struct Overrides {
    /// In place of Stabia's own system prompt.
    pub system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    pub allowed_tools: Option<Vec<String>>,
    pub disallowed_tools: Vec<String>,
    /// Folders besides the project that may be read.
    pub add_dirs: Vec<PathBuf>,
    pub mcp_config: Option<PathBuf>,
    /// A provider to fall back to when the main one fails.
    pub fallback_provider: Option<String>,
    pub fallback_model: Option<String>,
    /// Thinking level.
    pub effort: Option<String>,
    /// Plugins besides the installed ones.
    pub plugin_dirs: Vec<PathBuf>,
}

static SET: OnceLock<Overrides> = OnceLock::new();

pub fn set(overrides: Overrides) {
    let _ = SET.set(overrides);
}

pub(crate) fn get() -> &'static Overrides {
    SET.get_or_init(Overrides::default)
}

pub(crate) fn prompt(own: String) -> String {
    let mut prompt = get().system_prompt.clone().unwrap_or(own);
    if let Some(more) = &get().append_system_prompt {
        prompt.push_str("\n\n");
        prompt.push_str(more);
    }
    prompt
}

/// `name` inside every plugin that has it.
pub(crate) fn plugin_folders(name: &str) -> Vec<PathBuf> {
    // Tests must not read the user's plugins.
    if cfg!(test) {
        return Vec::new();
    }
    stabia_core::agents::plugins::plugins(&crate::settings::home(), &get().plugin_dirs)
        .into_iter()
        .map(|p| p.folder.join(name))
        .filter(|p| p.exists())
        .collect()
}

/// The tool filter and MCP file of the command line.
pub(crate) fn apply(mut agent: Agent) -> Agent {
    let set = get();
    if set.allowed_tools.is_some() || !set.disallowed_tools.is_empty() {
        agent = agent.with_tool_filter(set.allowed_tools.clone(), set.disallowed_tools.clone());
    }
    if let Some(file) = &set.mcp_config {
        agent = agent.with_mcp(file.clone());
    }
    for file in plugin_folders("mcp.json") {
        agent = agent.with_more_mcp(file);
    }
    agent
}
