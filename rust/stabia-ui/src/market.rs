//! `/skills`, `/mcp`, `/hooks`: what extends the agent.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use stabia_core::agents::extensions::{find_skills, Hooks};
use stabia_core::agents::market;

use crate::app::{App, Msg};
use crate::settings;

pub(crate) fn run(app: &mut App, command: &str, rest: &[&str]) -> bool {
    match command {
        "/skills" => skills(app, rest),
        "/mcp" => mcp(app, rest),
        "/hooks" => hooks(app, rest),
        "/plugins" => plugins(app, rest),
        "/reload-plugins" => {
            let (provider, model) = (app.provider_id.clone(), app.model.clone());
            match app.new_tab(&provider, Some(&model)) {
                Ok(()) => app.info("A new tab with the plugins as they are now."),
                Err(e) => app.error(e),
            }
        }
        _ => return false,
    }
    true
}

fn skill_folder(root: &Path, project: bool) -> PathBuf {
    if project { root.join(".stabia").join("skills") } else { settings::home().join("skills") }
}

fn skills(app: &mut App, rest: &[&str]) {
    let project = rest.contains(&"--project");
    let rest: Vec<&str> = rest.iter().copied().filter(|w| *w != "--project").collect();
    let home = settings::home();
    match rest.as_slice() {
        [] => {
            let found = find_skills(&[skill_folder(&app.root, false), skill_folder(&app.root, true)]);
            let lines: Vec<String> = found.iter().map(|s| format!("  {} — {}", s.name, s.description)).collect();
            let list = if lines.is_empty() { "No skill installed.".to_string() } else { lines.join("\n") };
            app.info(format!("{list}\n/skills market [TEXT] · install NAME · remove NAME [--project] · repos [add|remove OWNER/REPO]"));
        }
        ["market"] | ["market", _] => {
            let wanted = rest.get(1).copied().unwrap_or_default().to_string();
            let tx = app.tx.clone();
            app.info("Reading the skill market…");
            tokio::spawn(async move {
                let (found, problems) = market::search(&market::repos(&home), &wanted).await;
                let mut text: String = found.iter().take(60).map(|s| format!("  {} ({})\n", s.name, s.repo)).collect();
                text.push_str(&format!("{} skill(s). /skills install NAME", found.len()));
                for problem in problems {
                    text.push_str(&format!("\n{problem}"));
                }
                let _ = tx.send(Msg::Info(text));
            });
        }
        ["install", name] => {
            let (tx, name, folder) = (app.tx.clone(), name.to_string(), skill_folder(&app.root, project));
            app.info(format!("Looking for {name}…"));
            tokio::spawn(async move {
                let (found, problems) = market::search(&market::repos(&home), &name).await;
                let message = match found.iter().find(|s| s.name.eq_ignore_ascii_case(&name)) {
                    Some(skill) => match market::install(skill, &folder).await {
                        Ok(path) => Msg::Info(format!(
                            "Installed from {} in {}. A skill is instructions the agent follows: read it before use. \
                             New tabs see it.",
                            skill.repo,
                            path.display()
                        )),
                        Err(e) => Msg::Error(e),
                    },
                    None => Msg::Error(format!("No skill '{name}'. {}", problems.join("; "))),
                };
                let _ = tx.send(message);
            });
        }
        ["remove", name] => {
            let found = find_skills(&[skill_folder(&app.root, project)]);
            match found.iter().find(|s| s.name.eq_ignore_ascii_case(name)).and_then(|s| s.file.parent()) {
                Some(folder) => match std::fs::remove_dir_all(folder) {
                    Ok(()) => app.info(format!("Removed {}.", folder.display())),
                    Err(e) => app.error(e.to_string()),
                },
                None => app.error(format!("No installed skill '{name}' there.")),
            }
        }
        ["repos"] => app.info(market::repos(&home).join("\n")),
        ["repos", action @ ("add" | "remove"), repo] => {
            let Some(repo) = market::normalize(repo) else {
                return app.error("Give OWNER/REPO or a github.com address.");
            };
            let mut list = market::repos(&home);
            list.retain(|r| *r != repo || repo == market::DEFAULT_REPO);
            if *action == "add" && !list.contains(&repo) {
                list.push(repo);
            }
            match market::set_repos(&home, &list) {
                Ok(()) => app.info(list.join("\n")),
                Err(e) => app.error(e),
            }
        }
        _ => app.error("/skills [market [TEXT] | install NAME | remove NAME | repos [add|remove OWNER/REPO]] [--project]"),
    }
}

