//! The rest of the commands: signing in to MCP servers, hooks of the user and of a project,
//! sessions of every folder, the file viewer, editors that are running, and agent types.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use stabia_core::agents::extensions::{inspect_mcp, Hooks};
use stabia_core::agents::hooks::EVENTS;
use stabia_core::mcp::oauth;
use sysinfo::{ProcessesToUpdate, System};

use crate::app::{App, Msg};
use crate::settings;

// ---- hooks -------------------------------------------------------------------------------

fn approvals(home: &Path) -> PathBuf {
    home.join("hook-approvals.json")
}

/// The project's hooks, and those kept out of the repository.
const PROJECT_FILES: [&str; 2] = ["hooks.json", "hooks.local.json"];

/// What the project's files say now, as one text: what is shown for approval and fingerprinted.
fn project_text(root: &Path) -> Option<String> {
    let found: Vec<String> = PROJECT_FILES
        .iter()
        .filter_map(|name| std::fs::read_to_string(root.join(".stabia").join(name)).ok().map(|t| (name, t)))
        // One file alone reads as before, so what was approved stays approved.
        .map(|(name, text)| if *name == "hooks.json" { text } else { format!("\n# {name}\n{text}") })
        .collect();
    (!found.is_empty()).then(|| found.concat())
}

fn fingerprint(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn approved(home: &Path) -> HashMap<String, String> {
    std::fs::read_to_string(approvals(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// The user's hooks, and the project's when the folder is trusted and its file was approved as it
/// is now. The second value says that a project file is waiting for `/hooks review`.
pub(crate) fn hooks_for(home: &Path, root: &Path, trusted: bool) -> (Result<Hooks, String>, bool) {
    if crate::settings::Settings::load(home).is_ok_and(|s| s.disable_all_hooks == Some(true)) {
        return (Ok(Hooks::default()), false);
    }
    let mut hooks = match Hooks::load(home) {
        Ok(hooks) => hooks,
        Err(e) => return (Err(e), false),
    };
    let Some(text) = project_text(root) else {
        return (Ok(hooks), false);
    };
    if !trusted || approved(home).get(&root.display().to_string()) != Some(&fingerprint(&text)) {
        return (Ok(hooks), true);
    }
    let folder = root.join(".stabia");
    for name in PROJECT_FILES {
        match Hooks::load_file(&folder, name) {
            Ok(more) => hooks.extend(more.of_the_project()),
            Err(e) => return (Err(e), false),
        }
    }
    (Ok(hooks), false)
}


fn user_hooks(home: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(home.join("hooks.json")) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("hooks.json: {e}")),
        Err(_) => Ok(json!({})),
    }
}

fn write_hooks(home: &Path, all: &Value) -> Result<(), String> {
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(all).map_err(|e| e.to_string())?;
    std::fs::write(home.join("hooks.json"), text).map_err(|e| e.to_string())
}

/// Adds a hook of the user's; `matcher` is empty for every tool.
pub(crate) fn add_hook(home: &Path, event: &str, matcher: &str, command: &str) -> Result<(), String> {
    let event = EVENTS.iter().find(|e| e.eq_ignore_ascii_case(event)).ok_or_else(|| format!("the events: {}", EVENTS.join(", ")))?;
    let mut all = user_hooks(home)?;
    let list = &mut all[*event];
    if !list.is_array() {
        *list = json!([]);
    }
    if let Some(list) = list.as_array_mut() {
        list.push(json!({"matcher": matcher, "command": command}));
    }
    write_hooks(home, &all)
}

pub(crate) fn remove_hook(home: &Path, event: &str, number: usize) -> Result<(), String> {
    let event = EVENTS.iter().find(|e| e.eq_ignore_ascii_case(event)).ok_or_else(|| format!("the events: {}", EVENTS.join(", ")))?;
    let mut all = user_hooks(home)?;
    let list = all[*event].as_array_mut().filter(|l| number >= 1 && number <= l.len()).ok_or("no such hook: /hooks numbers them")?;
    list.remove(number - 1);
    write_hooks(home, &all)
}

/// An event of the interface, for the hooks of the folder in front.
pub(crate) fn fire(app: &App, event: &'static str, matched: Option<&str>, fields: Value) {
    let trusted = app.policy.trust() == stabia_core::permissions::TrustState::Trusted;
    if let Ok(hooks) = hooks_for(&settings::home(), &app.root, trusted).0 {
        if !cfg!(test) {
            hooks.notify(event, matched.map(str::to_string), fields, app.root.clone());
        }
    }
}

/// Gives the tab in front the hooks as the files are now.
fn apply_hooks(app: &mut App) {
    let trusted = app.policy.trust() == stabia_core::permissions::TrustState::Trusted;
    let (hooks, waiting) = hooks_for(&settings::home(), &app.root, trusted);
    match (hooks, app.agent.as_mut()) {
        (Ok(hooks), Some(agent)) => {
            agent.set_hooks(hooks);
            app.info(if waiting {
                "Hooks applied to this tab; the project's are not (see /hooks review)."
            } else {
                "Hooks applied to this tab."
            });
        }
        (Err(e), _) => app.error(e),
        (_, None) => app.error("A turn is running: stop it first (Esc)."),
    }
}

pub(crate) fn hooks(app: &mut App, rest: &[&str]) {
    let home = settings::home();
    match rest {
        ["add", event, matcher, command @ ..] if !command.is_empty() => {
            let matcher = if *matcher == "*" { "" } else { matcher };
            match add_hook(&home, event, matcher, &command.join(" ")) {
                Ok(()) => apply_hooks(app),
                Err(e) => app.error(e),
            }
        }
        ["remove", event, number] => match remove_hook(&home, event, number.parse().unwrap_or(0)) {
            Ok(()) => apply_hooks(app),
            Err(e) => app.error(e),
        },
        ["review"] => match project_text(&app.root) {
            Some(text) => app.info(format!(
                "{}:\n{text}\nThese are programs that will run on this machine. /hooks review approve to accept the files as they are.",
                app.root.join(".stabia").display()
            )),
            None => apply_hooks(app),
        },
        ["review", "approve"] => {
            if app.policy.trust() != stabia_core::permissions::TrustState::Trusted {
                return app.error("Trust the folder first (/trust).");
            }
            let Some(text) = project_text(&app.root) else {
                return app.error("This project has no .stabia/hooks.json.");
            };
            let mut all = approved(&home);
            all.insert(app.root.display().to_string(), fingerprint(&text));
            let written = serde_json::to_string_pretty(&all)
                .map_err(|e| e.to_string())
                .and_then(|t| std::fs::write(approvals(&home), t).map_err(|e| e.to_string()));
            match written {
                Ok(()) => apply_hooks(app),
                Err(e) => app.error(e),
            }
        }
        _ => {
            let trusted = app.policy.trust() == stabia_core::permissions::TrustState::Trusted;
            match hooks_text(&home, &app.root, trusted) {
                Ok(text) => app.info(format!("{text}/hooks add EVENT TOOL|* COMMAND · remove EVENT N · review · edit")),
                Err(e) => app.error(e),
            }
        }
    }
}

/// The user's hooks, numbered by event, and what stands with the project's.
pub(crate) fn hooks_text(home: &Path, root: &Path, trusted: bool) -> Result<String, String> {
    let hooks = Hooks::load(home)?;
    let mut text = String::new();
    let mut count: HashMap<&str, usize> = HashMap::new();
    for hook in hooks.all() {
        let at = count.entry(&hook.event).or_default();
        *at += 1;
        let matcher = if hook.matcher.is_empty() { "everything" } else { &hook.matcher };
        text.push_str(&format!("  {} {at} · {matcher} · {}\n", hook.event, hook.what()));
    }
    for problem in &hooks.problems {
        text.push_str(&format!("  ! {problem}\n"));
    }
    if text.is_empty() {
        text = "No hook of yours.\n".into();
    }
    if project_text(root).is_some() {
        let waiting = hooks_for(home, root, trusted).1;
        text.push_str(if waiting { "  The project has hooks that do not run yet: /hooks review\n" } else { "  The project's hooks are approved and run.\n" });
    }
    Ok(text)
}

// ---- session marks -----------------------------------------------------------------------

fn marks(home: &Path) -> HashMap<String, usize> {
    std::fs::read_to_string(home.join("marks.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Keeps the colour of a saved conversation.
pub(crate) fn mark(home: &Path, session: &str, color: Option<usize>) {
    let mut all = marks(home);
    if all.get(session) == color.as_ref() {
        return;
    }
    match color {
        Some(color) => all.insert(session.to_string(), color),
        None => all.remove(session),
    };
    let _ = std::fs::write(home.join("marks.json"), serde_json::to_string(&all).unwrap_or_default());
}

pub(crate) fn marked(home: &Path, session: &str) -> Option<usize> {
    marks(home).get(session).copied()
}

// ---- MCP ---------------------------------------------------------------------------------

fn mcp_address(home: &Path, name: &str) -> Result<(String, Option<String>), String> {
    let text = std::fs::read_to_string(home.join("mcp.json")).map_err(|_| "no mcp.json yet".to_string())?;
    let all: Value = serde_json::from_str(&text).map_err(|e| format!("mcp.json: {e}"))?;
    let server = &all["servers"][name];
    let url = server["url"].as_str().ok_or_else(|| format!("'{name}' is not a server over HTTP"))?;
    Ok((url.to_string(), server["client_id"].as_str().map(str::to_string)))
}

/// `/mcp login|logout NAME`, `/mcp reload`, `/mcp NAME`. False: not one of these.
pub(crate) fn mcp(app: &mut App, rest: &[&str]) -> bool {
    let home = settings::home();
    match rest {
        ["login", name] => match mcp_address(&home, name) {
            Ok((url, client_id)) => {
                let (tx, chat, name) = (app.tx.clone(), app.id, name.to_string());
                app.info(format!("Signing in to {name}: a browser window opens."));
                tokio::spawn(async move {
                    let shown = tx.clone();
                    let show = move |address: &str| {
                        crate::admin::system_open(address);
                        let _ = shown.send(Msg::Info(format!("If no window opened, visit:\n{address}")));
                    };
                    let outcome = oauth::login(&settings::home(), &name, &url, client_id.as_deref(), show)
                        .await
                        .map(|()| format!("Signed in to {name}. /mcp reload to connect."));
                    let _ = tx.send(Msg::Note(chat, outcome));
                });
            }
            Err(e) => app.error(e),
        },
        ["logout", name] => match oauth::logout(&home, name) {
            Ok(()) => app.info(format!("Signed out of {name}.")),
            Err(e) => app.error(e),
        },
        ["reload"] => {
            let mut files = vec![home.join("mcp.json")];
            files.extend(crate::overrides::get().mcp_config.clone());
            match app.agent.as_mut() {
                Some(agent) => {
                    agent.reload_mcp(files);
                    app.info("The servers are started again at your next message.");
                }
                None => app.error("A turn is running: stop it first (Esc)."),
            }
        }
        [name] if !["edit", "add", "remove"].contains(name) => {
            let (tx, chat, name) = (app.tx.clone(), app.id, name.to_string());
            app.info(format!("Asking {name}…"));
            tokio::spawn(async move {
                let outcome = inspect_mcp(&settings::home().join("mcp.json"), &name).await.map(|tools| {
                    let lines: Vec<String> = tools
                        .iter()
                        .map(|(tool, about)| format!("  {tool} — {}", about.lines().next().unwrap_or_default()))
                        .collect();
                    format!("{name}: {} tool(s)\n{}", tools.len(), lines.join("\n"))
                });
                let _ = tx.send(Msg::Note(chat, outcome));
            });
        }
        _ => return false,
    }
    true
}

// ---- the viewer --------------------------------------------------------------------------

/// A file shown over the conversation.
pub(crate) struct Viewer {
    pub title: String,
    pub lines: Vec<String>,
    pub scroll: usize,
    /// A picture, drawn in place of the lines.
    pub picture: Option<std::sync::Arc<image::RgbaImage>>,
}

const VIEWABLE: u64 = 2_000_000;

/// The file as lines, or `None` when it is not text the viewer can show.
pub(crate) fn view(path: &Path) -> Option<Viewer> {
    if std::fs::metadata(path).ok()?.len() > VIEWABLE {
        return None;
    }
    let text = String::from_utf8(std::fs::read(path).ok()?).ok()?;
    if text.contains('\0') {
        return None;
    }
    let lines = text.lines().enumerate().map(|(n, l)| format!("{:>5}  {}", n + 1, l.replace('\t', "    "))).collect();
    Some(Viewer { title: path.display().to_string(), lines, scroll: 0, picture: None })
}

/// The files of a folder, folders first, for `/open` alone.
pub(crate) fn listing(folder: &Path) -> Vec<String> {
    let mut entries: Vec<(bool, String)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (!e.path().is_dir(), e.file_name().to_string_lossy().into_owned()))
        .filter(|(_, name)| !name.starts_with('.'))
        .collect();
    entries.sort();
    entries.into_iter().take(200).map(|(file, name)| if file { name } else { format!("{name}/") }).collect()
}

// ---- what runs on this machine -----------------------------------------------------------

/// Editors with a window open now.
pub(crate) fn running_editors() -> Vec<&'static str> {
    const KNOWN: [(&str, &str); 9] = [
        ("code", "VS Code"), ("cursor", "Cursor"), ("windsurf", "Windsurf"), ("zed", "Zed"), ("devenv", "Visual Studio"),
        ("idea64", "IntelliJ IDEA"), ("rider64", "Rider"), ("idea", "IntelliJ IDEA"), ("rider", "Rider"),
    ];
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    let mut found: Vec<&'static str> = system
        .processes()
        .values()
        .filter_map(|p| {
            let name = p.name().to_string_lossy().to_lowercase();
            let name = name.trim_end_matches(".exe").to_string();
            KNOWN.iter().find(|k| k.0 == name).map(|k| k.1)
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// Memory and threads of this process.
pub(crate) fn process_figures() -> String {
    let mut system = System::new();
    let Ok(pid) = sysinfo::get_current_pid() else { return "not available".into() };
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    match system.process(pid) {
        Some(p) => format!(
            "Process {pid}: {:.1} MB in memory, {:.1} MB virtual, running for {} s. Stabia is native: there is no managed heap to dump.",
            p.memory() as f64 / 1_048_576.0,
            p.virtual_memory() as f64 / 1_048_576.0,
            p.run_time()
        ),
        None => "not available".into(),
    }
}

/// One line of `logs/sessions.log`: a session opened, resumed, cleared, forked or closed.
/// Failing to write it stops nothing.
pub fn session_log(home: &std::path::Path, what: &str, session: &str, folder: &std::path::Path, model: &str) {
    use std::io::Write;
    let line = serde_json::json!({
        "at": chrono::Utc::now().to_rfc3339(), "what": what, "session": session, "dir": folder, "model": model,
    });
    let logs = home.join("logs");
    if std::fs::create_dir_all(&logs).is_ok() {
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(logs.join("sessions.log")) {
            let _ = writeln!(file, "{line}");
        }
    }
}

/// What a project puts in Stabia's hands once trusted, for the eye before `/trust yes`.
pub(crate) fn brought_by(root: &Path) -> String {
    let mut lines = Vec::new();
    let files: Vec<&str> = ["STABIA.md", "AGENTS.md", "CLAUDE.md"].into_iter().filter(|f| root.join(f).is_file()).collect();
    if !files.is_empty() {
        lines.push(format!("  instructions: {}", files.join(", ")));
    }
    for (what, folder) in [("skills", "skills"), ("commands", "commands"), ("agents", "agents")] {
        let names: Vec<String> = std::fs::read_dir(root.join(".stabia").join(folder))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path().file_stem().unwrap_or_default().to_string_lossy().into_owned())
            .collect();
        if !names.is_empty() {
            lines.push(format!("  {what}: {}", names.join(", ")));
        }
    }
    for (what, file) in [("hooks", "hooks.json"), ("MCP servers", "mcp.json")] {
        if root.join(".stabia").join(file).is_file() {
            lines.push(format!("  {what}: .stabia/{file}"));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_hook_runs_only_once_approved_as_it_is() {
        let base = std::env::temp_dir().join(format!("stabia-hooks-{}", std::process::id()));
        let (home, root) = (base.join("home"), base.join("project"));
        std::fs::create_dir_all(root.join(".stabia")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        add_hook(&home, "pretooluse", "shell_execute", "echo mine").unwrap();
        let text = r#"{"Stop": [{"command": "echo theirs"}]}"#;
        std::fs::write(root.join(".stabia/hooks.json"), text).unwrap();
        let (hooks, waiting) = hooks_for(&home, &root, true);
        assert!(waiting && !hooks.unwrap().listens("Stop"));

        let all = HashMap::from([(root.display().to_string(), fingerprint(text))]);
        std::fs::write(approvals(&home), serde_json::to_string(&all).unwrap()).unwrap();
        let (hooks, waiting) = hooks_for(&home, &root, true);
        let hooks = hooks.unwrap();
        assert!(!waiting && hooks.listens("Stop") && hooks.listens("PreToolUse"));
        // Not in a folder that is not trusted, and not after the file changed.
        assert!(hooks_for(&home, &root, false).1);
        std::fs::write(root.join(".stabia/hooks.json"), r#"{"Stop": [{"command": "echo changed"}]}"#).unwrap();
        assert!(hooks_for(&home, &root, true).1);
        remove_hook(&home, "PreToolUse", 1).unwrap();
        assert!(!Hooks::load(&home).unwrap().listens("PreToolUse"));
        let _ = std::fs::remove_dir_all(base);
    }
}
