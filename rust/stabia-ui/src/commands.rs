//! Slash commands and the Free Router wizard.

use std::collections::BTreeMap;
use std::sync::Arc;

use stabia_core::free_router::wizard::Criteria;
use stabia_core::llm::catalog::presets;
use stabia_core::permissions::{EditMode, TrustState};

use crate::app::{Action, Entry, App, Mode, Msg};
use crate::dock::Tab;
use crate::extra;
use crate::work;
use crate::{admin, market, orchestra};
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
    ("/privacy", "hide personal data from the model"),
    ("/squeeze", "shorten tool output"),
    ("/export", "save the conversation as markdown"),
    ("/mouse", "on or off"),
    ("/skills", "installed skills and the market"),
    ("/browser", "the real browser the agent drives"),
    ("/decision", "local decision models"),
    ("/localmodels", "model market: download and use GGUF"),
    ("/cognition", "layered memory"),
    ("/colleagues", "workers kept across sessions"),
    ("/git", "git panel, or run git here"),
    ("/ops", "guided operations: servers, containers, builds"),
    ("/failover", "providers tried when one fails"),
    ("/errors", "the models' last errors"),
    ("/unload", "free the local model's memory"),
    ("/decisionmodels", "download the decision models"),
    ("/peers", "other open sessions"),
    ("/roles", "a model for each role of a team"),
    ("/remote", "control from another program"),
    ("/mcp", "MCP servers"),
    ("/hooks", "commands run around tools"),
    ("/update", "install the latest version"),
    ("/intro", "see the entrance again"),
    ("/think", "how hard the model thinks"),
    ("/fast", "answer sooner"),
    ("/stats", "tokens, models, projects, tools"),
    ("/shell", "a terminal, or one command"),
    ("/tasks", "background agents"),
    ("/agents", "the sub-agent types"),
    ("/memory", "the notes kept across sessions"),
    ("/swarm", "fan a goal out to workers"),
    ("/team", "plan, build, review, test with a team"),
    ("/bots", "ready-made workers"),
    ("/tpm", "calls and tokens a minute"),
    ("/watchdog", "the requests being watched"),
    ("/providers", "add, test, remove providers"),
    ("/sessions", "saved conversations"),
    ("/rewind", "take back the last turn's file changes"),
    ("/btw", "a side question"),
    ("/next", "the suggested next step"),
    ("/pr", "open a pull request"),
    ("/background", "a goal that runs beside"),
    ("/branch", "carry on in a second tab"),
    ("/cd", "work in another folder"),
    ("/add-dir", "allow reading another folder"),
    ("/sandbox", "run commands contained (Linux)"),
    ("/theme", "default, light or mono"),
    ("/vim", "vim keys on the prompt line"),
    ("/plugins", "install and remove plugins"),
    ("/plan", "read only until a plan is accepted"),
    ("/build", "writes in this folder without asking"),
    ("/ultraplan", "a deep plan: most thinking, sub-agents, read only"),
    ("/reload-plugins", "plugins again, in a new tab"),
    ("/allow", "allow in advance"),
    ("/open", "open a file or folder"),
    ("/edit", "the files panel: tree, tabs and editor"),
    ("/ide", "open in your editor"),
    ("/config", "where the settings are"),
    ("/doctor", "check that all is well"),
    ("/env", "environment variables, secrets hidden"),
    ("/output-style", "how answers are written"),
    ("/statusline", "what the bottom line shows"),
    ("/reviewer", "a model that can refuse actions in auto mode"),
    ("/advisor", "a second model that comments on the work"),
    ("/schedule", "tasks that run with Stabia closed"),
    ("/a365", "Microsoft Agent 365: is it on, and where the telemetry goes"),
    ("/autocompact", "when to summarise by itself"),
    ("/magicdocs", "living documents"),
    ("/workflows", "your saved workflows"),
    ("/tag", "label this session"),
    ("/color", "colour this tab"),
    ("/release-notes", "what changed in Stabia"),
    ("/context", "what fills the context"),
    ("/status", "folder, model, mode, branch"),
    ("/diff", "what changed in the working tree"),
    ("/permissions", "what is allowed here"),
    ("/files", "the files changed in this session"),
    ("/copy", "copy the last answer"),
    ("/rename", "name this session"),
    ("/commands", "your commands and the built-in requests"),
    ("/init", "write the project's instructions"),
    ("/review", "review the changes for bugs"),
    ("/security-review", "review the changes for security"),
    ("/pr-comments", "address a pull request's comments"),
    ("/autofix-pr", "fix a pull request's failing checks"),
    ("/commit-push-pr", "commit, push, open a pull request"),
    ("/summary", "a short summary of the conversation"),
    ("/recap", "where we are and what comes next"),
    ("/insights", "a report on the project"),
    ("/bughunter", "hunt for real bugs"),
    ("/goal", "work until a goal is met"),
    ("/focus", "stay on one subject"),
    ("/dataviz", "turn data into a chart"),
    ("/checkup", "build, tests, git, dependencies"),
    ("/init-verifiers", "skills that check the work"),
    ("/less-permission-prompts", "propose rules to be asked less"),
    ("/auto-mode-setup", "choose a permission mode"),
    ("/version", "which Stabia this is"),
    ("/quit", "leave"),
];

