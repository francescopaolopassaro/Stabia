//! `/decision`, `/localmodels`, `/cognition`, `/colleagues`, `/peers`: what lives on this machine.

use stabia_core::agents::background::JobState;
use stabia_core::agents::cognition::{Cognition, TIERS};
use stabia_core::agents::colleagues::Colleagues;
use stabia_core::decision;
use stabia_core::model_market as market;

use crate::app::{App, Msg};
use crate::settings;

/// What is remembered of a colleague's job until it ends.
pub(crate) struct Errand {
    pub chat: u64,
    pub job: usize,
    pub colleague: String,
    pub task: String,
    pub talk: bool,
}

pub(crate) fn run(app: &mut App, command: &str, rest: &[&str], argument: &str) -> bool {
    match command {
        "/decision" | "/decisions" => decisions(app, rest, argument),
        "/localmodels" => models(app, rest),
        "/cognition" => cognition(app, rest, argument),
        "/colleagues" => colleagues(app, rest, argument),
        "/peers" => peers(app, rest, argument),
        _ => return false,
    }
    true
}

/// Progress and results of work done away from the screen.
fn reporter(app: &App) -> impl Fn(Result<String, String>) + Send + Sync + Clone + 'static {
    let (tx, chat) = (app.tx.clone(), app.id);
    move |outcome| {
        let _ = tx.send(Msg::Note(chat, outcome));
    }
}

fn after(argument: &str, words: usize) -> String {
    let mut rest = argument.trim();
    for _ in 0..words {
        rest = rest.split_once(char::is_whitespace).map_or("", |(_, r)| r.trim_start());
    }
    rest.to_string()
}

fn decisions(app: &mut App, rest: &[&str], argument: &str) {
    let engine = app.decisions.clone();
    let mut config = engine.config();
    let home = settings::home();
    match rest {
        [] | ["status"] => {
            let (asked, acted) = engine.counts();
            let mut text = format!(
                "Decision model: {} · {} · at least {:.0}% sure\nrisk {} · routing {} · next tool {} · triage {}\nasked {asked}, acted on {acted}\n",
                if config.enabled { "on" } else { "off" },
                config.model,
                config.min_confidence * 100.0,
                config.risk,
                config.routing,
                config.tool_pick,
                config.triage
            );
            for (name, _, about) in decision::MODELS {
                let state = if decision::installed(&home, name) { "downloaded" } else { "not downloaded" };
                text.push_str(&format!("  {name}: {about} · {state}\n"));
            }
            text.push_str(
                "/decision download [MODEL] · on|off · use MODEL · min PERCENT · risk|routing|tools|triage on|off · test TEXT",
            );
            app.info(text);
        }
        ["download", model @ ..] => {
            let model = model.first().map_or(config.model.clone(), |m| m.to_string());
            let say = reporter(app);
            app.info(format!("Downloading the decision model '{model}' from {}.", decision::REPOSITORY));
            tokio::spawn(async move {
                let progress = say.clone();
                let done = decision::download(&home, &model, &move |line| progress(Ok(line))).await;
                say(done.map(|_| format!("'{model}' is ready: /decision use {model}, then /decision on")));
            });
        }
        ["test", ..] => {
            let (say, text) = (reporter(app), after(argument, 1));
            tokio::spawn(async move {
                let options = serde_json::json!({"safe": "harmless and reversible", "risky": "destroys or exposes something"});
                say(engine.ask(&text, "choice", "Is this operation safe to run?", options).await.map(|a| {
                    format!("{} · {:.0}% · {:.0} ms", a.choice, a.probability * 100.0, a.ms)
                }));
            });
        }
        other => {
            let switch = |value: &str| value == "on";
            match other {
                ["on"] => config.enabled = true,
                ["off"] => config.enabled = false,
                ["use", model] if decision::MODELS.iter().any(|m| m.0 == *model) => config.model = model.to_string(),
                ["min", percent] if percent.parse::<f64>().is_ok() => {
                    config.min_confidence = percent.parse::<f64>().unwrap_or(60.0).clamp(0.0, 100.0) / 100.0;
                }
                ["risk", v] => config.risk = switch(v),
                ["routing", v] => config.routing = switch(v),
                ["tools", v] => config.tool_pick = switch(v),
                ["triage", v] => config.triage = switch(v),
                _ => return app.error("/decision: see /decision status"),
            }
            let missing = config.enabled && !decision::installed(&home, &config.model);
            match engine.set_config(config) {
                Ok(()) if missing => app.info("Saved. The model is not on disk yet: /decision download"),
                Ok(()) => app.info("Saved."),
                Err(e) => app.error(e),
            }
        }
    }
}

