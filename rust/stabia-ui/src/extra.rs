//! The commands that look at the session, and the ones the user writes as markdown files.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use stabia_core::llm::ChatRole;
use stabia_core::permissions::TrustState;

use crate::app::{App, Entry};
use crate::commands::mode_name;
use crate::prompts::PROMPTS;
use crate::settings;

/// How much of a long output is shown.
const SHOWN_LINES: usize = 200;

pub(crate) struct Custom {
    pub name: String,
    pub description: String,
    pub body: String,
}

impl Custom {
    /// The text sent: `$ARGUMENTS` replaced, or the arguments added at the end.
    pub fn prompt(&self, arguments: &str) -> String {
        if self.body.contains("$ARGUMENTS") {
            self.body.replace("$ARGUMENTS", arguments)
        } else {
            with_arguments(&self.body, arguments)
        }
    }
}

fn with_arguments(prompt: &str, arguments: &str) -> String {
    if arguments.is_empty() {
        prompt.to_string()
    } else {
        format!("{prompt}\n\nArguments: {arguments}")
    }
}

/// The `*.md` commands of these folders; a later folder wins.
pub(crate) fn custom_commands(folders: &[PathBuf]) -> Vec<Custom> {
    let mut found = std::collections::BTreeMap::new();
    for folder in folders {
        for path in std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()) {
            let (Some(name), Some("md")) = (path.file_stem().and_then(|s| s.to_str()), path.extension().and_then(|s| s.to_str()))
            else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let text = text.replace("\r\n", "\n");
            // An optional front matter gives the description.
            let (front, body) = text
                .strip_prefix("---\n")
                .and_then(|rest| rest.split_once("\n---\n"))
                .unwrap_or(("", text.as_str()));
            let description = front
                .lines()
                .find_map(|l| l.strip_prefix("description:"))
                .map(|d| d.trim().trim_matches('"').to_string())
                .unwrap_or_default();
            let name = format!("/{}", name.to_lowercase());
            found.insert(name.clone(), Custom { name, description, body: body.trim().to_string() });
        }
    }
    found.into_values().collect()
}

/// The user's own commands, and the project's when the folder is trusted.
fn folders(app: &App) -> Vec<PathBuf> {
    let mut folders = crate::overrides::plugin_folders("commands");
    folders.push(settings::home().join("commands"));
    if app.policy.trust() == TrustState::Trusted {
        folders.push(app.root.join(".stabia").join("commands"));
    }
    folders
}

/// Runs `command` if it is a request for the agent: built in, or the user's.
pub(crate) fn prompt_command(app: &mut App, command: &str, arguments: &str) -> bool {
    let prompt = if command == "/init" {
        Some(init_prompt(&app.root, arguments))
    } else if let Some((_, _, prompt)) = PROMPTS.iter().find(|p| p.0 == command) {
        Some(with_arguments(prompt, arguments))
    } else {
        let found = custom_commands(&folders(app)).into_iter().find(|c| c.name == command);
        if found.is_some() {
            let name = command.trim_start_matches('/');
            let fields = serde_json::json!({"command_name": name, "command_args": arguments, "expansion_type": "slash_command"});
            crate::parity::fire(app, "UserPromptExpansion", Some(name), fields);
        }
        found.map(|c| c.prompt(arguments))
    };
    let Some(prompt) = prompt else {
        return false;
    };
    app.ask_agent(prompt, format!("{command} {arguments}").trim().to_string());
    true
}

fn init_prompt(root: &Path, arguments: &str) -> String {
    let existing = ["STABIA.md", "AGENTS.md", "CLAUDE.md"].into_iter().find(|n| root.join(n).is_file());
    let task = match existing {
        Some(name) => format!(
            "Update `{name}` in the working directory. It already exists and it is the user's own work: read it \
             first, preserve what is there, and add ONLY what is genuinely missing. Never restate something the \
             file already says in different words, and never reorder or rewrite a section that is already \
             correct. If you cannot merge safely, stop and say why rather than overwriting."
        ),
        None => "Create `STABIA.md` in the working directory.".to_string(),
    };
    let prompt = format!(
        "{task}\n\nThis file is read by the agent at the start of every session in this project, so it is for \
         whoever works here next, a human or an agent, and it is worth tokens on every turn.\n\nExplore the \
         project first: build files, README, test layout, CI configuration, and how the code is actually \
         organised. Then write what you found.\n\nWRITE WHAT IS NOT DISCOVERABLE. Anything visible from a \
         directory listing or the top of the README is not worth a line. What earns its place:\n\n\
         - The build, test and lint commands that actually work here, including how to run a single test.\n\
         - Architecture that takes reading several files to see: what talks to what, where the boundaries are.\n\
         - Conventions that look arbitrary until explained, and the reason behind them.\n\
         - Anything that was tried and abandoned, and why.\n\n\
         Keep it short enough that someone reads all of it. Do not invent sections for their own sake. If a \
         fact is not in the repository, do not write it down."
    );
    with_arguments(&prompt, arguments)
}

