//! Slash commands and the Free Router wizard.

use std::collections::BTreeMap;
use std::sync::Arc;

use stabia_core::free_router::wizard::Criteria;
use stabia_core::llm::catalog::presets;
use stabia_core::permissions::{EditMode, TrustState};

use crate::app::{provider_for, App, Mode, Msg};
use crate::dock::Tab;
use crate::settings::{self, Provider, Settings};

/// The menu shown while typing a command.
pub const MENU: &[(&str, &str)] = &[
    ("/help", "commands and keys"),
    ("/freerouter", "connect a free provider"),
    ("/model", "show or switch who answers"),
    ("/mode", "when writes ask"),
    ("/trust", "trust this folder"),
    ("/dock", "agent, tokens, changes, router, log"),
    ("/clear", "a new conversation"),
    ("/compact", "summarise to free room"),
    ("/resume", "saved conversations"),
    ("/tab", "new or close a tab"),
    ("/update", "install the latest version"),
    ("/wasp", "see the entrance again"),
    ("/quit", "leave"),
];

pub const HELP: &str = "\
Commands
  /freerouter               connect a free provider (wizard)
  /freerouter status | test [TEXT] | on | off | update | strategy smart|balanced|fast | remove N
  /model [PROVIDER [MODEL]] show or switch who answers
  /mode [always-ask | accept-edits | plan | auto]
  /trust [yes | no]         whether this folder is trusted
  /clear                    forget the conversation
  /dock [agent|tasks|tokens|changes|shell|router|models|system|log|off]
  /compact                  summarise the conversation to free room
  /resume [N]               this folder's saved conversations
  /tab [PROVIDER [MODEL]] | /tab close
  /update                   install the latest version
  /wasp                     see the entrance again
  /quit
Keys
  Enter send · Alt+Enter new line · Up/Down history · PageUp/PageDown scroll
  Shift+Tab next mode · Esc stop the turn · Ctrl+C twice to quit
  F2 show or hide the docks · F3 next dock
  Ctrl+T new tab · Alt+1..9 go to a tab";

pub fn mode_name(mode: EditMode) -> &'static str {
    match mode {
        EditMode::AlwaysAsk => "always-ask",
        EditMode::AcceptEdits => "accept-edits",
        EditMode::Plan => "plan",
        EditMode::Auto => "auto",
    }
}

