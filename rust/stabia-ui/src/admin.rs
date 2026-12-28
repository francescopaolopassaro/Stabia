//! The housekeeping commands: providers, saved conversations, taking changes back, settings,
//! checks, and the small requests to the model that Kodinn CLI offers.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use stabia_core::llm::catalog::presets;
use stabia_core::llm::{ChatMessage, ChatRole};
use stabia_core::permissions::PermissionKind;

use crate::app::{App, Entry, Mode, Msg};
use crate::settings::{self, Settings};

const COLORS: &[&str] = &["yellow", "blue", "green", "red", "magenta", "cyan", "white"];
const CHANGELOG: &str = include_str!("../CHANGELOG.md");

/// The copy the published crate carries must be the project's own.
#[cfg(test)]
#[test]
fn the_crate_carries_the_current_changelog() {
    let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../CHANGELOG.md");
    if let Ok(text) = std::fs::read_to_string(project) {
        assert_eq!(text.replace('\r', ""), CHANGELOG.replace('\r', ""), "copy CHANGELOG.md into rust/stabia-ui");
    }
}

/// The command and its line; `false` when it is not one of these.
pub(crate) fn run(app: &mut App, command: &str, rest: &[&str], argument: &str) -> bool {
    match command {
        "/providers" => providers(app, rest),
        "/btw" => aside(app, argument),
        "/tag" => tag(app, argument),
        "/color" => color(app, argument),
        "/pr" => pull_request(app, argument),
        "/magicdocs" => magic_docs(app, argument),
        "/sessions" => sessions(app, rest),
        "/rewind" | "/revert" => rewind(app),
        "/next" => next(app),
        "/open" => open(app, argument),
        "/edit" => {
            let file = argument.trim().trim_start_matches('@').trim_matches('"');
            app.open_files((!file.is_empty()).then(|| std::path::Path::new(file)));
        }
        "/ide" => ide(app, rest),
        "/config" | "/setup" | "/settings" if rest.first() == Some(&"files") => config(app),
        "/config" | "/setup" | "/settings" => app.open_config(),
        "/keybindings" => app.info(KEYS),
        "/terminal-setup" => app.info(
            "Nothing to set up: Stabia reads Alt+Enter and Ctrl+J for a new line, and the mouse where the \
             terminal offers it (/mouse off to select text freely).",
        ),
        "/doctor" => doctor(app),
        "/add-dir" => add_dir(app, argument),
        "/sandbox" => sandbox(app, rest),
        "/theme" => match rest.first() {
            Some(name) if crate::theme::THEMES.contains(name) => {
                let name = name.to_string();
                change(app, &settings::home(), |s| s.theme = Some(name.clone()), format!("Theme {name}."));
            }
            _ => app.info(format!("/theme {}", crate::theme::THEMES.join(" | "))),
        },
        "/vim" => {
            let on = match rest.first() {
                Some(&"on") => true,
                Some(&"off") => false,
                _ => app.settings.vim != Some(true),
            };
            app.vim.normal = false;
            let said = if on { "Vim mode on: Esc for normal mode." } else { "Vim mode off." };
            change(app, &settings::home(), |s| s.vim = Some(on), said.into());
        }
        "/allow" => allow(app, rest, argument),
        "/env" => environment(app, argument),
        "/release-notes" => app.info(CHANGELOG.trim()),
        "/feedback" => app.info(
            "Report a problem or an idea at https://github.com/francescopaolopassaro/Stabia/issues — /export \
             saves the conversation to attach, after you have read it.",
        ),
        "/output-style" => output_style(app, argument),
        "/branch" => branch(app),
        "/statusline" => status_line(app, argument),
        "/reviewer" => reviewer(app, argument),
        "/advisor" => advisor(app, argument),
        "/schedule" => schedule(app, rest),
        "/a365" => app.info(stabia_core::a365::settings().describe()),
        "/cd" => change_folder(app, argument),
        "/autocompact" => auto_compact(app, rest),
        "/background" => {
            if argument.is_empty() {
                crate::work::tasks(app, &[]);
            } else {
                app.start_background("general", argument);
            }
        }
        "/heapdump" => app.info(crate::parity::process_figures()),
        "/upgrade" => crate::commands::run(app, "/update"),
        "/workflows" => workflows(app),
        _ => return false,
    }
    true
}

const KEYS: &str = "\
Keys cannot be changed yet. They are:
  Enter send · Alt+Enter or Ctrl+J new line · Ctrl+U empty the line · Up/Down history
  PageUp/PageDown scroll · Shift+Tab next mode · Esc stop the turn · Ctrl+C twice to quit
  F1 help · F2 next dock · F3 agent · F4 permissions · F5 panel · F6 next tab · F7 tasks
  F8 models · F9 new tab · F10 mode · F12 export · Shift+F8 privacy · Shift+F9 compression";