pub const HELP: &str = "\
Commands
  /freerouter               connect a free provider (wizard)
  /freerouter panel         the connected keys, changed in place
  /freerouter status | test [TEXT] | on | off | update | strategy smart|balanced|fast | remove N
  /model [PROVIDER [MODEL]] show or switch who answers
  /mode [always-ask | accept-edits | plan | auto]
  /trust [yes | no]         whether this folder is trusted
  /clear                    forget the conversation
  /dock [name|off]          open a dock
  /privacy [on|off|add NAME REGEX|allow VALUE|reload]
  /squeeze [on|off|code off|comments|skeleton|terse|reload]
  /export [FILE | last [N]] the conversation as markdown, or its last turns
  /plan [TASK] · /build     plan mode (nothing is changed), then carry it out
  /ultraplan TASK           a longer plan, worked out before touching anything
  /mouse on | off           off to select text freely
  /skills [market|install|remove|repos]
  /mcp [add|remove|reload] · /hooks [edit]
  /browser [close]          the real browser the agent tests pages with
  /localmodels [get|search|use]   download and run GGUF models with DesireeIA
  /decision [download|on|off|test]  local models that advise on risk and routing
  /cognition [recall|remember]    layered memory: episodes, facts, procedures
  /colleagues [keep|bring|ask]    workers that learn across sessions
  /colleagues distill NAME [from round N] [on MODEL]
  /peers [send NAME TEXT]         the other open sessions
  /roles [ROLE PROVIDER MODEL]    a different model for planner, builder, review…
  /remote [on|off]          accept `stabia send` from this machine
  /compact                  summarise the conversation to free room
  /resume [N]               this folder's saved conversations
  /tab [PROVIDER [MODEL]] | /tab close
  /think [LEVEL] [--save]   how hard the model thinks · /fast [off]
  /stats [DAYS|all|clear]   tokens by model, project and tool
  /shell [COMMAND]          a terminal; or one command, told to the agent
  /tasks [stop|output N]    background agents
  /agents [NAME|send NAME PROMPT|edit]
  /swarm [GOAL]             fan a goal out to workers; without one, watch them
  /team GOAL                planner, builders, reviewer and tester
  /bots                     ready-made workers: run, swarm, split a document
  /mode agent single|fan-out
  /tpm · /watchdog          rate limits; the requests being watched
  /providers [add|key|default|test|remove]
  /sessions [new|resume|all|delete|export] · /branch · /rewind
  /btw QUESTION · /next · /background GOAL · /pr [BASE]
  /cd · /add-dir · /allow · /sandbox · /plugins · /theme · /vim · /open · /ide
  /config · /doctor · /env · /output-style · /statusline · /autocompact
  /magicdocs · /workflows · /tag · /color · /release-notes · /feedback
  /memory [open|forget N]   the notes kept across sessions
  /context · /status        what fills the context; folder, model, branch
  /diff [--staged] [PATH]   what changed
  /permissions · /files     what is allowed; the files changed
  /copy · /rename NAME      copy the last answer; name the session
  /commands                 your commands (NAME.md) and the built-in requests:
                            /init /review /security-review /commit-push-pr /goal …
  /update                   install the latest version
  /git [ARGS]               git here; without arguments, the status
  /ops [list|run]           servers, containers, builds, databases, cloud: guided
  /failover [set a,b|off]   providers tried when the one in use fails
  /errors [clear] · /unload · /decisionmodels [download NAME]
  /intro                    see the entrance again
  /quit