pub(crate) fn run(app: &mut App, line: &str) {
    let mut words = line.split_whitespace();
    let command = words.next().unwrap_or_default().to_lowercase();
    let rest: Vec<&str> = words.collect();
    let first = rest.first().map(|w| w.to_lowercase()).unwrap_or_default();
    match command.as_str() {
        "/help" => app.info(HELP),
        "/quit" | "/exit" => app.quit = true,
        "/clear" => match app.agent.as_mut() {
            Some(agent) => {
                agent.clear();
                app.entries.clear();
                app.session = None;
                app.title.clear();
                app.info("A new conversation.");
            }
            None => app.error("A turn is running: stop it first (Esc)."),
        },
        "/mode" => {
            let wanted = rest.iter().last().map(|w| w.to_lowercase()).unwrap_or_default();
            let all = [EditMode::AlwaysAsk, EditMode::AcceptEdits, EditMode::Plan, EditMode::Auto];
            if let Some(mode) = all.into_iter().find(|m| mode_name(*m) == wanted) {
                app.set_mode(mode);
            } else if !wanted.is_empty() {
                app.error("Modes: always-ask, accept-edits, plan, auto.");
            }
            app.info(format!("Mode: {}.", mode_name(app.policy.edits())));
        }
        "/trust" => {
            let state = match first.as_str() {
                "yes" => Some(TrustState::Trusted),
                "no" => Some(TrustState::Untrusted),
                _ => None,
            };
            if let Some(state) = state {
                if let Err(e) = app.policy.rules().set_trust(app.policy.root(), state) {
                    app.error(format!("could not save: {e}"));
                }
            }
            let now = match app.policy.trust() {
                TrustState::Trusted => "trusted",
                TrustState::Untrusted => "not trusted",
                TrustState::Unknown => "not decided",
            };
            app.info(format!("{}: {now}.", app.policy.root().display()));
        }
        "/model" => model(app, &rest),
        "/wasp" => app.replay_intro(),
        "/dock" => match Tab::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(&first)) {
            Some(tab) => {
                app.dock_tab = tab;
                app.dock_shown = true;
            }
            None if first == "off" => app.dock_shown = false,
            None => {
                let names: Vec<String> = Tab::ALL.iter().map(|t| t.name().to_lowercase()).collect();
                app.info(format!("Docks: {}, off. A wide window is needed.", names.join(", ")));
            }
        },
        "/freerouter" => free_router(app, line[command.len()..].trim()),
        "/compact" | "/compress" => app.compact(),
        "/resume" => resume(app, &first),
        "/tab" if first == "close" => app.close_tab(),
        "/tab" => {
            let provider = rest.first().map_or_else(|| app.default_provider(), |p| p.to_string());
            if let Err(e) = app.new_tab(&provider, rest.get(1).copied()) {
                app.error(e);
            }
        }
        "/update" => {
            app.info("Looking for a newer version…");
            let tx = app.tx.clone();
            tokio::spawn(async move {
                let message = match crate::update::update().await {
                    Ok(Some(version)) => Msg::Info(format!("Stabia {version} installed: restart to use it.")),
                    Ok(None) => Msg::Info("This is the latest version.".into()),
                    Err(e) => Msg::Error(format!("Update failed: {e}")),
                };
                let _ = tx.send(message);
            });
        }
        _ => app.error(format!("Unknown command {command}: /help lists them.")),
    }
}

fn resume(app: &mut App, choice: &str) {
    let found = match &app.sessions {
        Some(store) => store.list(&app.root),
        None => return app.error("Sessions are not available."),
    };
    let found = match found {
        Ok(found) if !found.is_empty() => found,
        Ok(_) => return app.info("No saved conversation in this folder."),
        Err(e) => return app.error(e),
    };
    match choice.parse::<usize>().ok().and_then(|n| found.get(n.checked_sub(1)?)) {
        Some(session) => app.resume(&session.id),
        None => {
            let lines: Vec<String> = found
                .iter()
                .take(15)
                .enumerate()
                .map(|(i, s)| format!("  {:>2}. {}  {}", i + 1, s.when, s.title))
                .collect();
            app.info(format!("Saved here:\n{}\n/resume N to take one up.", lines.join("\n")));
        }
    }
}

fn model(app: &mut App, rest: &[&str]) {
    let Some(id) = rest.first() else {
        let known: Vec<&str> =
            app.settings.providers.keys().map(String::as_str).chain(presets().iter().map(|p| p.id)).collect();
        app.info(format!(
            "Answering: {} · {}\nSwitch with /model PROVIDER [MODEL]. Keys come from <PROVIDER>_API_KEY.\n{}",
            app.provider_name,
            app.model,
            known.join(", ")
        ));
        return;
    };
    if app.agent.is_none() {
        app.error("A turn is running: stop it first (Esc).");
        return;
    }
    match provider_for(id, rest.get(1).copied(), None, &app.router, &app.settings) {
        Ok(provider) => {
            app.provider_name = provider.display_name().to_string();
            app.model = provider.model_id().to_string();
            if let Some(agent) = app.agent.as_mut() {
                agent.swap_provider(provider);
            }
            app.info(format!("Now answering: {} · {}", app.provider_name, app.model));
        }
        Err(e) => app.error(e),
    }
}