fn providers(app: &mut App, rest: &[&str]) {
    let home = settings::home();
    match rest {
        [] | ["list"] => {
            let saved = crate::commands::list_providers_text().unwrap_or_else(|e| e);
            let known: Vec<&str> = presets().iter().map(|p| p.id).collect();
            app.info(format!(
                "{saved}\nPresets: {}\n/providers add NAME KIND BASE_URL MODEL · default|test|remove NAME · key NAME",
                known.join(", ")
            ));
        }
        ["add", name, kind, url, model] => {
            let new = crate::commands::NewProvider {
                name: name.to_string(),
                kind: kind.to_string(),
                model: model.to_string(),
                base_url: url.to_string(),
                api_key: None,
                default: false,
            };
            match crate::commands::add_provider(new) {
                Ok(said) => {
                    reload(app);
                    app.info(format!("{said} Paste its key now (it is not shown), or press Enter for none."));
                    app.mode = Mode::Key(name.to_string());
                }
                Err(e) => app.error(e),
            }
        }
        ["key", name] if app.settings.providers.contains_key(*name) => {
            app.info(format!("Paste the key for {name} (it is not shown), or press Enter to leave it."));
            app.mode = Mode::Key(name.to_string());
        }
        ["default", name] => {
            if !app.settings.providers.contains_key(*name) && !presets().iter().any(|p| p.id == *name) {
                return app.error(format!("No provider '{name}'."));
            }
            change(app, &home, |s| s.default_provider = Some(name.to_string()), format!("Default provider: {name}."));
        }
        ["remove", name] => {
            if !app.settings.providers.contains_key(*name) {
                return app.error(format!("No saved provider '{name}'."));
            }
            change(
                app,
                &home,
                |s| {
                    s.providers.remove(*name);
                    if s.default_provider.as_deref() == Some(*name) {
                        s.default_provider = None;
                    }
                },
                format!("Removed {name} and its key."),
            );
        }
        ["test", name] => {
            let (tx, name) = (app.tx.clone(), name.to_string());
            app.info(format!("Asking {name}…"));
            tokio::spawn(async move {
                let message = match crate::commands::test_provider(&name).await {
                    Ok(said) => Msg::Info(said),
                    Err(e) => Msg::Error(e),
                };
                let _ = tx.send(message);
            });
        }
        _ => app.error("/providers [list | add NAME KIND BASE_URL MODEL | key|default|test|remove NAME]"),
    }
}

fn reload(app: &mut App) {
    if let Ok(saved) = Settings::load(&settings::home()) {
        app.settings = saved;
    }
}

pub(crate) fn change(app: &mut App, home: &Path, edit: impl FnOnce(&mut Settings), said: String) {
    let done = Settings::load(home).and_then(|mut saved| {
        edit(&mut saved);
        saved.save(home)?;
        Ok(saved)
    });
    match done {
        Ok(saved) => {
            app.settings = saved;
            app.info(said);
            crate::parity::fire(app, "ConfigChange", Some("user_settings"), serde_json::json!({"source": "user_settings"}));
        }
        Err(e) => app.error(format!("not saved: {e}")),
    }
}

/// A question about the conversation that leaves no trace in it.
fn aside(app: &mut App, question: &str) {
    if question.is_empty() {
        return app.error("/btw QUESTION");
    }
    // The transcript as text: the model's own context is busy while a turn runs.
    let mut about = String::new();
    for entry in &app.entries {
        match entry {
            Entry::User(t) => about.push_str(&format!("User: {t}\n")),
            Entry::Assistant(t) => about.push_str(&format!("Assistant: {t}\n")),
            Entry::Tool { title, .. } => about.push_str(&format!("(ran {title})\n")),
            _ => {}
        }
    }
    let skip = about.chars().count().saturating_sub(12_000);
    let about: String = about.chars().skip(skip).collect();
    let ask = [
        ChatMessage::system("Answer the side question about the conversation below, briefly. You cannot act."),
        ChatMessage::user(format!("Conversation so far:\n{about}\nSide question: {question}")),
    ];
    app.info(format!("btw: {question}"));
    let (provider, tx) = (app.aside.clone(), app.tx.clone());
    tokio::spawn(async move {
        let message = match provider.chat(&ask, &[], Default::default()).await {
            Ok(answer) => Msg::Info(format!("btw → {}", answer.text.trim())),
            Err(e) => Msg::Error(format!("btw failed: {e}")),
        };
        let _ = tx.send(message);
    });
}

fn tag(app: &mut App, label: &str) {
    match label {
        "" => app.info(if app.label.is_empty() {
            "/tag LABEL · /tag clear".to_string()
        } else {
            format!("Label: {}", app.label)
        }),
        "clear" => {
            app.title = app.title.trim_start_matches(&format!("[{}] ", app.label)).to_string();
            app.label.clear();
            app.save_front();
            app.info("Label removed.");
        }
        _ => {
            let plain = app.title.trim_start_matches(&format!("[{}] ", app.label)).to_string();
            app.label = label.chars().take(20).collect();
            app.title = format!("[{}] {plain}", app.label);
            app.save_front();
            app.info(format!("Labelled [{}].", app.label));
        }
    }
}

fn color(app: &mut App, name: &str) {
    let name = name.to_lowercase();
    if name == "clear" {
        app.color = None;
        return app.info("Colour removed.");
    }
    match COLORS.iter().position(|c| *c == name) {
        Some(at) => {
            app.color = Some(at);
            app.info(format!("This tab is {name}."));
        }
        None => app.error(format!("/color {} | clear", COLORS.join(" | "))),
    }
}

