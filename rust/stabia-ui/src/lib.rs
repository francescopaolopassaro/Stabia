//! The terminal interface of Stabia.

mod app;
mod clipboard;
mod commands;
mod config_panel;
mod picture;
mod devops;
mod dock;
mod extra;
mod control;
mod headless;
mod import;
mod lang;
mod markdown;
mod prompts;
mod sessions;
mod status;
mod update;
mod logo;
mod paint;
mod theme;
mod vim;
mod usage;
mod admin;
mod orchestra;
mod parity;
mod paths;
mod git;
mod files;
mod cli;
mod local;
mod market;
mod overrides;
mod remote;
mod roles;
mod router_panel;
mod serve;
mod work;
mod settings;
mod view;

pub use app::{run, Options};
pub use headless::{run as run_headless, Headless};
pub use update::update;

/// Keeps Agent 365's secrets to this process and starts its telemetry when it is asked for.
pub fn start_a365() {
    stabia_core::a365::take_secrets();
    if let Some(problem) = stabia_core::a365::telemetry::start(stabia_core::a365::settings().clone(), &settings::home()) {
        eprintln!("Stabia: {problem}");
    }
}

/// Sends what is left of the telemetry before the program ends.
pub async fn flush_a365() {
    stabia_core::a365::telemetry::flush().await;
}

/// `stabia a365 [serve]`: what Agent 365 is set to do, or the endpoint it calls.
pub async fn a365(words: &[String]) -> Result<(), String> {
    use stabia_core::a365::server;
    match words.first().map(String::as_str) {
        None | Some("status") => println!("{}", stabia_core::a365::settings().describe()),
        Some("serve") => {
            let serve = server::Serve::from(|name| std::env::var(name).ok());
            server::run(stabia_core::a365::settings().clone(), serve).await?;
        }
        Some(other) => return Err(format!("'{other}': stabia a365 [status|serve]")),
    }
    Ok(())
}
pub use overrides::{set as set_overrides, Overrides};

/// `--trust`: the current folder is the user's.
pub fn trust_folder() -> Result<(), String> {
    let root = std::env::current_dir().map_err(|e| e.to_string())?;
    let rules = stabia_core::permissions::PermissionRulesStore::open(settings::home().join("permissions.json"));
    rules.set_trust(&root, stabia_core::permissions::TrustState::Trusted).map_err(|e| e.to_string())
}
pub use serve::serve;
pub use cli::{hooks as hooks_listing, logs, mcp as mcp_command, start_log};

/// `stabia schedule`: tasks that run with Stabia closed.
pub async fn schedule(words: &[String]) -> Result<String, String> {
    use stabia_core::schedules;
    const HOW: &str = "stabia schedule [list] · add \"CRON\" \"TASK\" [accept-edits|auto] · remove ID · run ID";
    let home = settings::home();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["list"] => Ok(schedules::list(&home)),
        ["add", cron, task, rest @ ..] => {
            let folder = std::env::current_dir().map_err(|e| e.to_string())?;
            let id = schedules::add(&home, cron, task, &folder, rest.first().copied().unwrap_or_default())?;
            if let Err(e) = schedules::install(&home, true) {
                let _ = schedules::remove(&home, id);
                return Err(format!("the system's scheduler refused: {e}"));
            }
            Ok(format!("Schedule {id} added: it runs in {} also with Stabia closed. Answers go to logs/schedules.", folder.display()))
        }
        ["remove", id] => {
            let left = schedules::remove(&home, id.parse().map_err(|_| HOW)?)?;
            if !left {
                schedules::install(&home, false)?;
            }
            Ok("Removed.".into())
        }
        ["run", id] => {
            let wanted: usize = id.parse().map_err(|_| HOW)?;
            let found = schedules::load(&home).into_iter().find(|s| s.id == wanted).ok_or("no such schedule")?;
            Ok(format!("Answer in {}", schedules::run(&home, &found).await?.display()))
        }
        ["tick"] => {
            let due = schedules::due(&home, chrono::Local::now());
            for outcome in futures::future::join_all(due.iter().map(|s| schedules::run(&home, s))).await {
                if let Err(e) = outcome {
                    tracing::warn!("{e}");
                }
            }
            Ok(String::new())
        }
        _ => Err(HOW.into()),
    }
}

/// `stabia send`: hands text to the open interface.
pub async fn send_remote(text: &str) -> Result<String, String> {
    remote::send(&settings::home(), text).await
}

pub use commands::{add_provider, list_providers_text, test_provider, NewProvider};

/// Reads an export of `tools/kodinn-export` from standard input and keeps what is new.
pub fn import_kodinn() -> Result<String, String> {
    use std::io::BufRead;
    let export = std::io::stdin()
        .lock()
        .lines()
        .map_while(Result::ok)
        // `dotnet run` may say things of its own first.
        .find_map(|line| {
            let line = line.trim_start_matches('\u{feff}');
            line.starts_with("{\"kodinn\"").then(|| serde_json::from_str::<serde_json::Value>(line).ok()).flatten()
        })
        .ok_or("nothing to import: pipe tools/kodinn-export into this command")?;
    let home = settings::home();
    let mut saved = settings::Settings::load(&home)?;
    let router = stabia_core::free_router::FreeRouter::open_or_recover(&home.join("freerouter"))?;
    let said = import::merge(&export, &mut saved, &router)?;
    saved.save(&home)?;
    Ok(said)
}