pub(crate) fn list_custom(app: &mut App) {
    let found = custom_commands(&folders(app));
    let mut text = if found.is_empty() {
        format!("No command of yours yet: add NAME.md under {}", folders(app)[0].display())
    } else {
        let lines: Vec<String> = found.iter().map(|c| format!("  {} — {}", c.name, c.description)).collect();
        format!("Your commands:\n{}", lines.join("\n"))
    };
    let built: Vec<&str> = PROMPTS.iter().map(|p| p.0).collect();
    text.push_str(&format!("\nBuilt in: /init {}", built.join(" ")));
    app.info(text);
}

pub(crate) fn memory(app: &mut App, rest: &[&str]) {
    let memory = app.memory();
    match rest {
        ["open", name] => match memory.find(name) {
            Some(n) => app.info(format!("{} ({}) — {}\n\n{}", n.name, n.scope, n.description, n.body)),
            None => app.error(format!("No note called '{name}'.")),
        },
        ["forget", name] => {
            if memory.delete(name) {
                app.info(format!("Forgotten: {name}."));
            } else {
                app.error(format!("No note called '{name}'."));
            }
        }
        _ => {
            let notes = memory.list();
            let lines: Vec<String> =
                notes.iter().map(|n| format!("  {} · {} — {}", n.scope, n.name, n.description)).collect();
            app.info(if lines.is_empty() {
                "No notes yet: the agent writes them as it learns about you and the project.".into()
            } else {
                format!("{}\n/memory open NAME · /memory forget NAME", lines.join("\n"))
            });
        }
    }
}