fn pull_request(app: &mut App, base: &str) {
    let target = if base.is_empty() { "the repository's default branch".to_string() } else { format!("'{base}'") };
    let briefing = format!(
        "Open a pull request for the current branch against {target}. Steps: (1) git status and git log/diff \
         against the base, to understand the change; if there are uncommitted changes, tell me and stop — do not \
         commit for me. (2) Write a short title and a description (what changed, why, how it was tested). (3) Push \
         the branch if it is not on the remote, then run `gh pr create --title ... --body ...`. If `gh` is missing \
         or not logged in, say so and give me the title and description to paste. Report the pull request URL."
    );
    app.ask_agent(briefing, format!("/pr {base}").trim_end().to_string());
}

/// The markdown files whose first line declares them living documents.
fn living_documents(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type();
        if kind.as_ref().is_ok_and(|k| k.is_dir()) {
            if depth < 4 && !name.starts_with('.') && !matches!(name.as_str(), "node_modules" | "target" | "bin" | "obj") {
                living_documents(&path, depth + 1, found);
            }
        } else if name.ends_with(".md")
            && std::fs::read_to_string(&path).is_ok_and(|t| t.trim_start_matches('\u{feff}').starts_with("# MAGIC DOC:"))
        {
            found.push(path);
        }
    }
}

fn magic_docs(app: &mut App, argument: &str) {
    let mut found = Vec::new();
    living_documents(&app.root, 0, &mut found);
    let names: Vec<String> = found.iter().map(|p| p.strip_prefix(&app.root).unwrap_or(p).display().to_string()).collect();
    if names.is_empty() {
        return app.info("No living document: a markdown file starting with '# MAGIC DOC: title' is one.");
    }
    if argument != "update" {
        return app.info(format!("Living documents:\n  {}\n/magicdocs update refreshes them.", names.join("\n  ")));
    }
    app.ask_agent(
        format!(
            "Bring these living documents up to date with the code as it is now: {}. Keep each one's first line \
             and purpose, change only what is wrong or missing, and be brief.",
            names.join(", ")
        ),
        "/magicdocs update".into(),
    );
}

fn sessions(app: &mut App, rest: &[&str]) {
    match rest {
        [] => crate::commands::run(app, "/resume"),
        ["new"] => crate::commands::run(app, "/tab"),
        ["new", folder] => change_folder(app, folder),
        ["resume", which] | [which] if which.parse::<usize>().is_ok() => crate::commands::run(app, &format!("/resume {which}")),
        ["all"] => match app.sessions.as_ref().map(|s| s.all()) {
            Some(Ok(all)) if !all.is_empty() => {
                let lines: Vec<String> = all
                    .iter()
                    .take(30)
                    .enumerate()
                    .map(|(i, (folder, s))| format!("  {:>2}. {}  {}  ({folder})", i + 1, s.when, s.title))
                    .collect();
                app.info(format!("{}\n/sessions open N · /sessions export N FILE", lines.join("\n")));
            }
            Some(Err(e)) => app.error(e),
            _ => app.info("No saved conversation."),
        },
        ["delete", which] => {
            let done = app.sessions.as_ref().ok_or_else(|| "Sessions are not available.".to_string()).and_then(|store| {
                let found = store.list(&app.root)?;
                let at = which.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
                let session = at.and_then(|n| found.get(n)).ok_or("no such number: /sessions lists them")?;
                store.delete(&session.id)?;
                Ok((session.id.clone(), session.title.clone()))
            });
            match done {
                Ok((id, title)) => {
                    // An open tab must not bring it back at its next save as if nothing happened.
                    for chat in app.chats.iter_mut().filter(|c| c.session.as_deref() == Some(id.as_str())) {
                        chat.session = None;
                    }
                    app.info(format!("Deleted: {title}"));
                }
                Err(e) => app.error(e),
            }
        }
        // A number of `/sessions all`: taken up in its own folder, or written out from here.
        ["open", which] => match nth_of_all(app, which) {
            Ok((folder, id, _)) => {
                change_folder(app, &folder);
                if app.root == Path::new(&folder) {
                    app.resume(&id);
                }
            }
            Err(e) => app.error(e),
        },
        ["export", which, file] => match export_saved(app, which, file) {
            Ok(path) => app.info(format!("Exported to {}", path.display())),
            Err(e) => app.error(e),
        },
        ["export"] | ["export", _] => crate::commands::run(app, &format!("/export {}", rest.get(1).unwrap_or(&""))),
        _ => app.error("/sessions [new [FOLDER] | resume N | all | open N | delete N | export [N] [FILE]]"),
    }
}

/// The `which`th of `/sessions all`, as `(folder, id, title)`.
fn nth_of_all(app: &App, which: &str) -> Result<(String, String, String), String> {
    let store = app.sessions.as_ref().ok_or("Sessions are not available.")?;
    let all = store.all()?;
    let at = which.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
    let (folder, session) = at.and_then(|n| all.get(n)).ok_or("no such number: /sessions all lists them")?;
    Ok((folder.clone(), session.id.clone(), session.title.clone()))
}