fn models(app: &mut App, rest: &[&str]) {
    let home = settings::home();
    match rest {
        [] => {
            let mut text = format!("Models in {}:\n", market::models_folder(&home).display());
            let found = market::installed(&home);
            if found.is_empty() {
                text.push_str("  none yet\n");
            }
            for (name, size) in found {
                text.push_str(&format!("  {name} · {} MB\n", size / 1_000_000));
            }
            text.push_str("Suggested:\n");
            for (name, repository, _) in market::SUGGESTED {
                text.push_str(&format!("  {name} · {repository}\n"));
            }
            text.push_str(
                "/localmodels get NAME · search WORDS · files OWNER/REPO · get OWNER/REPO FILE.gguf · use FILE.gguf\n\
                 Decision models: /decision download",
            );
            app.info(text);
        }
        ["search", words @ ..] if !words.is_empty() => {
            let (say, query) = (reporter(app), words.join(" "));
            tokio::spawn(async move {
                say(market::search(&query).await.map(|found| {
                    if found.is_empty() {
                        return "No GGUF repository matches.".to_string();
                    }
                    found.iter().map(|(r, d)| format!("{r} · {d} downloads")).collect::<Vec<_>>().join("\n")
                }));
            });
        }
        ["files", repository] => {
            let (say, repository) = (reporter(app), repository.to_string());
            tokio::spawn(async move {
                say(market::files(&repository, "").await.map(|found| {
                    found
                        .iter()
                        .filter(|f| f.path.ends_with(".gguf"))
                        .map(|f| format!("{} · {} MB", f.path, f.size / 1_000_000))
                        .collect::<Vec<_>>()
                        .join("\n")
                }));
            });
        }
        ["get", what @ ..] if !what.is_empty() => {
            let picked = match what {
                [name] => market::SUGGESTED.iter().find(|s| s.0 == *name).map(|s| (s.1.to_string(), s.2.to_string())),
                [repository, file] => Some((repository.to_string(), file.to_string())),
                _ => None,
            };
            let Some((repository, file)) = picked else {
                return app.error("/localmodels get NAME, or get OWNER/REPO FILE.gguf");
            };
            let say = reporter(app);
            tokio::spawn(async move {
                let progress = say.clone();
                let done = market::install(&home, &repository, &file, &move |line| progress(Ok(line))).await;
                say(done.map(|path| {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    format!("Downloaded. /localmodels use {name}")
                }));
            });
        }
        ["use", file] => {
            let path = market::models_folder(&home).join(file);
            if !path.is_file() {
                return app.error("No such file: /localmodels lists them.");
            }
            match app.switch_model("desireeia", Some(&path.to_string_lossy()), None) {
                Ok(()) => app.info(format!("This tab now runs {file} on this machine.")),
                Err(e) => app.error(e),
            }
        }
        _ => app.error("/localmodels [search WORDS|files REPO|get …|use FILE]"),
    }
}

fn cognition(app: &mut App, rest: &[&str], argument: &str) {
    let memory = Cognition::for_project(&settings::home(), &app.root);
    match rest {
        [] => {
            let mut text = format!("Layered memory of this project · {}\n", memory.counts());
            for tier in TIERS {
                for item in memory.all(tier).iter().rev().take(5) {
                    let line: String = item.text.replace('\n', " ").chars().take(100).collect();
                    text.push_str(&format!("  [{} {}] {line}\n", tier.name(), item.id));
                }
            }
            text.push_str("/cognition recall WORDS · remember FACT · forget ID · consolidate");
            app.info(text);
        }
        ["recall", ..] => {
            let found = memory.context(&after(argument, 1), 800);
            app.info(if found.is_empty() { "Nothing about that.".to_string() } else { found });
        }
        ["remember", _, ..] => {
            let id = memory.learn(&after(argument, 1));
            app.info(format!("Remembered as {id}."));
        }
        ["forget", id] if memory.forget(id) => app.info("Forgotten."),
        ["consolidate"] => {
            let (facts, procedures, forgotten) = memory.consolidate();
            app.info(format!("{facts} facts, {procedures} procedures, {forgotten} old episodes forgotten."));
        }
        _ => app.error("/cognition [recall|remember|forget|consolidate]"),
    }
}