pub(crate) fn context(app: &mut App) {
    let Some(agent) = &app.agent else {
        return app.error("A turn is running: try again when it ends.");
    };
    let mut by_role = [0usize; 4];
    for message in agent.messages() {
        let at = match message.role {
            ChatRole::System => 0,
            ChatRole::User => 1,
            ChatRole::Assistant => 2,
            _ => 3,
        };
        let calls: usize = message.tool_calls.iter().map(|c| c.name.len() + c.arguments.to_string().len()).sum();
        by_role[at] += message.content.len() + calls;
    }
    let total: usize = by_role.iter().sum();
    let mut text = String::from("In the model's context (estimated, four characters a token):\n");
    for (name, chars) in ["instructions", "you", "Stabia", "tool results"].iter().zip(by_role) {
        text.push_str(&format!("  {name:<13} {:>7} tokens\n", chars / 4));
    }
    let window = app.stats.window();
    text.push_str(&format!("  {:<13} {:>7} tokens", "total", total / 4));
    if window > 0 {
        text.push_str(&format!(" of {window} ({}%)", (total as u64 / 4) * 100 / window));
    }
    app.info(text);
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub(crate) fn status(app: &mut App) {
    let trust = match app.policy.trust() {
        TrustState::Trusted => "trusted",
        TrustState::Untrusted => "not trusted",
        TrustState::Unknown => "not decided",
    };
    let branch = git(&app.root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_else(|_| "no repository".into());
    app.info(format!(
        "Folder  {}\nBranch  {branch}\nModel   {} · {}\nMode    {} · folder {trust}\nAgent   {}",
        app.root.display(),
        app.provider_name,
        app.model,
        mode_name(app.policy.edits()),
        if app.busy() { "working" } else { "ready" },
    ));
}

pub(crate) fn diff(app: &mut App, rest: &[&str]) {
    let staged = rest.contains(&"--staged");
    // No external diff programs: only git reads the files.
    let mut args = vec!["diff", "--no-ext-diff", "--no-textconv"];
    if staged {
        args.push("--staged");
    }
    let mut summary = args.clone();
    summary.push("--stat");
    let paths: Vec<&str> = rest.iter().copied().filter(|r| *r != "--staged").collect();
    for list in [&mut args, &mut summary] {
        list.push("--");
        list.extend(&paths);
    }
    match (git(&app.root, &summary), git(&app.root, &args)) {
        (Ok(stat), Ok(_)) if stat.is_empty() => {
            app.info(if staged { "Nothing staged." } else { "No change in the tracked files (try /diff --staged)." })
        }
        (Ok(stat), Ok(full)) => {
            let lines: Vec<&str> = full.lines().collect();
            let mut shown = lines.iter().take(SHOWN_LINES).copied().collect::<Vec<_>>().join("\n");
            if lines.len() > SHOWN_LINES {
                shown.push_str(&format!("\n… {} more lines", lines.len() - SHOWN_LINES));
            }
            app.info(format!("{stat}\n\n{shown}"));
        }
        (Err(e), _) | (_, Err(e)) => app.error(e),
    }
}

pub(crate) fn permissions(app: &mut App) {
    let rules = app.policy.rules().rules_for(app.policy.root());
    let mut text = format!("Mode: {}. ", mode_name(app.policy.edits()));
    text.push_str(match app.policy.trust() {
        TrustState::Trusted => "This folder is trusted.",
        TrustState::Untrusted => "This folder is not trusted.",
        TrustState::Unknown => "Trust not decided.",
    });
    if rules.is_empty() {
        text.push_str("\nNo \"Always\" rule saved for this folder.");
    } else {
        text.push_str("\nAllowed without asking:");
        for rule in rules {
            text.push_str(&format!("\n  {:?}  {}", rule.kind, rule.pattern));
        }
    }
    app.info(text);
}

pub(crate) fn files(app: &mut App) {
    let changed = app.stats.changed();
    if changed.is_empty() {
        return app.info("No file changed in this session.");
    }
    let lines: Vec<String> = changed.iter().map(|(file, times)| format!("  {file} ×{times}")).collect();
    app.info(format!("Changed in this session:\n{}", lines.join("\n")));
}

/// Gives `text` to the system's clipboard.
pub(crate) fn to_clipboard(text: &str) -> Result<(), String> {
    let (program, args, bytes): (&str, &[&str], Vec<u8>) = if cfg!(windows) {
        // clip.exe reads UTF-16 when it starts with the mark; anything else loses the accents.
        let wide = std::iter::once(0xFEFF).chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect();
        ("clip", &[], wide)
    } else if cfg!(target_os = "macos") {
        ("pbcopy", &[], text.as_bytes().to_vec())
    } else {
        ("xclip", &["-selection", "clipboard"], text.as_bytes().to_vec())
    };
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    child.stdin.take().ok_or("no input")?.write_all(&bytes).map_err(|e| e.to_string())?;
    child.wait().map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn copy(app: &mut App) {
    let answer = app.entries.iter().rev().find_map(|e| match e {
        Entry::Assistant(text) => Some(text.clone()),
        _ => None,
    });
    let Some(answer) = answer else {
        return app.info("No answer to copy yet.");
    };
    match to_clipboard(&answer) {
        Ok(()) => app.info("The last answer is in the clipboard."),
        Err(e) => app.error(format!("could not copy: {e}")),
    }
}

pub(crate) fn rename(app: &mut App, name: &str) {
    if name.is_empty() {
        let title = if app.title.is_empty() { "(no name yet)".to_string() } else { app.title.clone() };
        return app.info(format!("This session is called: {title}. /rename NAME changes it."));
    }
    app.title = name.chars().take(120).collect();
    app.save_front();
    app.info(format!("Renamed to \"{}\".", app.title));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_of_the_user_takes_its_arguments() {
        let folder = std::env::temp_dir().join(format!("stabia-commands-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Fix.md"), "---\ndescription: fix one thing\n---\nFix $ARGUMENTS and test.").unwrap();
        std::fs::write(folder.join("note.md"), "Say hello.").unwrap();
        let found = custom_commands(std::slice::from_ref(&folder));
        assert_eq!(found[0].name, "/fix");
        assert_eq!(found[0].description, "fix one thing");
        assert_eq!(found[0].prompt("the build"), "Fix the build and test.");
        assert_eq!(found[1].prompt("now"), "Say hello.\n\nArguments: now");
        let _ = std::fs::remove_dir_all(folder);
    }
}