/// Writes a saved conversation as markdown, never over a file.
fn export_saved(app: &App, which: &str, file: &str) -> Result<PathBuf, String> {
    let (_, id, title) = nth_of_all(app, which)?;
    let (_, messages) = app.sessions.as_ref().ok_or("Sessions are not available.")?.load(&id)?;
    let mut text = format!("# {title}\n");
    for entry in crate::app::entries_of(&messages) {
        match entry {
            Entry::User(t) => text.push_str(&format!("\n## You\n\n{t}\n")),
            Entry::Assistant(t) => text.push_str(&format!("\n## Stabia\n\n{t}\n")),
            Entry::Tool { title, output, .. } => text.push_str(&format!("\n**{title}**\n\n````\n{output}\n````\n")),
            _ => {}
        }
    }
    let path = app.root.join(file);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()))
        .map_err(|e| format!("could not export to {}: {e}", path.display()))?;
    Ok(path)
}

fn rewind(app: &mut App) {
    if app.agent.is_none() {
        return app.error("A turn is running: stop it first (Esc).");
    }
    match app.checkpoints.revert() {
        Ok(done) => {
            let said = done.join("\n  ");
            if let Some(agent) = app.agent.as_mut() {
                agent.note(format!("I took back the file changes of your last turn that made any:\n  {said}"));
            }
            app.info(format!("Taken back:\n  {said}\nWhat the shell changed is not covered."));
        }
        Err(e) => app.info(format!("Nothing to rewind: {e}.")),
    }
}

/// Sends what a turn most likely wants next: to verify a change, or to look into a failure.
fn next(app: &mut App) {
    let from = app.entries.iter().rposition(|e| matches!(e, Entry::User(_))).unwrap_or(0);
    let tools: Vec<(&str, Option<bool>)> = app.entries[from..]
        .iter()
        .filter_map(|e| match e {
            Entry::Tool { name, ok, .. } => Some((name.as_str(), *ok)),
            _ => None,
        })
        .collect();
    let changed = tools.iter().any(|(n, _)| matches!(*n, "file_write" | "file_replace" | "delete_file" | "rename_file"));
    let suggestion = if tools.iter().any(|(_, ok)| *ok == Some(false)) {
        "Look into why that step failed and fix it."
    } else if changed {
        "Run the tests and check that the change works."
    } else {
        return app.info("No suggestion right now.");
    };
    app.ask_agent(suggestion.into(), suggestion.into());
}

/// Hands a path to the system to open. Programs are refused: opening one would run it.
fn open(app: &mut App, argument: &str) {
    if argument.is_empty() {
        let names = crate::parity::listing(&app.root);
        return app.info(format!("{}\n/open PATH shows a file here · /open . opens the folder", names.join("  ")));
    }
    let path = app.root.join(argument);
    if path.is_file() {
        if let Some(viewer) = crate::picture::view(&path).or_else(|| crate::parity::view(&path)) {
            app.viewer = Some(viewer);
            return;
        }
    }
    let runs = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["exe", "bat", "cmd", "com", "ps1", "vbs", "js", "wsf", "msi", "scr", "lnk", "sh", "jar", "reg", "hta"]
            .contains(&e.to_lowercase().as_str())
    });
    if !path.exists() {
        return app.error(format!("Nothing there: {}", path.display()));
    }
    if runs {
        return app.error("That would run a program: use /shell for it.");
    }
    match system_open(&path) {
        true => app.info(format!("Opened {}", path.display())),
        false => app.error("The system could not open it."),
    }
}

/// Hands a path or an address to the system.
pub(crate) fn system_open(what: impl AsRef<std::ffi::OsStr>) -> bool {
    let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    // A test must never open windows.
    cfg!(test)
        || Command::new(opener).arg(what).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok()
}

/// The editors with a command line, as found on PATH.
fn editors() -> Vec<(&'static str, PathBuf)> {
    let folders: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    ["code", "cursor", "windsurf", "zed", "idea", "rider"]
        .into_iter()
        .filter_map(|name| {
            let names = if cfg!(windows) { vec![format!("{name}.cmd"), format!("{name}.exe")] } else { vec![name.to_string()] };
            folders.iter().flat_map(|f| names.iter().map(move |n| f.join(n))).find(|p| p.is_file()).map(|p| (name, p))
        })
        .collect()
}

fn ide(app: &mut App, rest: &[&str]) {
    let found = editors();
    match rest {
        ["open", target] => {
            let Some((name, program)) = found.first() else {
                return app.error("No editor with a command line was found on PATH.");
            };
            let (file, line) = match target.rsplit_once(':') {
                Some((file, line)) if line.parse::<u32>().is_ok() => (file, Some(line)),
                _ => (*target, None),
            };
            let path = app.root.join(file);
            if !path.is_file() {
                return app.error(format!("No such file: {}", path.display()));
            }
            let mut command = Command::new(program);
            match line {
                Some(line) if matches!(*name, "code" | "cursor" | "windsurf") => {
                    command.arg("-g").arg(format!("{}:{line}", path.display()));
                }
                Some(line) if *name == "zed" => {
                    command.arg(format!("{}:{line}", path.display()));
                }
                Some(line) => {
                    command.args(["--line", line]).arg(&path);
                }
                None => {
                    command.arg(&path);
                }
            }
            match command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                Ok(_) => app.info(format!("Opened in {name}.")),
                Err(e) => app.error(format!("{name}: {e}")),
            }
        }
        _ => {
            let names: Vec<&str> = found.iter().map(|f| f.0).collect();
            let list = |all: &[&str]| if all.is_empty() { "none".to_string() } else { all.join(", ") };
            app.info(format!(
                "Running now: {}. On PATH: {}. /ide open FILE[:LINE]",
                list(&crate::parity::running_editors()),
                list(&names)
            ));
        }
    }
}