/// Sends a colleague to work on `task`, in the background.
fn send_out(app: &mut App, name: &str, task: &str, kind: &str, talk: bool) {
    let all = Colleagues::new(&settings::home());
    let (colleague, briefing) = match all.find(name).and_then(|c| all.briefing(&c.name).map(|b| (c, b))) {
        Ok(found) => found,
        Err(e) => return app.error(e),
    };
    let talked = if talk { format!("\n\n## The talk so far\n{}", all.talk(&colleague.name)) } else { String::new() };
    let prompt = format!("{briefing}{talked}\n\n## Now\n{task}");
    let kind = if kind.is_empty() { colleague.kind.clone() } else { kind.to_string() };
    let description: String = task.chars().take(40).collect();
    let chat = app.id;
    let started = match &app.agent {
        Some(agent) => agent.background(&kind, &colleague.name, &description, prompt),
        None => return app.error("A turn is running: stop it first (Esc)."),
    };
    match started {
        Some(job) => {
            app.errands.push(Errand { chat, job, colleague: colleague.name.clone(), task: task.into(), talk });
            app.info(format!("{} is on it (#{job}).", colleague.name));
        }
        None => app.error(format!("No agent type '{kind}'.")),
    }
}

/// Called when a background job ends: a colleague's round is kept and learned from.
pub(crate) fn job_ended(app: &mut App, chat: u64, job: usize) {
    let Some(at) = app.errands.iter().position(|e| e.chat == chat && e.job == job) else { return };
    let errand = app.errands.remove(at);
    let Some(chat_at) = app.chats.iter().position(|c| c.id == chat) else { return };
    let Some(found) = app.chats[chat_at].jobs.list().into_iter().find(|j| j.id == job) else { return };
    let JobState::Finished(answer) = found.state else { return };
    let all = Colleagues::new(&settings::home());
    let folder = app.root.display().to_string();
    if all.record(&errand.colleague, &folder, &errand.task, &answer, &app.shield).is_err() {
        return;
    }
    if errand.talk {
        let talk = format!("{}\nUser: {}\nYou: {answer}\n", all.talk(&errand.colleague), errand.task);
        let _ = all.set_talk(&errand.colleague, &app.shield.mask(&talk));
        app.chats[chat_at].push(crate::app::Entry::Info(format!("{}: {answer}", errand.colleague)));
    }
    distill(app, &errand.colleague, None, None);
}

/// `model` is another model of the provider in use.
fn distill(app: &mut App, name: &str, from: Option<u64>, model: Option<&str>) {
    let provider = match model {
        None => app.aside.clone(),
        Some(model) => match crate::app::provider_for(&app.provider_id, Some(model), None, &app.router, &app.settings) {
            Ok(provider) => app.wrapped(&app.provider_id, provider),
            Err(e) => return app.error(e),
        },
    };
    let (say, shield, name) = (reporter(app), app.shield.clone(), name.to_string());
    tokio::spawn(async move {
        let all = Colleagues::new(&settings::home());
        say(all.distill(&name, from, provider.as_ref(), &shield).await);
    });
}