Keys
  Enter send (while it works: the message is read at the next step) · Alt+Enter new line · Up/Down history · PageUp/PageDown scroll
  Shift+Tab next mode · Esc stop the turn · Ctrl+C twice to quit
  F1 help · F2 next dock (Shift+F2 back) · F3 agent · F4 permissions · F5 hide the panel
  F6 next tab · F7 tasks · F8 models · F9 new tab · F10 mode · F12 export
  Shift+F8 PrivacyGuard · Shift+F9 compression · Alt+1..9 go to a tab · Alt+V paste an image · @file.png attaches one
  Everything in the panel and the bars can be clicked; Shift+drag selects text";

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
                app.log_session("clear");
                app.entries.clear();
                app.session = None;
                app.title.clear();
                app.info("A new conversation.");
            }
            None => app.error("A turn is running: stop it first (Esc)."),
        },
        "/mode" if first == "agent" => {
            let on = match rest.get(1).map(|w| w.to_lowercase()).as_deref() {
                Some("single") => false,
                Some("fan-out") => true,
                _ => return app.error("/mode agent single | fan-out"),
            };
            match app.agent.as_mut() {
                Some(agent) => {
                    agent.set_delegation(on);
                    app.info(if on { "Sub-agents and teams allowed." } else { "This agent works alone." });
                }
                None => app.error("A turn is running: stop it first (Esc)."),
            }
        }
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
            let brought = crate::parity::brought_by(app.policy.root());
            if !brought.is_empty() {
                app.info(format!("This project brings:\n{brought}"));
            }
            let now = match app.policy.trust() {
                TrustState::Trusted => "trusted",
                TrustState::Untrusted => "not trusted",
                TrustState::Unknown => "not decided",
            };
            app.info(format!("{}: {now}.", app.policy.root().display()));
        }
        "/plan" => {
            app.set_mode(EditMode::Plan);
            app.info("Plan mode: read only until the plan is accepted.");
        }
        "/build" => {
            app.set_mode(EditMode::AcceptEdits);
            app.info("Build mode: writes inside this folder go ahead without asking.");
        }
        "/ultraplan" => ultraplan(app, line[command.len()..].trim()),
        "/decisionmodels" => run(app, &format!("/decision{}", &line[command.len()..])),
        "/fork" => run(app, &format!("/branch{}", &line[command.len()..])),
        "/plugin" => run(app, &format!("/plugins{}", &line[command.len()..])),
        "/caveman" => run(app, &format!("/squeeze{}", &line[command.len()..])),
        "/model" => model(app, &rest),
        "/intro" => app.replay_intro(),
        "/dock" => match Tab::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(&first)) {
            Some(tab) => {
                app.act(crate::app::Action::Dock(tab));
            }
            None if first == "off" => app.dock_shown = false,
            None => {
                let names: Vec<String> = Tab::ALL.iter().map(|t| t.name().to_lowercase()).collect();
                app.info(format!("Panels: {}, off. Or click one in the menu under the header.", names.join(", ")));
            }
        },
        "/freerouter" => free_router(app, line[command.len()..].trim()),
        "/compact" => app.compact(line[command.len()..].trim()),
        "/privacy" => privacy(app, &rest, line),
        "/squeeze" | "/compress" => squeeze(app, &rest),
        "/export" => export(app, line[command.len()..].trim()),
        "/mouse" => {
            app.mouse = first != "off";
            let out = &mut std::io::stdout();
            let _ = if app.mouse {
                crossterm::execute!(out, crossterm::event::EnableMouseCapture)
            } else {
                crossterm::execute!(out, crossterm::event::DisableMouseCapture)
            };
            app.info(format!("Mouse {}.", if app.mouse { "on" } else { "off" }));
        }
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
        "/think" | "/effort" => work::think(app, &rest),
        "/fast" => work::fast(app, &rest),
        "/stats" | "/cost" | "/usage" | "/metrics" => work::stats(app, &rest),
        "/shell" => work::shell(app, line[command.len()..].trim()),
        "/tasks" => work::tasks(app, &rest),
        "/agents" => work::agents(app, &rest, line),
        "/memory" => extra::memory(app, &rest),
        "/context" => extra::context(app),
        "/status" => extra::status(app),
        "/diff" => extra::diff(app, &rest),
        "/permissions" => extra::permissions(app),
        "/files" => extra::files(app),
        "/copy" => extra::copy(app),
        "/rename" => extra::rename(app, line[command.len()..].trim()),
        "/commands" => extra::list_custom(app),
        "/version" | "/about" => app.info(format!("Stabia {}", env!("CARGO_PKG_VERSION"))),
        "/browser" if first == "close" => {
            let browser = app.browser.clone();
            tokio::spawn(async move { browser.close().await });
            app.info("Browser closed.");
        }
        "/browser" => {
            let found: Vec<&str> = stabia_core::browser::cdp::installed().iter().map(|b| b.0).collect();
            let found = if found.is_empty() { "none found".to_string() } else { found.join(", ") };
            app.info(format!(
                "The agent drives a real browser to test and debug pages: ask it in words.\nInstalled: {found} · /browser close"
            ));
        }
        "/remote" => match first.as_str() {
            "on" => match crate::remote::listen(&settings::home(), app.tx.clone()) {
                Ok(listening) => {
                    app.info(format!(
                        "Listening on 127.0.0.1:{}. From another terminal: stabia send \"TEXT\". Approvals stay here.",
                        listening.port
                    ));
                    app.remote = Some(listening);
                }
                Err(e) => app.error(e),
            },
            "off" => {
                app.remote = None;
                app.info("Remote control off.");
            }
            _ => app.info(match &app.remote {
                Some(l) => format!("Remote control on, port {}. /remote off", l.port),
                None => "Remote control off. /remote on lets `stabia send` reach this window.".to_string(),
            }),
        },
        _ if crate::local::run(app, &command, &rest, line[command.len()..].trim()) => {}
        _ if crate::roles::run(app, &command, &rest) => {}
        _ if market::run(app, &command, &rest) => {}
        _ if orchestra::run(app, &command, &rest, line[command.len()..].trim()) => {}
        _ if crate::devops::run(app, &command, &rest, line[command.len()..].trim()) => {}
        _ if admin::run(app, &command, &rest, line[command.len()..].trim()) => {}
        _ if extra::prompt_command(app, &command, line[command.len()..].trim()) => {}
        _ if native_command(app, &command, line[command.len()..].trim()) => {}
        _ => app.error(format!("Unknown command {command}: /help lists them.")),
    }
}