fn config(app: &mut App) {
    let home = settings::home();
    let files = ["config.json", "mcp.json", "hooks.json", "skills", "agents", "commands", "output-styles", "memory"];
    let mut text = format!("Settings are in {}\n", home.display());
    for file in files {
        let there = if home.join(file).exists() { "✓" } else { "·" };
        text.push_str(&format!("  {there} {file}\n"));
    }
    text.push_str(&format!(
        "Default provider {} · automatic update {} · /providers, /mode, /think, /privacy, /squeeze, /trust",
        app.default_provider(),
        if app.settings.auto_update() { "on" } else { "off" }
    ));
    app.info(text);
}

fn doctor(app: &mut App) {
    let mut lines = Vec::new();
    let mut check = |ok: bool, name: &str, why: String| {
        lines.push(format!("  {} {name}{}", if ok { "✓" } else { "✗" }, if why.is_empty() { why } else { format!(" — {why}") }));
    };
    let version = |program: &str| {
        Command::new(program)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or_default().to_string())
    };
    for program in ["git", "gh"] {
        let found = version(program);
        check(found.is_some(), program, found.unwrap_or_else(|| "not found on PATH".into()));
    }
    let settings = Settings::load(&settings::home());
    check(settings.is_ok(), "config.json", settings.as_ref().err().cloned().unwrap_or_default());
    if let Ok(settings) = &settings {
        for (name, provider) in &settings.providers {
            let opened = provider.config(name);
            check(opened.is_ok(), &format!("key of {name}"), opened.err().unwrap_or_default());
        }
    }
    check(app.sessions.is_some(), "saved conversations", String::new());
    let lock = app.root.join(".git").join("index.lock");
    let stale = lock.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 600));
    check(!stale, "git index", if stale { format!("{} is older than 10 minutes: delete it if no git is running", lock.display()) } else { String::new() });
    check(app.root.is_dir(), "folder", app.root.display().to_string());
    check(true, "model", format!("{} ({})", app.model, app.provider_name));
    let models = std::fs::read_dir(settings::home().join("models"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "gguf"))
        .count();
    check(true, "local engine", format!("DesireeIA built in, {models} model(s) downloaded"));
    let mut browsers: Vec<&str> = stabia_core::browser::cdp::installed().iter().map(|b| b.0).collect();
    browsers.extend(stabia_core::browser::bidi::firefox().map(|_| "firefox"));
    check(!browsers.is_empty(), "browser tool", if browsers.is_empty() { "none installed".into() } else { browsers.join(", ") });
    let routes = app.router.providers(None).len();
    check(routes > 0, "Free Router catalog", format!("{routes} providers"));
    check(app.shield.enabled(), "PrivacyGuard", if app.shield.enabled() { String::new() } else { "off".into() });
    app.info(format!("Stabia {} on {}\n{}\n/providers test NAME tries one for real.", env!("CARGO_PKG_VERSION"), std::env::consts::OS, lines.join("\n")));
}

fn add_dir(app: &mut App, folder: &str) {
    if folder.is_empty() {
        return app.error("/add-dir FOLDER");
    }
    if !app.root.join(folder).is_dir() {
        return app.error(format!("No such folder: {folder}"));
    }
    match app.policy.grant_rule(PermissionKind::FileRead, folder) {
        Ok(rule) => app.info(format!("The agent may now read under {rule} without asking.")),
        Err(e) => app.error(e),
    }
}

fn allow(app: &mut App, rest: &[&str], argument: &str) {
    let kind = match rest.first() {
        Some(&"read") => PermissionKind::FileRead,
        Some(&"write") => PermissionKind::FileWrite,
        Some(&"shell") => PermissionKind::Shell,
        Some(&"http") => PermissionKind::Http,
        Some(&"tool") => PermissionKind::Tool,
        _ => return app.error("/allow read|write|shell|http|tool WHAT"),
    };
    let what = argument.split_once(char::is_whitespace).map_or("", |p| p.1);
    match app.policy.grant_rule(kind, what) {
        Ok(rule) => app.info(format!("Allowed from now on here: {rule}")),
        Err(e) => app.error(e),
    }
}