fn colleagues(app: &mut App, rest: &[&str], argument: &str) {
    let all = Colleagues::new(&settings::home());
    let report = |app: &mut App, done: Result<String, String>| match done {
        Ok(text) => app.info(text),
        Err(e) => app.error(e),
    };
    match rest {
        [] => {
            let list = all.list();
            let mut text = if list.is_empty() {
                "No colleagues yet. Start a named worker (/swarm), then /colleagues keep WORKER.\n".to_string()
            } else {
                list.iter()
                    .map(|c| {
                        let frozen = if c.frozen { " · frozen" } else { "" };
                        format!("  {} ({}) · {} rounds, {} learned{frozen}\n", c.name, c.kind, c.rounds, c.distilled)
                    })
                    .collect()
            };
            text.push_str("keep · bring · ask · talk · release · open · rename · forget · freeze · unfreeze · distill");
            app.info(text);
        }
        ["keep", worker, new @ ..] => {
            let found = app.jobs.list().into_iter().find(|j| j.name.eq_ignore_ascii_case(worker) || j.id.to_string() == *worker);
            let Some(job) = found else { return app.error("No such worker: /tasks lists them.") };
            let name = new.first().map_or(job.name.clone(), |n| n.to_string());
            match all.keep(&name, &job.kind) {
                Ok(colleague) => {
                    if let JobState::Finished(answer) = &job.state {
                        let folder = app.root.display().to_string();
                        let _ = all.record(&colleague.name, &folder, &job.description, answer, &app.shield);
                        distill(app, &colleague.name, None, None);
                    }
                    app.info(format!("{} is now a colleague.", colleague.name));
                }
                Err(e) => app.error(e),
            }
        }
        ["bring", name, ..] => {
            let task = after(argument, 2);
            let task = if task.is_empty() { "Say you are ready, in one line.".to_string() } else { task };
            send_out(app, name, &task, "", false);
        }
        ["ask", name, _, ..] => send_out(app, name, &after(argument, 2), "explore", false),
        ["talk", name, "--new", _, ..] => {
            let _ = all.set_talk(name, "");
            send_out(app, name, &after(argument, 3), "explore", true);
        }
        ["talk", name, _, ..] => send_out(app, name, &after(argument, 2), "explore", true),
        ["release", name] => {
            let running = app.jobs.list().into_iter().find(|j| j.name.eq_ignore_ascii_case(name) && j.state == JobState::Running);
            match running {
                Some(job) if app.jobs.stop(job.id) => app.info(format!("{name} was released.")),
                _ => app.error("That colleague is not working."),
            }
        }
        ["open", name] => {
            let done = all.find(name).map(|c| {
                let past: String = all
                    .past(&c.name)
                    .iter()
                    .rev()
                    .take(5)
                    .map(|r| format!("  round {} · {}\n", r.seq, r.task.chars().take(70).collect::<String>()))
                    .collect();
                format!("{}\n\n{}\n{past}", c.name, all.experience(&c.name))
            });
            report(app, done);
        }
        ["rename", old, "to", new] => report(app, all.rename(old, new).map(|n| format!("Now called {n}."))),
        ["forget", name] => report(app, all.forget(name).map(|n| format!("{n} was forgotten."))),
        ["freeze", name] => report(app, all.set_frozen(name, true).map(|_| "Frozen.".to_string())),
        ["unfreeze", name] => report(app, all.set_frozen(name, false).map(|_| "Unfrozen.".to_string())),
        ["distill", name, options @ ..] => {
            let (mut from, mut model, mut words) = (None, None, options.iter());
            while let Some(word) = words.next() {
                match *word {
                    "from" => {
                        // `from 3` and `from round 3` say the same.
                        let number = words.next().filter(|w| **w != "round").or_else(|| words.next());
                        match number.and_then(|n| n.parse().ok()) {
                            Some(n) => from = Some(n),
                            None => return app.error("/colleagues distill NAME from round N"),
                        }
                    }
                    "on" => model = words.next().copied(),
                    _ => return app.error("/colleagues distill NAME [from round N] [on MODEL]"),
                }
            }
            distill(app, name, from, model)
        }
        _ => app.error("/colleagues: see /colleagues"),
    }
}

fn peers(app: &mut App, rest: &[&str], argument: &str) {
    let Some(peers) = &app.peers else {
        return app.info("This session is not announced to the others.");
    };
    match rest {
        [] => {
            let others = peers.others();
            let mut text = format!("This session: {} [{}]\n", peers.me.name, peers.me.id);
            if others.is_empty() {
                text.push_str("No other Stabia is open.");
            }
            for p in others {
                text.push_str(&format!("  {} [{}] · {}\n", p.name, p.id, p.folder));
            }
            app.info(text);
        }
        ["send", to, _, ..] => match peers.send(to, &after(argument, 2)) {
            Ok(name) => app.info(format!("Left for {name}.")),
            Err(e) => app.error(e),
        },
        _ => app.error("/peers [send ID|NAME MESSAGE]"),
    }
}