fn privacy(app: &mut App, rest: &[&str], line: &str) {
    let result = match rest {
        ["on"] => app.shield.change(|c| c.enabled = true),
        ["off"] => app.shield.change(|c| c.enabled = false),
        ["reload"] => app.shield.reload(),
        ["allow", ..] => {
            let value = line.split_once("allow").map_or("", |p| p.1).trim().to_string();
            app.shield.change(|c| c.allow.push(value))
        }
        ["add", name, ..] => {
            let pattern = line.split_once(name).map_or("", |p| p.1).trim().to_string();
            if pattern.is_empty() {
                Err("/privacy add NAME REGEX".into())
            } else {
                let category = name.to_string();
                app.shield.change(|c| c.rules.push(stabia_core::privacy_guard::shield::CustomRule { category, pattern }))
            }
        }
        _ => {
            app.act(Action::Dock(Tab::Privacy));
            Ok(())
        }
    };
    match result {
        Ok(()) => app.info(format!("PrivacyGuard is {}.", if app.shield.enabled() { "on" } else { "off" })),
        Err(e) => app.error(e),
    }
}

fn squeeze(app: &mut App, rest: &[&str]) {
    use stabia_core::compressor::squeeze::CodeMode;
    let result = match rest {
        ["on"] => app.squeezer.change(|c| c.enabled = true),
        ["off"] => app.squeezer.change(|c| c.enabled = false),
        ["reload"] => app.squeezer.reload(),
        ["terse"] => return app.act(Action::Terse),
        ["code", mode] => {
            let mode = match *mode {
                "off" => CodeMode::Off,
                "comments" => CodeMode::Comments,
                "skeleton" => CodeMode::Skeleton,
                _ => return app.error("/squeeze code off | comments | skeleton"),
            };
            app.squeezer.change(|c| c.code = mode)
        }
        _ => {
            app.act(Action::Dock(Tab::Compress));
            Ok(())
        }
    };
    match result {
        Ok(()) => app.info(format!("Compression is {}.", if app.squeezer.config().enabled { "on" } else { "off" })),
        Err(e) => app.error(e),
    }
}

