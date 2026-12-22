//! `/think`, `/stats`, `/shell`, `/tasks`, `/agents`.

use stabia_core::agents::background::JobState;
use stabia_core::agents::types::agent_types;
use stabia_core::jobs::builtin_tools::shell_program;
use stabia_core::llm::thinking;
use stabia_core::permissions::TrustState;

use crate::app::{model_config, App, Msg};
use crate::settings::{self, Settings};
use crate::usage;

/// How long a `/shell` command may run.
const SHELL_SECONDS: u64 = 120;
/// How much of its output is kept.
const SHELL_CHARS: usize = 20_000;

pub(crate) fn think(app: &mut App, rest: &[&str]) {
    let save = rest.contains(&"--save");
    let wanted = rest.iter().find(|w| **w != "--save").map(|w| w.to_lowercase());
    let offered = model_config(&app.provider_id, Some(&app.model), None, &app.settings)
        .map_err(|e| e.to_string())
        .and_then(|c| thinking::levels(&c).map(|l| l.to_vec()).map_err(str::to_string));
    let offered = match offered {
        Ok(offered) => offered,
        Err(why) => return app.info(format!("No thinking levels: {why}.")),
    };
    let Some(wanted) = wanted else {
        let now = app.thinking.clone().unwrap_or_else(|| "default".into());
        let mut text = String::from("Thinking\n");
        for level in offered.iter().copied().chain(["default"]) {
            let mark = if level == now { "▸" } else { " " };
            text.push_str(&format!("  {mark} {level}\n"));
        }
        return app.info(format!("{text}/think LEVEL sets it here · --save makes it this provider's default"));
    };
    let level = (wanted != "default").then_some(wanted.as_str());
    set_level(app, level, save);
}

/// The lowest level the model takes, or back to its own with `off`.
pub(crate) fn fast(app: &mut App, rest: &[&str]) {
    if rest.first() == Some(&"off") {
        return set_level(app, None, false);
    }
    let lowest = model_config(&app.provider_id, Some(&app.model), None, &app.settings)
        .ok()
        .and_then(|c| thinking::levels(&c).ok().and_then(|l| l.first().copied()));
    match lowest {
        Some(level) => set_level(app, Some(level), false),
        None => app.info("This model offers no thinking levels."),
    }
}

fn set_level(app: &mut App, level: Option<&str>, save: bool) {
    let (id, model) = (app.provider_id.clone(), app.model.clone());
    if let Err(e) = app.switch_model(&id, Some(&model), level) {
        return app.error(e);
    }
    if save {
        let home = settings::home();
        let saved = Settings::load(&home).and_then(|mut saved| {
            let provider = saved.providers.get_mut(&id).ok_or("only a saved provider can keep a default")?;
            provider.thinking = level.map(str::to_string);
            saved.save(&home)?;
            Ok(saved)
        });
        match saved {
            Ok(saved) => app.settings = saved,
            Err(e) => app.error(format!("not saved: {e}")),
        }
    }
    app.info(format!("Thinking: {}.", level.unwrap_or("default")));
}

pub(crate) fn stats(app: &mut App, rest: &[&str]) {
    let file = settings::home().join("usage.jsonl");
    match rest {
        [] => {
            let mut kinds = std::collections::BTreeMap::<String, usize>::new();
            app.jobs.list().iter().for_each(|j| *kinds.entry(j.kind.clone()).or_default() += 1);
            let mine: Vec<String> = kinds.iter().map(|(k, n)| format!("{k} ×{n}")).collect();
            let agents = if mine.is_empty() { String::new() } else { format!("\nBackground agents in this tab: {}", mine.join(", ")) };
            let all = stabia_core::agents::colleagues::Colleagues::new(&settings::home());
            let kept: Vec<String> = all
                .list()
                .iter()
                .map(|c| format!("{} ({}): {} rounds, {} distilled", c.name, c.kind, c.rounds, c.distilled))
                .collect();
            let colleagues = if kept.is_empty() { String::new() } else { format!("\nColleagues: {}", kept.join(" · ")) };
            app.info(format!("{}{agents}{colleagues}", usage::report(&file, Some(7))));
        }
        ["clear"] => app.info("This deletes all usage history: /stats clear yes"),
        ["clear", "yes"] => match std::fs::remove_file(&file) {
            Ok(()) => app.info("Usage history deleted."),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => app.info("There was no usage history."),
            Err(e) => app.error(e.to_string()),
        },
        ["all"] => app.info(usage::report(&file, None)),
        [days] => match days.parse::<i64>() {
            Ok(days) => app.info(usage::report(&file, Some(days.clamp(1, 3650)))),
            Err(_) => app.error("/stats [DAYS | all | clear]"),
        },
        _ => app.error("/stats [DAYS | all | clear]"),
    }
}

/// `/shell` opens a terminal; `/shell CMD` runs one command and tells the agent what happened.
pub(crate) fn shell(app: &mut App, command: &str) {
    if command.is_empty() {
        app.shell_requested = true;
        return;
    }
    let (program, flags, _) = shell_program();
    let (command, root, tx, id) = (command.to_string(), app.root.clone(), app.tx.clone(), app.id);
    app.info(format!("$ {command}"));
    tokio::spawn(async move {
        let run = tokio::process::Command::new(program)
            .args(flags)
            .arg(&command)
            .current_dir(root)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let (status, output) = match tokio::time::timeout(std::time::Duration::from_secs(SHELL_SECONDS), run).await {
            Ok(Ok(out)) => {
                let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&out.stderr));
                let status = out.status.code().map_or("killed".to_string(), |c| format!("exit code {c}"));
                (status, text)
            }
            Ok(Err(e)) => ("could not start".to_string(), e.to_string()),
            Err(_) => (format!("stopped after {SHELL_SECONDS} s"), String::new()),
        };
        let _ = tx.send(Msg::Shell(id, command, status, clip(output.trim_end())));
    });
}