fn free_router(app: &mut App, arguments: &str) {
    let (verb, rest) = arguments.split_once(' ').unwrap_or((arguments, ""));
    match verb.to_lowercase().as_str() {
        "" | "wizard" | "setup" => list_providers(app),
        "add" if rest.trim().is_empty() => list_providers(app),
        "add" => choose(app, rest.trim()),
        _ if app.working => app.error("Still working on the previous request."),
        _ => {
            app.working = true;
            let (router, tx, arguments) = (Arc::clone(&app.router), app.tx.clone(), arguments.to_string());
            tokio::spawn(async move {
                let message = match router.command(&arguments).await {
                    Ok(text) => Msg::Info(text),
                    Err(e) => Msg::Error(e),
                };
                let _ = tx.send(message);
                let _ = tx.send(Msg::Finished(Mode::Chat));
            });
        }
    }
}

fn list_providers(app: &mut App) {
    let found = app.router.recommend(&Criteria { take: 10, agentic: true, ..Default::default() });
    if found.is_empty() {
        app.error("No provider to suggest: is the catalog there? Try /freerouter update.");
        return;
    }
    let mut text = String::from("Free providers that can use tools, easiest first:\n");
    for (i, r) in found.iter().enumerate() {
        let effort = ["no sign-up", "email sign-up", "card or phone asked"][usize::from(r.effort.min(2))];
        let community = if r.option.community { " · unofficial gateway" } else { "" };
        text.push_str(&format!("  {:>2}. {} — {} models · {effort}{community}\n", i + 1, r.option.name, r.option.models));
    }
    text.push_str("Type a number, or the name of another provider. Esc leaves.");
    app.info(text);
    app.mode = Mode::Pick(found.into_iter().map(|r| r.option.id).collect());
}

/// Shows how to sign up and asks for what is needed.
fn choose(app: &mut App, choice: &str) {
    let listed = match &app.mode {
        Mode::Pick(ids) => choice.parse::<usize>().ok().and_then(|n| ids.get(n.checked_sub(1)?)).cloned(),
        _ => None,
    };
    let id = listed.or_else(|| {
        let found = app.router.providers(Some(choice));
        let exact = found.iter().find(|p| p.id.eq_ignore_ascii_case(choice) || p.name.eq_ignore_ascii_case(choice));
        match exact.or(found.first().filter(|_| found.len() == 1)) {
            Some(p) => Some(p.id.clone()),
            None => {
                if found.is_empty() {
                    app.error(format!("No provider called '{choice}'."));
                } else {
                    let names: Vec<&str> = found.iter().take(12).map(|p| p.id.as_str()).collect();
                    app.info(format!("Which one? {}", names.join(", ")));
                }
                None
            }
        }
    });
    let Some(help) = id.as_deref().and_then(|id| app.router.registration_help(id, "it")) else {
        return;
    };
    let mut text = format!("{}\n", help.provider);
    if let Some(warning) = &help.warning {
        text.push_str(&format!("⚠ {warning}\n"));
    }
    if let Some(note) = &help.free_note {
        text.push_str(&format!("{note}\n"));
    }
    for (i, step) in help.steps.iter().enumerate() {
        text.push_str(&format!("  {}. {step}\n", i + 1));
    }
    if let Some(url) = help.key_url.as_ref().or(help.signup_url.as_ref()) {
        text.push_str(&format!("→ {url}\n"));
    }
    app.info(text.trim_end().to_string());
    app.mode = Mode::Field { provider: id.unwrap_or_default(), left: help.settings, settings: Vec::new() };
    ask_field(app, help.no_signup);
}

fn ask_field(app: &mut App, no_signup: bool) {
    let Mode::Field { left, .. } = &app.mode else {
        return;
    };
    let question = match left.first() {
        Some(name) => format!("Type {name}:"),
        None if no_signup => "Paste the key, or just press Enter: this one needs no sign-up.".to_string(),
        None => "Paste the key (it is not shown):".to_string(),
    };
    app.info(question);
}