/// A plan at the deepest thinking level, the investigation fanned out, nothing changed.
fn ultraplan(app: &mut App, goal: &str) {
    if goal.is_empty() {
        return app.info("/ultraplan WHAT you want built or changed");
    }
    app.set_mode(EditMode::Plan);
    let deepest = crate::app::model_config(&app.provider_id, Some(&app.model), None, &app.settings)
        .ok()
        .and_then(|c| stabia_core::llm::thinking::levels(&c).ok().and_then(|l| l.last().copied()));
    if let (Some(level), true) = (deepest, app.cancel.is_none()) {
        let (id, model) = (app.provider_id.clone(), app.model.clone());
        if let Err(e) = app.switch_model(&id, Some(&model), Some(level)) {
            app.error(e);
        }
    }
    let prompt = format!(
        "ULTRAPLAN. Goal: {goal}\n\n1. Split the investigation into independent questions and give each to a sub-agent \
         (explore type) in parallel. 2. Read the code paths that matter yourself. 3. Consider at least two approaches and \
         pick one, saying why. 4. Write the final plan: numbered steps, every file to touch, tests to add, risks, and how \
         to verify end to end."
    );
    app.ask_agent(prompt, format!("/ultraplan {goal}"));
}

/// `/export` opens the window; `/export all|FILE`, `/export last [N]` and `/export copy [last [N]]`.
fn export(app: &mut App, arguments: &str) {
    if arguments.is_empty() {
        return app.open_export();
    }
    let (copy, arguments) = match arguments.split_once(' ').unwrap_or((arguments, "")) {
        ("copy", rest) => (true, rest.trim()),
        _ => (false, arguments),
    };
    let arguments = if arguments == "all" { "" } else { arguments };
    let mut words = arguments.split_whitespace();
    let (turns, file) = match words.next() {
        Some("last") => match words.next().map(str::parse::<usize>) {
            None => (Some(1), ""),
            Some(Ok(n)) if n > 0 => (Some(n), ""),
            _ => return app.error("/export last [N]"),
        },
        _ => (None, arguments),
    };
    let asked: Vec<usize> = app.entries.iter().enumerate().filter(|(_, e)| matches!(e, Entry::User(_))).map(|(i, _)| i).collect();
    let from = turns.map_or(0, |n| asked.get(asked.len().saturating_sub(n)).copied().unwrap_or(0));
    let mut text = format!("# {}\n\n{} · {}\n", if app.title.is_empty() { "Stabia" } else { &app.title }, app.provider_name, app.model);
    // What compaction took out of the conversation is still in its history.
    let earlier = match (turns, &app.sessions, &app.session) {
        (None, Some(store), Some(session)) => crate::app::entries_of(&store.earlier(session)),
        _ => Vec::new(),
    };
    for entry in earlier.iter().chain(app.entries.iter().skip(from)) {
        match entry {
            Entry::User(t) => text.push_str(&format!("\n## You\n\n{t}\n")),
            Entry::Assistant(t) => text.push_str(&format!("\n## Stabia\n\n{t}\n")),
            Entry::Tool { title, output, .. } => text.push_str(&format!("\n**{title}**\n\n````\n{output}\n````\n")),
            _ => {}
        }
    }
    if copy {
        return match crate::extra::to_clipboard(&text) {
            Ok(()) => app.info("Copied to the clipboard."),
            Err(e) => app.error(format!("could not copy: {e}")),
        };
    }
    let name = if file.is_empty() {
        format!("stabia-{}.md", chrono::Local::now().format("%Y%m%d-%H%M%S"))
    } else {
        file.to_string()
    };
    let path = app.root.join(name);
    // Never over a file that is already there.
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()));
    match written {
        Ok(()) => app.info(format!("Exported to {}", path.display())),
        Err(e) => app.error(format!("could not export to {}: {e}", path.display())),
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
    let level = app.settings.providers.get(*id).and_then(|p| p.thinking.clone());
    match app.switch_model(id, rest.get(1).copied(), level.as_deref()) {
        Ok(()) => app.info(format!("Now answering: {} · {}", app.provider_name, app.model)),
        Err(e) => app.error(e),
    }
}

