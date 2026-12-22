//! The terminal interface of Stabia.

mod app;
mod commands;
mod dock;
mod extra;
mod headless;
mod markdown;
mod prompts;
mod sessions;
mod update;
mod usage;
mod admin;
mod orchestra;
mod local;
mod market;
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
pub use serve::serve;

/// `stabia send`: hands text to the open interface.
pub async fn send_remote(text: &str) -> Result<String, String> {
    remote::send(&settings::home(), text).await
}

pub use commands::{add_provider, list_providers_text, test_provider, NewProvider};