pub(crate) fn wizard_answer(app: &mut App, answer: String) {
    match app.mode.clone() {
        Mode::Chat => {}
        Mode::Pick(_) if answer.is_empty() => {}
        Mode::Pick(_) => choose(app, &answer),
        Mode::Field { provider, mut left, mut settings } if !left.is_empty() => {
            if answer.is_empty() {
                return;
            }
            settings.push((left.remove(0), answer));
            app.mode = Mode::Field { provider, left, settings };
            ask_field(app, false);
        }
        Mode::Field { provider, settings, .. } => connect(app, provider, settings.into_iter().collect(), answer),
    }
}

/// Saves the key and tries a real answer with it.
fn connect(app: &mut App, provider: String, settings: BTreeMap<String, String>, key: String) {
    app.working = true;
    app.info("Checking the key…");
    let (router, tx, retry) = (Arc::clone(&app.router), app.tx.clone(), app.mode.clone());
    tokio::spawn(async move {
        let next = match router.add_key(&provider, &key, settings, None).await {
            Ok(stored) => {
                let _ = tx.send(Msg::Info(format!("Saved: {}. Trying it…", stored.label)));
                let message = match router.test_key(&stored.id).await {
                    Ok(t) => Msg::Info(format!(
                        "It works: {} answered \"{}\" in {:.1} s.",
                        t.model,
                        t.reply.trim(),
                        t.elapsed.as_secs_f32()
                    )),
                    Err(e) => Msg::Error(format!("The key is saved, but the test failed: {e}")),
                };
                let _ = tx.send(message);
                Mode::Chat
            }
            Err(e) => {
                let _ = tx.send(Msg::Error(format!("{e}\nTry again, or Esc to leave.")));
                retry
            }
        };
        let _ = tx.send(Msg::Finished(next));
    });
}

/// What `stabia provider add` takes.
pub struct NewProvider {
    pub name: String,
    pub kind: String,
    pub model: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub default: bool,
}

pub fn add_provider(new: NewProvider) -> Result<String, String> {
    let kind = serde_json::from_value(serde_json::Value::String(new.kind.clone()))
        .map_err(|_| format!("unknown kind '{}': openai-compatible, anthropic, ollama, desireeia", new.kind))?;
    let home = settings::home();
    let mut saved = Settings::load(&home)?;
    let provider = Provider::new(kind, new.model, new.base_url, new.api_key.as_deref())?;
    saved.providers.insert(new.name.clone(), provider);
    if new.default {
        saved.default_provider = Some(new.name.clone());
    }
    saved.save(&home)?;
    Ok(format!("Saved provider '{}'.", new.name))
}

pub fn list_providers_text() -> Result<String, String> {
    let saved = Settings::load(&settings::home())?;
    if saved.providers.is_empty() {
        return Ok("No provider saved: stabia provider add NAME --model M --base-url URL".into());
    }
    let lines: Vec<String> = saved
        .providers
        .iter()
        .map(|(name, p)| {
            let star = if saved.default_provider.as_deref() == Some(name) { "*" } else { " " };
            let key = if p.has_key() { "key saved" } else { "no key" };
            format!("{star} {name} · {} · {} · {key}", p.model, p.base_url)
        })
        .collect();
    Ok(lines.join("\n"))
}

/// A very short real request, to see that the provider answers.
pub async fn test_provider(name: &str) -> Result<String, String> {
    let saved = Settings::load(&settings::home())?;
    let provider = saved.providers.get(name).ok_or_else(|| format!("no provider '{name}'"))?;
    let provider = stabia_core::llm::catalog::create_provider(provider.config(name)?).map_err(|e| e.to_string())?;
    let ask = [stabia_core::llm::ChatMessage::user("Reply with just the word: ok")];
    let started = std::time::Instant::now();
    let answer = provider.chat(&ask, &[], Default::default()).await.map_err(|e| e.to_string())?;
    Ok(format!("{} answered \"{}\" in {:.1} s", provider.model_id(), answer.text.trim(), started.elapsed().as_secs_f32()))
}