/// The variables of the environment, secrets hidden.
fn environment(app: &mut App, filter: &str) {
    let filter = filter.to_uppercase();
    let mut lines: Vec<String> = std::env::vars()
        .filter(|(name, _)| filter.is_empty() || name.to_uppercase().contains(&filter))
        .map(|(name, value)| {
            let upper = name.to_uppercase();
            let secret = ["KEY", "TOKEN", "SECRET", "PASS", "PWD", "CRED", "AUTH", "COOKIE", "CONNECTION"]
                .iter()
                .any(|w| upper.contains(w));
            let value: String = if secret {
                "••••••".into()
            } else {
                // A value can carry a credential whatever its name is.
                app.shield.mask(&value).chars().take(100).collect()
            };
            format!("  {name}={value}")
        })
        .collect();
    lines.sort();
    let hidden = lines.len().saturating_sub(60);
    lines.truncate(60);
    if hidden > 0 {
        lines.push(format!("  … {hidden} more: /env NAME narrows them"));
    }
    app.info(if lines.is_empty() { "No variable matches.".to_string() } else { lines.join("\n") });
}

pub(crate) struct Style {
    pub name: String,
    description: String,
    pub prompt: String,
}

pub(crate) fn styles(folders: &[PathBuf]) -> Vec<Style> {
    let insight = "\nBefore and after writing code, give brief educational notes on the implementation choices.";
    let built = |name: &str, description: &str, prompt: String| Style { name: name.into(), description: description.into(), prompt };
    let mut styles = vec![
        built("default", "the usual concise, task-focused answers", String::new()),
        built("explanatory", "explains choices and codebase patterns as it works", format!("Be clear and educational while staying on the task: explain why, not only what.{insight}")),
        built("learning", "asks you to write small meaningful pieces yourself", format!("Help the user learn by doing. For a change with a design decision of 2-10 lines, set up the surrounding code, leave a clearly marked TODO(human) spot and ask the user to write it, explaining the trade-offs; then review it. Do routine code yourself.{insight}")),
        built("concise", "the shortest answers that are still complete", "Answer in as few words as possible: no preamble, no recap, no closing offers. Code and facts only.".into()),
    ];
    for custom in crate::extra::custom_commands(folders) {
        if !styles.iter().any(|s| s.name == custom.name) {
            styles.push(built(&custom.name, &custom.description, custom.body));
        }
    }
    styles
}

fn output_style(app: &mut App, name: &str) {
    let all = styles(&[settings::home().join("output-styles")]);
    let current = app.settings.output_style.clone().unwrap_or_else(|| "default".into());
    if name.is_empty() {
        let lines: Vec<String> = all
            .iter()
            .map(|s| format!("  {} {} — {}", if s.name == current { "▸" } else { " " }, s.name, s.description))
            .collect();
        return app.info(format!("{}\n/output-style NAME", lines.join("\n")));
    }
    match all.iter().find(|s| s.name.eq_ignore_ascii_case(name)) {
        Some(style) => {
            let chosen = (style.name != "default").then(|| style.name.clone());
            let said = format!("Output style: {}. It applies to new tabs and after /clear.", style.name);
            change(app, &settings::home(), |s| s.output_style = chosen, said);
        }
        None => app.error(format!("No style '{name}'.")),
    }
}

/// Carries this conversation on in a second tab.
fn branch(app: &mut App) {
    let Some(agent) = &app.agent else {
        return app.error("A turn is running: stop it first (Esc).");
    };
    let messages: Vec<ChatMessage> = agent.messages().iter().filter(|m| m.role != ChatRole::System).cloned().collect();
    let (provider, model, title) = (app.provider_id.clone(), app.model.clone(), app.title.clone());
    if let Err(e) = app.new_tab(&provider, Some(&model)) {
        return app.error(e);
    }
    let entries = crate::app::entries_of(&messages);
    if let Some(agent) = app.agent.as_mut() {
        agent.restore(messages);
    }
    app.entries = entries;
    app.title = if title.is_empty() { "branch".into() } else { format!("{title} (branch)") };
    app.info("Branched: the first tab keeps the conversation as it was.");
}

