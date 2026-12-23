//! `/skills`, `/mcp`, `/hooks`: what extends the agent.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use stabia_core::agents::extensions::find_skills;
use stabia_core::agents::market;

use crate::app::{App, Msg};
use crate::settings;

pub(crate) fn run(app: &mut App, command: &str, rest: &[&str]) -> bool {
    match command {
        "/skills" => skills(app, rest),
        "/mcp" => mcp(app, rest),
        "/hooks" if rest.first() != Some(&"edit") => crate::parity::hooks(app, rest),
        "/hooks" => app.info(format!(
            "Edit {}:\n{{\"PreToolUse\": [{{\"matcher\": \"shell_execute\", \"command\": \"...\"}}], \"PostToolUse\": [], \"Stop\": []}}\n\
             A hook reads the event as JSON; exit code 2 refuses the call. A project's .stabia/hooks.json runs once approved with /hooks review.",
            settings::home().join("hooks.json").display()
        )),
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

fn mcp(app: &mut App, rest: &[&str]) {
    if crate::parity::mcp(app, rest) {
        return;
    }
    match mcp_words(&settings::home(), rest) {
        Ok(said) => app.info(said),
        Err(e) => app.error(e),
    }
}

/// A server's entry from the words after its name: options, then a command or an address.
fn server_from(words: &[&str]) -> Result<Value, String> {
    let (mut env, mut headers) = (serde_json::Map::new(), serde_json::Map::new());
    let mut cwd = None;
    let mut words = words;
    loop {
        match words {
            ["-e" | "--env", pair, rest @ ..] => {
                let (key, value) = pair.split_once('=').ok_or("-e takes KEY=VALUE")?;
                env.insert(key.into(), value.into());
                words = rest;
            }
            ["-H" | "--header", pair, rest @ ..] => {
                let (key, value) = pair.split_once(':').ok_or("-H takes 'Name: value'")?;
                headers.insert(key.trim().into(), value.trim().into());
                words = rest;
            }
            ["--cwd", folder, rest @ ..] => {
                cwd = Some(folder.to_string());
                words = rest;
            }
            ["--", rest @ ..] => {
                words = rest;
                break;
            }
            _ => break,
        }
    }
    let mut server = match words {
        [url] if url.starts_with("http://") || url.starts_with("https://") => json!({"url": url}),
        [] => return Err("give a command or an address".into()),
        command => json!({"command": command}),
    };
    if !env.is_empty() {
        server["env"] = env.into();
    }
    if !headers.is_empty() {
        server["headers"] = headers.into();
    }
    if let Some(cwd) = cwd {
        server["cwd"] = cwd.into();
    }
    Ok(server)
}

/// The list, `add`, `remove` and `edit`. `mcp.json` is rewritten as it is, so that what Stabia
/// does not know about is kept.
pub(crate) fn mcp_words(home: &std::path::Path, rest: &[&str]) -> Result<String, String> {
    let file = home.join("mcp.json");
    let mut config: Value = match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("mcp.json: {e}"))?,
        Err(_) => json!({"servers": {}}),
    };
    if !config["servers"].is_object() {
        config["servers"] = json!({});
    }
    let save = |config: &Value, said: String| {
        std::fs::create_dir_all(home)
            .and_then(|()| std::fs::write(&file, serde_json::to_string_pretty(config).unwrap_or_default()))
            .map(|()| said)
            .map_err(|e| format!("mcp.json: {e}"))
    };
    match rest {
        [] => {
            let lines: Vec<String> = config["servers"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, server)| {
                    if server["disabled"] == true {
                        return format!("  {name}: off (/mcp enable {name})");
                    }
                    if let Some(url) = server["url"].as_str() {
                        let signed = if stabia_core::mcp::oauth::signed_in(home, name) { " · signed in" } else { "" };
                        return format!("  {name}: {url}{signed}");
                    }
                    let command: Vec<&str> = server["command"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                    // Arguments can carry keys: only the program is shown.
                    format!("  {name}: {} ({} arguments)", command.first().copied().unwrap_or("?"), command.len().saturating_sub(1))
                })
                .collect();
            let list = if lines.is_empty() { "No MCP server.".to_string() } else { lines.join("\n") };
            Ok(format!("{list}\n/mcp NAME · add NAME COMMAND|URL · remove NAME · login NAME · reload (in {})", file.display()))
        }
        ["add", name, words @ ..] if !words.is_empty() => {
            let server = server_from(words)?;
            config["servers"][*name] = server;
            save(&config, format!("MCP server '{name}' added: new tabs start it."))
        }
        [verb @ ("enable" | "disable"), name] => {
            let Some(server) = config["servers"].get_mut(*name).and_then(Value::as_object_mut) else {
                return Err(format!("No MCP server '{name}'."));
            };
            if *verb == "disable" {
                server.insert("disabled".into(), true.into());
            } else {
                server.remove("disabled");
            }
            save(&config, format!("MCP server '{name}' {verb}d: new tabs follow."))
        }
        ["remove", name] => {
            if config["servers"].as_object_mut().and_then(|s| s.remove(*name)).is_none() {
                return Err(format!("No MCP server '{name}'."));
            }
            save(&config, format!("MCP server '{name}' removed."))
        }
        ["edit"] => Ok(format!("Edit {}", file.display())),
        _ => Err("mcp [list | NAME | add NAME [-e K=V] [--cwd DIR] [-H 'K: V'] COMMAND|URL | remove NAME | enable NAME | disable NAME | login NAME | logout NAME | reload | edit]".into()),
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
            let mut list = if lines.is_empty() { "No plugins installed.".to_string() } else { lines.join("\n") };
            for p in stabia_core::plugins::find(&home, &[]) {
                let state = if p.approved { "approved" } else { "not approved: it does not run" };
                list.push_str(&format!("\n  {} · native library · {state}", p.name));
            }
            app.info(format!("{list}\n/plugins install OWNER/REPO|FILE.zip · remove NAME · approve NAME · revoke NAME · /reload-plugins"));
        }
        ["install", source] => {
            let source = source.to_string();
            app.info("Installing the plugin…");
            let (tx, chat) = (app.tx.clone(), app.id);
            tokio::spawn(async move {
                let outcome = plugins::install(&settings::home(), &source).await.map(|added| format!(
                    "Plugin '{}' installed ({}){}. It can add commands and start programs: use it if you trust \
                     its source. /reload-plugins to load it; a native library also needs /plugins approve.",
                    added.name,
                    added.parts(),
                    added.title().map(|t| format!(": {t}")).unwrap_or_default()
                ));
                let _ = tx.send(Msg::Note(chat, outcome));
            });
        }
        [verb @ ("approve" | "revoke"), name] => match stabia_core::plugins::approve(&home, name, *verb == "approve") {
            Ok(library) if *verb == "approve" => app.info(format!(
                "Approved {library}. It runs your computer's code with your rights. New tabs load it; a changed file asks again."
            )),
            Ok(library) => app.info(format!("{library} no longer runs in new tabs.")),
            Err(e) => app.error(e),
        },
        ["remove", name] => match plugins::remove(&home, name) {
            Ok(()) => app.info(format!("Plugin '{name}' removed. /reload-plugins to unload it.")),
            Err(e) => app.error(e),
        },
        _ => app.error("/plugins [list | install OWNER/REPO | remove NAME | approve NAME | revoke NAME]"),
    }
}