/// `mcp.json` as it is, so that what Stabia does not know about is kept.
fn mcp(app: &mut App, rest: &[&str]) {
    let file = settings::home().join("mcp.json");
    let mut config: Value = match std::fs::read_to_string(&file) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(config) => config,
            Err(e) => return app.error(format!("mcp.json: {e}")),
        },
        Err(_) => json!({"servers": {}}),
    };
    if !config["servers"].is_object() {
        config["servers"] = json!({});
    }
    let save = |app: &mut App, config: &Value, said: String| {
        let written = std::fs::create_dir_all(settings::home())
            .and_then(|()| std::fs::write(&file, serde_json::to_string_pretty(config).unwrap_or_default()));
        match written {
            Ok(()) => app.info(said),
            Err(e) => app.error(format!("mcp.json: {e}")),
        }
    };
    match rest {
        [] => {
            let lines: Vec<String> = config["servers"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, server)| {
                    let command: Vec<&str> = server["command"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                    // Arguments can carry keys: only the program is shown.
                    format!("  {name}: {} ({} arguments)", command.first().copied().unwrap_or("?"), command.len().saturating_sub(1))
                })
                .collect();
            let list = if lines.is_empty() { "No MCP server.".to_string() } else { lines.join("\n") };
            app.info(format!("{list}\n/mcp add NAME COMMAND [ARGS] · remove NAME · reload (in {})", file.display()));
        }
        ["add", name, url] if url.starts_with("http://") || url.starts_with("https://") => {
            config["servers"][*name] = json!({"url": url});
            save(app, &config, format!("MCP server '{name}' added over HTTP; add headers in mcp.json if it needs a token."));
        }
        ["add", name, command @ ..] if !command.is_empty() => {
            config["servers"][*name] = json!({"command": command});
            save(app, &config, format!("MCP server '{name}' added: new tabs start it."));
        }
        ["remove", name] => {
            if config["servers"].as_object_mut().and_then(|s| s.remove(*name)).is_none() {
                return app.error(format!("No MCP server '{name}'."));
            }
            save(app, &config, format!("MCP server '{name}' removed."));
        }
        ["reload"] => {
            let provider = app.provider_id.clone();
            match app.new_tab(&provider, None) {
                Ok(()) => app.info("A new tab: it starts the servers as mcp.json is now."),
                Err(e) => app.error(e),
            }
        }
        ["edit"] => app.info(format!("Edit {}", file.display())),
        _ => app.error("/mcp [add NAME COMMAND [ARGS] | remove NAME | reload | edit]"),
    }
}

fn plugins(app: &mut App, rest: &[&str]) {
    use stabia_core::agents::plugins;
    let home = settings::home();
    match rest {
        [] | ["list"] => {
            let lines: Vec<String> = plugins::plugins(&home, &[])
                .iter()
                .map(|p| format!("  {} · {} · {}", p.name, p.parts(), p.description))
                .collect();
            let list = if lines.is_empty() { "No plugins installed.".to_string() } else { lines.join("\n") };
            app.info(format!("{list}\n/plugins install OWNER/REPO · remove NAME · /reload-plugins"));
        }
        ["install", source] => {
            let source = source.to_string();
            app.info("Installing the plugin…");
            let (tx, chat) = (app.tx.clone(), app.id);
            tokio::spawn(async move {
                let outcome = plugins::install(&settings::home(), &source).await.map(|added| format!(
                    "Plugin '{}' installed ({}). It can add commands and start programs: use it if you trust \
                     its source. /reload-plugins to load it.",
                    added.name,
                    added.parts()
                ));
                let _ = tx.send(Msg::Note(chat, outcome));
            });
        }
        ["remove", name] => match plugins::remove(&home, name) {
            Ok(()) => app.info(format!("Plugin '{name}' removed. /reload-plugins to unload it.")),
            Err(e) => app.error(e),
        },
        _ => app.error("/plugins [list | install OWNER/REPO | remove NAME]"),
    }
}

fn hooks(app: &mut App, rest: &[&str]) {
    let home = settings::home();
    let file = home.join("hooks.json");
    if rest.first() == Some(&"edit") {
        return app.info(format!(
            "Edit {}:\n{{\"PreToolUse\": [{{\"matcher\": \"shell_execute\", \"command\": \"...\"}}], \"PostToolUse\": [], \"Stop\": []}}\n\
             A hook reads the event as JSON; exit code 2 refuses the call. New tabs read the file.",
            file.display()
        ));
    }
    match Hooks::load(&home) {
        Ok(hooks) => {
            let mut text = String::new();
            for (event, list) in [("PreToolUse", &hooks.before), ("PostToolUse", &hooks.after), ("Stop", &hooks.stop)] {
                for hook in list {
                    let matcher = if hook.matcher.is_empty() { "every tool" } else { &hook.matcher };
                    text.push_str(&format!("  {event} · {matcher} · {}\n", hook.command));
                }
            }
            if text.is_empty() {
                text = "No hook.\n".into();
            }
            app.info(format!("{text}/hooks edit · only your own hooks run, never a project's"));
        }
        Err(e) => app.error(e),
    }
}