fn sandbox(app: &mut App, rest: &[&str]) {
    use stabia_core::tools::sandbox;
    let mut settings = sandbox::load();
    // The copies of the project the agents made.
    let copies = stabia_core::agents::copies::Copies::new(&settings::home());
    match rest {
        ["list"] => {
            let lines: Vec<String> = copies.list().iter().map(|c| format!("  {} · {} · {}", c.name, c.purpose, c.work.display())).collect();
            let list = if lines.is_empty() { "No sandbox copy.".to_string() } else { lines.join("\n") };
            return app.info(format!("{list}\n/sandbox create NAME · open NAME · diff NAME · apply NAME [--removals] · close NAME"));
        }
        ["create", name] => {
            return match copies.create(name, &app.root, "") {
                Ok(c) => app.info(format!("Copied into {}. /sandbox open {}", c.work.display(), c.name)),
                Err(e) => app.error(e),
            }
        }
        ["open", name] => {
            return match copies.get(name) {
                Some(copy) => change_folder(app, &copy.work.display().to_string()),
                None => app.error(format!("No sandbox '{name}'.")),
            }
        }
        ["diff", name] => {
            return match copies.diff(name) {
                Ok(d) if d.is_empty() => app.info("No differences from the project."),
                Ok(d) => app.info(d.iter().take(200).map(|(c, f)| format!("  {c:?} {}", f.display())).collect::<Vec<_>>().join("\n")),
                Err(e) => app.error(e),
            }
        }
        ["apply", name, rest @ ..] => {
            return match copies.apply(name, &[], rest.contains(&"--removals")) {
                Ok((copied, removed)) => app.info(format!("{copied} file(s) copied into the project, {removed} removed.")),
                Err(e) => app.error(e),
            }
        }
        ["close", name] => {
            return match copies.close(name) {
                Ok(()) => app.info(format!("Sandbox '{name}' deleted.")),
                Err(e) => app.error(e),
            }
        }
        [] | ["edit"] => {
            let state = match (settings.enabled, sandbox::engine()) {
                (true, Some(_)) => "on: the model's commands run contained",
                (true, None) => "on, but bubblewrap is not available: commands run NOT contained",
                (false, _) => "off",
            };
            return app.info(format!(
                "Sandbox {state}. Network {}.\nWritable: the project, /tmp, the package caches{}.\nHidden: the usual credential folders{}.\n\
                 /sandbox on | off | network on|off | auto on|off (no questions for contained commands) | review · more folders in ~/.stabia/sandbox.json.\n{}",
                if cfg!(windows) {
                    "Windows: integrity levels. Commands run in PowerShell. The network is not restricted, and with `network off` nothing runs. Files a \
                     contained command creates are low integrity; /sandbox off gives the folders back."
                } else {
                    "Linux: bubblewrap."
                },
                if settings.network { "open" } else { "closed" },
                settings.writable.iter().map(|w| format!(", {w}")).collect::<String>(),
                settings.hidden.iter().map(|h| format!(", {h}")).collect::<String>(),
            ));
        }
        ["on"] => settings.enabled = true,
        ["off"] => {
            settings.enabled = false;
            sandbox::restore().into_iter().for_each(|problem| app.error(problem));
        }
        ["network", "on"] => settings.network = true,
        ["network", "off"] => settings.network = false,
        ["auto", "on"] => settings.auto_allow = true,
        ["auto", "off"] => settings.auto_allow = false,
        ["review"] => {
            sandbox::reviewed();
            return app.info("Reviewed: contained commands may run without asking again (when /sandbox auto is on).");
        }
        _ => return app.error("/sandbox [on | off | network on|off | auto on|off | review | list | create | open | diff | apply | close]"),
    }
    match sandbox::save(&settings) {
        Ok(()) if settings.enabled && sandbox::engine().is_none() => {
            app.error("Saved, but nothing can contain commands here: they are NOT contained.")
        }
        Ok(()) => app.info("Sandbox saved: it holds from the next command."),
        Err(e) => app.error(e),
    }
}

/// The tasks that run with Stabia closed, in this folder.
fn schedule(app: &mut App, rest: &[&str]) {
    use stabia_core::schedules;
    const HOW: &str = "/schedule · add MIN HOUR DAY MONTH WEEKDAY TASK · remove ID. It runs also with Stabia closed.";
    let home = settings::home();
    match rest {
        [] | ["list"] => app.info(format!("{}\n{HOW}", schedules::list(&home))),
        ["add", minute, hour, day, month, week, task @ ..] if !task.is_empty() => {
            let cron = [*minute, *hour, *day, *month, *week].join(" ");
            let added = schedules::add(&home, &cron, &task.join(" "), &app.root, "").and_then(|id| {
                schedules::install(&home, true).map(|()| id).map_err(|e| {
                    let _ = schedules::remove(&home, id);
                    format!("the system's scheduler refused: {e}")
                })
            });
            match added {
                Ok(id) => app.info(format!("Schedule {id} added. Answers go to logs/schedules; what needs a permission is refused.")),
                Err(e) => app.error(e),
            }
        }
        ["remove", id] => {
            let removed = id.parse().map_err(|_| HOW.to_string()).and_then(|id| schedules::remove(&home, id));
            match removed.and_then(|left| if left { Ok(()) } else { schedules::install(&home, false) }) {
                Ok(()) => app.info("Removed."),
                Err(e) => app.error(e),
            }
        }
        _ => app.error(HOW),
    }
}

fn reviewer(app: &mut App, name: &str) {
    match name {
        "" => app.info(format!(
            "Reviewer: {}\nIn auto mode this model looks at each command, write and request and can refuse it; it never asks.\n\
             /reviewer PROVIDER · /reviewer off",
            app.settings.reviewer.as_deref().unwrap_or("off")
        )),
        "off" => change(app, &settings::home(), |s| s.reviewer = None, "Reviewer off. It applies to new tabs and after /clear.".into()),
        _ => {
            if let Err(e) = crate::app::model_config(name, None, None, &app.settings) {
                return app.error(e);
            }
            let chosen = name.to_string();
            let said = format!("{chosen} reviews auto mode in new tabs and after /clear.");
            change(app, &settings::home(), |s| s.reviewer = Some(chosen), said);
        }
    }
}