/// The start and the end of a long output.
fn clip(text: &str) -> String {
    let total = text.chars().count();
    if total <= SHELL_CHARS {
        return text.to_string();
    }
    let head: String = text.chars().take(SHELL_CHARS / 2).collect();
    let tail: String = text.chars().skip(total - SHELL_CHARS / 2).collect();
    format!("{head}\n[... {} characters not shown ...]\n{tail}", total - SHELL_CHARS)
}

pub(crate) fn tasks(app: &mut App, rest: &[&str]) {
    let jobs = app.jobs.list();
    let find = |wanted: &str| jobs.iter().find(|j| j.id.to_string() == wanted.trim_start_matches('#'));
    match rest {
        ["stop", which] => match find(which) {
            Some(job) if app.jobs.stop(job.id) => app.info(format!("Stopped #{}.", job.id)),
            _ => app.error(format!("No running job {which}.")),
        },
        ["output", which] => match find(which) {
            Some(job) => {
                let said = match &job.state {
                    JobState::Running => job.steps.join("\n"),
                    JobState::Finished(text) | JobState::Failed(text) => text.clone(),
                    JobState::Stopped => "stopped".into(),
                };
                app.info(format!("#{} {} · {}\n{said}", job.id, job.kind, job.description));
            }
            None => app.error(format!("No job {which}.")),
        },
        _ => {
            if jobs.is_empty() {
                return app.info("No background agent yet. /background GOAL starts one.");
            }
            let mut rows: Vec<_> = jobs.iter().collect();
            rows.sort_by_key(|j| j.state != JobState::Running);
            let lines: Vec<String> = rows
                .iter()
                .map(|j| {
                    let state = match j.state {
                        JobState::Running => "running",
                        JobState::Finished(_) => "done",
                        JobState::Failed(_) => "failed",
                        JobState::Stopped => "stopped",
                    };
                    format!("  #{} {state:<8} {} · {}", j.id, j.kind, j.description)
                })
                .collect();
            app.info(format!("{}\n/tasks output N · /tasks stop N", lines.join("\n")));
        }
    }
}

/// Where the user's own agent types are.
pub(crate) fn type_folders(root: &std::path::Path, trusted: bool) -> Vec<std::path::PathBuf> {
    let mut folders = crate::overrides::plugin_folders("agents");
    folders.push(settings::home().join("agents"));
    if trusted {
        folders.push(root.join(".stabia").join("agents"));
    }
    folders
}

pub(crate) fn agents(app: &mut App, rest: &[&str], line: &str) {
    let folders = type_folders(&app.root, app.policy.trust() == TrustState::Trusted);
    let types = agent_types(&folders);
    match rest {
        ["new", name, about @ ..] if !about.is_empty() => {
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
                return app.error("A type's name takes letters, digits, - and _.");
            }
            let file = settings::home().join("agents").join(format!("{name}.md"));
            let about = about.join(" ");
            let text = format!("---\ndescription: {about}\n---\nYou are {name}: {about}.\n");
            let written = std::fs::create_dir_all(settings::home().join("agents")).and_then(|()| {
                std::fs::OpenOptions::new().write(true).create_new(true).open(&file).and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()))
            });
            match written {
                Ok(()) => app.info(format!("Written {}: edit its briefing and its tools:, then open a new tab.", file.display())),
                Err(e) => app.error(format!("{}: {e}", file.display())),
            }
        }
        // Asks a finished one more, with what it was asked and what it answered.
        ["ask", which, ..] => {
            let wanted = which.trim_start_matches('#');
            let Some(job) = app.jobs.list().into_iter().find(|j| j.id.to_string() == wanted || j.name == wanted) else {
                return app.error(format!("No agent {which}: /tasks lists them."));
            };
            let JobState::Finished(answer) = &job.state else {
                return app.error("It has not answered yet.");
            };
            let question = line.split_once(which).map_or("", |p| p.1).trim();
            if question.is_empty() {
                return app.error("/agents ask N QUESTION");
            }
            let prompt = format!("You were asked: {}\nYou answered:\n{answer}\n\nNow: {question}", job.description);
            app.start_background(&job.kind, &prompt);
        }
        ["edit"] => app.info(format!(
            "Add a type as {}/NAME.md:\n---\ndescription: when to use it\ntools: file_read, grep_search\n---\n\
             Its briefing. Then open a new tab.",
            folders[0].display()
        )),
        ["send", name, ..] => {
            let prompt = line.split_once(name).map_or("", |p| p.1).trim().to_string();
            if prompt.is_empty() {
                return app.error("/agents send NAME PROMPT");
            }
            app.start_background(name, &prompt);
        }
        ["open", which] => tasks(app, &["output", which]),
        [name] => match types.iter().find(|t| t.name == *name) {
            Some(t) => {
                let tools = t.tools.as_ref().map_or("every tool".to_string(), |t| t.join(", "));
                app.info(format!("{} — {}\nTools: {tools}\n\n{}", t.name, t.description, t.briefing));
            }
            None => app.error(format!("No agent type '{name}'.")),
        },
        _ => {
            let lines: Vec<String> = types.iter().map(|t| format!("  {} — {}", t.name, t.description)).collect();
            app.info(format!("{}\n/agents NAME · send NAME PROMPT · ask N QUESTION · new NAME WHEN-TO-USE · edit", lines.join("\n")));
        }
    }
}