fn free_router(app: &mut App, arguments: &str) {
    let (verb, rest) = arguments.split_once(' ').unwrap_or((arguments, ""));
    match verb.to_lowercase().as_str() {
        "panel" => app.router_panel = Some(Default::default()),
        "" | "wizard" | "setup" => list_providers(app),
        "add" if rest.trim().is_empty() => list_providers(app),
        "add" => choose(app, rest.trim()),
        _ if app.working => app.error("Still working on the previous request."),
        verb => {
            if verb.eq_ignore_ascii_case("on") {
                app.select_router();
            }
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

/// Seals the key typed for a saved provider.
fn keep_key(app: &mut App, name: &str, key: &str) {
    app.mode = Mode::Chat;
    if key.is_empty() {
        return app.info("No key changed.");
    }
    let home = settings::home();
    let done = Settings::load(&home).and_then(|mut saved| {
        let old = saved.providers.get(name).ok_or("no such provider")?;
        let mut new = Provider::new(old.kind, old.model.clone(), old.base_url.clone(), Some(key))?;
        new.thinking = old.thinking.clone();
        saved.providers.insert(name.to_string(), new);
        saved.save(&home)?;
        Ok(saved)
    });
    match done {
        Ok(saved) => {
            app.settings = saved;
            app.info(format!("Key of {name} saved, sealed. /providers test {name} tries it."));
        }
        Err(e) => app.error(format!("not saved: {e}")),
    }
}

pub(crate) fn wizard_answer(app: &mut App, answer: String) {
    match app.mode.clone() {
        Mode::Key(name) => keep_key(app, &name, &answer),
        Mode::UseRouter => {
            app.mode = Mode::Chat;
            if matches!(answer.to_lowercase().as_str(), "" | "y" | "yes" | "s" | "si" | "sì") {
                app.select_router();
            } else {
                app.info(format!("Staying with {} · {}. /model free-router changes it.", app.provider_name, app.model));
            }
        }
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
    let elsewhere = app.provider_id != "free-router";
    tokio::spawn(async move {
        let next = match router.add_key(&provider, &key, settings, None).await {
            Ok(stored) => {
                let _ = tx.send(Msg::Info(format!("Saved: {}. Trying it…", stored.label)));
                let mut works = false;
                let message = match router.test_key(&stored.id).await {
                    Ok(t) => {
                        works = true;
                        Msg::Info(format!(
                            "It works: {} answered \"{}\" in {:.1} s.",
                            t.model,
                            t.reply.trim(),
                            t.elapsed.as_secs_f32()
                        ))
                    }
                    Err(e) => Msg::Error(format!("The key is saved, but the test failed: {e}")),
                };
                let _ = tx.send(message);
                if works && elsewhere {
                    Mode::UseRouter
                } else {
                    Mode::Chat
                }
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

/// A command one of the native plugins adds.
fn native_command(app: &mut App, command: &str, typed: &str) -> bool {
    let Some(native) = app.native.clone() else { return false };
    let (name, typed, tx, chat) = (command.trim_start_matches('/').to_string(), typed.to_string(), app.tx.clone(), app.id);
    tokio::spawn(async move {
        let outcome = match native.command(&name, &typed).await {
            Some(outcome) => outcome,
            None => Err(format!("Unknown command /{name}: /help lists them.")),
        };
        let _ = tx.send(crate::app::Msg::Note(chat, outcome));
    });
    true
}