fn advisor(app: &mut App, argument: &str) {
    const HOW: &str = "/advisor PROVIDER · off · security PROVIDER|off · files PART,PART|off · plan|done|errors on|off";
    let current = app.settings.advisor.clone();
    let words: Vec<&str> = argument.split_whitespace().collect();
    let known = |app: &App, name: &str| crate::app::model_config(name, None, None, &app.settings).map(drop);
    let mut next = current.clone().unwrap_or_default();
    let on = |word: &str| word == "on";
    match (words.as_slice(), current.is_some()) {
        ([], _) => {
            let said = match current {
                Some(a) => format!(
                    "Advisor: {} · plan {} · done {} · errors {} · critical files: {}{}",
                    a.provider,
                    if a.before_plan { "on" } else { "off" },
                    if a.before_done { "on" } else { "off" },
                    if a.same_error { "on" } else { "off" },
                    if a.critical.is_empty() { "none".into() } else { a.critical.join(", ") },
                    a.security.map(|s| format!(" · security: {s}")).unwrap_or_default(),
                ),
                None => "Advisor: off".into(),
            };
            return app.info(format!("{said}\nA second model that comments on the work; it never refuses anything.\n{HOW}"));
        }
        (["off"], _) => {
            return change(app, &settings::home(), |s| s.advisor = None, "Advisor off. It applies to new tabs and after /clear.".into());
        }
        (["security", "off"], true) => next.security = None,
        (["security", name], true) => match known(app, name) {
            Ok(()) => next.security = Some(name.to_string()),
            Err(e) => return app.error(e),
        },
        (["files", "off"], true) => next.critical.clear(),
        (["files", parts @ ..], true) if !parts.is_empty() => {
            next.critical = parts.join(",").split(',').filter(|p| !p.is_empty()).map(str::to_string).collect();
        }
        (["plan", word @ ("on" | "off")], true) => next.before_plan = on(word),
        (["done", word @ ("on" | "off")], true) => next.before_done = on(word),
        (["errors", word @ ("on" | "off")], true) => next.same_error = on(word),
        ([name], _) => match known(app, name) {
            Ok(()) => next.provider = name.to_string(),
            Err(e) => return app.error(e),
        },
        _ => return app.error(format!("{HOW} (choose a provider first)")),
    }
    let said = format!("Advisor {}: it applies to new tabs and after /clear.", next.provider);
    change(app, &settings::home(), |s| s.advisor = Some(next), said);
}

fn status_line(app: &mut App, template: &str) {
    match template {
        "" => app.info(format!(
            "Status line: {}\n/statusline TEXT with {{model}} {{provider}} {{folder}} {{branch}} {{tokens}} {{speed}} · /statusline !COMMAND (its first line, every 5 s) · /statusline default",
            app.settings.status_line.as_deref().unwrap_or("default")
        )),
        "default" => change(app, &settings::home(), |s| s.status_line = None, "Status line restored.".into()),
        _ => {
            let text = template.to_string();
            change(app, &settings::home(), |s| s.status_line = Some(text), "Status line set.".into());
        }
    }
}

fn change_folder(app: &mut App, folder: &str) {
    if folder.is_empty() {
        return app.info(format!("Folder: {}", app.root.display()));
    }
    if app.chats.iter().any(|c| c.cancel.is_some() || c.jobs.running() > 0) {
        return app.error("Stop the running turns and background agents first.");
    }
    let target = app.root.join(folder);
    let found = target.canonicalize().map(|p| {
        // Windows' verbatim form is not what rules and sessions are keyed on.
        let text = p.display().to_string();
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    });
    match found {
        Ok(path) if path.is_dir() => {
            let before = std::mem::replace(&mut app.root, path);
            let provider = app.provider_id.clone();
            match app.new_tab(&provider, None) {
                Ok(()) => {
                    let fields = serde_json::json!({"old_cwd": before, "new_cwd": app.root});
                    crate::parity::fire(app, "CwdChanged", None, fields);
                    app.info(format!("Now working in {}, in a new tab. The others keep their folder.", app.root.display()));
                }
                Err(e) => {
                    app.root = before;
                    app.error(e);
                }
            }
        }
        _ => app.error(format!("No such folder: {folder}")),
    }
}

fn auto_compact(app: &mut App, rest: &[&str]) {
    let at = match rest {
        [] => None,
        ["off"] => Some(None),
        ["on"] => Some(Some(0.8)),
        [percent] => match percent.trim_end_matches('%').parse::<u32>() {
            Ok(p @ 30..=95) => Some(Some(f64::from(p) / 100.0)),
            _ => return app.error("/autocompact on | off | 30-95"),
        },
        _ => return app.error("/autocompact on | off | 30-95"),
    };
    let Some(at) = at else {
        return app.info("/autocompact on | off | PERCENT of the window at which the conversation is summarised");
    };
    match app.agent.as_mut() {
        Some(agent) => {
            agent.set_auto_compact(at);
            app.info(at.map_or("Automatic compaction off for this tab.".to_string(), |a| {
                format!("This tab compacts at {:.0}% of the window.", a * 100.0)
            }));
        }
        None => app.error("A turn is running: stop it first (Esc)."),
    }
}

/// The workflows kept as commands in `~/.stabia/workflows`.
fn workflows(app: &mut App) {
    let found = crate::extra::custom_commands(&[settings::home().join("workflows")]);
    if found.is_empty() {
        return app.info("No workflow yet: add NAME.md under ~/.stabia/workflows with the steps, then /NAME runs it.");
    }
    let lines: Vec<String> = found.iter().map(|c| format!("  /{} — {}", c.name, c.description)).collect();
    app.info(lines.join("\n"));
}
