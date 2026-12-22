//! The terminal interface of Stabia.

mod app;
mod clipboard;
mod commands;
mod dock;
mod extra;
mod control;
mod headless;
mod lang;
mod markdown;
mod prompts;
mod sessions;
mod update;
mod theme;
mod vim;
mod usage;
mod admin;
mod orchestra;
mod parity;
mod local;
mod market;
mod overrides;
mod remote;
mod roles;
mod serve;
mod work;
mod settings;
mod view;
pub mod wasp;

pub use app::{run, Options};
pub use headless::{run as run_headless, Headless};
pub use update::update;
pub use overrides::{set as set_overrides, Overrides};

/// `--trust`: the current folder is the user's.
pub fn trust_folder() -> Result<(), String> {
    let root = std::env::current_dir().map_err(|e| e.to_string())?;
    let rules = stabia_core::permissions::PermissionRulesStore::open(settings::home().join("permissions.json"));
    rules.set_trust(&root, stabia_core::permissions::TrustState::Trusted).map_err(|e| e.to_string())
}
pub use serve::serve;

/// `stabia send`: hands text to the open interface.
pub async fn send_remote(text: &str) -> Result<String, String> {
    remote::send(&settings::home(), text).await
}

pub use commands::{add_provider, list_providers_text, test_provider, NewProvider};
