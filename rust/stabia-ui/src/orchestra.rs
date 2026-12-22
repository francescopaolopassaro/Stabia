//! `/tpm`, `/watchdog`, `/bots`, `/swarm`, `/team`: the rate limit, the requests being watched,
//! and many agents at work.

use stabia_core::agents::background::JobState;
use stabia_core::agents::bots::{split, Bots, TEMPLATES};
use stabia_core::agents::team::Status;
use stabia_core::llm::guard::{Limit, Monitor};

use crate::app::App;
use crate::settings;

pub(crate) fn run(app: &mut App, command: &str, rest: &[&str], argument: &str) -> bool {
    match command {
        "/tpm" => tpm(app, rest),
        "/watchdog" => watchdog(app),
        "/bots" => bots(app, rest, argument),
        "/swarm" => swarm(app, argument),
        "/team" => team(app, argument),
        _ => return false,
    }
    true
}

fn tpm(app: &mut App, rest: &[&str]) {
    let tpm = &app.guard.tpm;
    let done = match rest {
        [] => {
            let config = tpm.config();
            let mut text = format!(
                "TPM {} · window {} s · general limit {} calls, {} tokens\n",
                if config.enabled { "on" } else { "off" },
                config.window_seconds,
                config.max_per_minute,
                config.max_tokens_per_window
            );
            for (name, limit) in &config.providers {
                let state = if limit.enabled { "limited" } else { "free" };
                text.push_str(&format!("  {name}: {state} · {} calls, {} tokens (0 = general)\n", limit.calls, limit.tokens));
            }
            for u in tpm.usage() {
                text.push_str(&format!(
                    "  {} now: {} calls, {} tokens · total {} calls, {} tokens\n",
                    u.provider, u.calls_in_window, u.tokens_in_window, u.total_calls, u.total_tokens
                ));
            }
            text.push_str("/tpm PROVIDER CALLS TOKENS · /tpm PROVIDER off · /tpm on|off · /tpm window S · /tpm reset");
            return app.info(text);
        }
        ["on"] => tpm.change(|c| c.enabled = true),
        ["off"] => tpm.change(|c| c.enabled = false),
        ["reset"] => {
            tpm.reset();
            Ok(())
        }
        ["window", seconds] => match seconds.parse() {
            Ok(seconds) => tpm.change(|c| c.window_seconds = seconds),
            Err(_) => Err("/tpm window SECONDS (10-300)".into()),
        },
        [provider, "off"] => tpm.change(|c| {
            c.providers.entry(provider.to_string()).or_default().enabled = false;
        }),
        [provider, calls, tokens] => match (calls.parse(), tokens.parse()) {
            (Ok(calls), Ok(tokens)) => tpm.change(|c| {
                c.providers.insert(provider.to_string(), Limit { enabled: true, calls, tokens });
            }),
            _ => Err("/tpm PROVIDER CALLS TOKENS (0 = the general limit)".into()),
        },
        _ => Err("/tpm [on|off|reset|window S|PROVIDER CALLS TOKENS|PROVIDER off]".into()),
    };
    match done {
        Ok(()) => app.info("TPM updated."),
        Err(e) => app.error(e),
    }
}

pub(crate) fn monitor_line(m: &Monitor) -> String {
    let active = m.status == "active";
    let time = if active {
        format!(
            "{}s, {}s left",
            m.started.elapsed().as_secs(),
            m.deadline.saturating_duration_since(std::time::Instant::now()).as_secs()
        )
    } else {
        format!("{}s", m.last_activity.duration_since(m.started).as_secs())
    };
    let state = if active { m.phase.as_str() } else { m.status };
    let again = if m.attempt > 1 { format!(" · attempt {}", m.attempt) } else { String::new() };
    format!("{} · {state} · {time}{again}", m.label)
}

fn watchdog(app: &mut App) {
    let dog = &app.guard.watchdog;
    let mut text = String::from("Being watched\n");
    let active = dog.active();
    if active.is_empty() {
        text.push_str("  nothing\n");
    }
    for m in &active {
        text.push_str(&format!("  {}\n", monitor_line(m)));
    }
    text.push_str("Latest\n");
    for m in dog.recent().iter().take(8) {
        text.push_str(&format!("  {}\n", monitor_line(m)));
    }
    app.info(text.trim_end().to_string());
}

const BOTS_HELP: &str = "\
/bots templates · new TEMPLATE [HANDLE] · show HANDLE · rm HANDLE
/bots set HANDLE instructions|purpose|job|cron TEXT
/bots run HANDLE [REQUEST]          no request: its job, or the last one
/bots swarm H1,H2 [TASK]            the same task to several at once
/bots split H1,H2 FILE.md TASK      one section of the document per bot, in turn";

fn bots(app: &mut App, rest: &[&str], argument: &str) {
    let store = Bots::new(&settings::home());
    // What follows the first `words` words, spaces kept.
    let after = |words: usize| {
        let mut text = argument.trim_start();
        for _ in 0..words {
            text = text.split_once(char::is_whitespace).map_or("", |p| p.1).trim_start();
        }
        text.trim()
    };
    match rest {
        [] => {
            let lines: Vec<String> = store.load().iter().map(|b| format!("  @{} — {}", b.handle, b.purpose)).collect();
            app.info(if lines.is_empty() { BOTS_HELP.to_string() } else { format!("{}\n{BOTS_HELP}", lines.join("\n")) });
        }
        ["templates"] => {
            let lines: Vec<String> = TEMPLATES.iter().map(|t| format!("  {:<11} {}", t.id, t.purpose)).collect();
            app.info(lines.join("\n"));
        }
        ["new", template] | ["new", template, _] => match store.create(template, rest.get(2).copied()) {
            Ok(bot) => app.info(format!("Bot '{}' created. /bots run {} REQUEST", bot.handle, bot.handle)),
            Err(e) => app.error(e),
        },
        ["show", handle] => match store.find(handle) {
            Some(b) => app.info(format!(
                "{} (@{})\n{}\n\nInstructions\n{}\n\nJob: {}\nCron: {} (kept, not run by itself)\nWork folder: {}",
                b.name,
                b.handle,
                b.purpose,
                b.instructions,
                b.job,
                b.cron,
                store.work_folder(&b.handle).display()
            )),
            None => app.error("No such bot."),
        },
        ["rm", handle] => {
            let Some(bot) = store.find(handle) else {
                return app.error("No such bot.");
            };
            let mut all = store.load();
            all.retain(|b| b.handle != bot.handle);
            match store.save(&all) {
                Ok(()) => app.info(format!("Bot '{}' removed; its work folder is kept.", bot.handle)),
                Err(e) => app.error(e),
            }
        }
        ["set", handle, field, _, ..] => {
            let Some(bot) = store.find(handle) else {
                return app.error("No such bot.");
            };
            let value = after(3).to_string();
            let mut all = store.load();
            let Some(found) = all.iter_mut().find(|b| b.handle == bot.handle) else {
                return;
            };
            match *field {
                "instructions" => found.instructions = value,
                "purpose" => found.purpose = value,
                "job" => found.job = value,
                "cron" => found.cron = value,
                _ => return app.error("Fields: instructions, purpose, job, cron."),
            }
            match store.save(&all) {
                Ok(()) => app.info(format!("@{}: {field} saved.", bot.handle)),
                Err(e) => app.error(e),
            }
        }
        ["run", handle, ..] => dispatch(app, &store, &[handle], after(2)),
        ["swarm", handles, ..] => {
            let handles: Vec<&str> = handles.split(',').filter(|h| !h.is_empty()).collect();
            dispatch(app, &store, &handles, after(2));
        }
        ["split", handles, file, _, ..] => {
            let handles: Vec<&str> = handles.split(',').filter(|h| !h.is_empty()).collect();
            let Ok(text) = std::fs::read_to_string(app.root.join(file)) else {
                return app.error(format!("Cannot read {file}."));
            };
            let task = after(3).to_string();
            let parts = split(&text);
            let total = parts.len();
            for (i, (title, body)) in parts.into_iter().enumerate() {
                let request = format!("{task}\n\n--- {}/{total}: {title} ---\n\n{body}", i + 1);
                dispatch(app, &store, &[handles[i % handles.len().max(1)]], &request);
            }
        }
        _ => app.info(BOTS_HELP),
    }
}

/// Runs the bots whose schedule holds this minute.
pub(crate) fn run_scheduled(app: &mut App, now: chrono::DateTime<chrono::Local>) {
    // Tests must not start the user's bots.
    if cfg!(test) {
        return;
    }
    let store = Bots::new(&settings::home());
    for bot in store.load() {
        if stabia_core::agents::cron::matches(&bot.cron, now) == Some(true) {
            dispatch(app, &store, &[bot.handle.as_str()], "");
        }
    }
}

/// Starts each bot in the background on `request`.
fn dispatch(app: &mut App, store: &Bots, handles: &[&str], request: &str) {
    let found: Option<Vec<_>> = handles.iter().map(|h| store.find(h)).collect();
    let Some(found) = found.filter(|f| !f.is_empty()) else {
        return app.error(format!("Unknown bot in: {}", handles.join(",")));
    };
    let mut jobs = Vec::new();
    for bot in found {
        let Some(request) = Bots::request(&bot, request) else {
            return app.error(format!("'{0}' has no request: give one, or /bots set {0} job TEXT.", bot.handle));
        };
        jobs.push((bot.handle, request));
    }
    for (handle, request) in jobs {
        match store.brief(&handle, &request) {
            Ok(brief) => {
                let first: String = request.lines().next().unwrap_or_default().chars().take(50).collect();
                app.start_named("general", &handle, &format!("{handle}: {first}"), brief);
            }
            Err(e) => app.error(e),
        }
    }
}

/// With a goal, asks the lead to fan it out; without one, shows who is working on what.
fn swarm(app: &mut App, goal: &str) {
    if !goal.is_empty() {
        let briefing = format!(
            "Do this with a swarm of workers: {goal}\n\nSplit it into independent parts that do not edit the same \
             files. Call team_create with those parts as tasks, then start one background worker per part with the \
             task tool (give each a name, and tell each to claim its task with team_task, mark it completed, and \
             report). Do not wait by repeating checks: their answers reach you as messages. When all are in, verify \
             the whole, then team_delete and report."
        );
        return app.ask_agent(briefing, format!("/swarm {goal}"));
    }
    let jobs = app.jobs.list();
    let mut text = format!("Workers · {} running\n", app.jobs.running());
    for j in &jobs {
        let state = match j.state {
            JobState::Running => "running",
            JobState::Finished(_) => "done",
            JobState::Failed(_) => "failed",
            JobState::Stopped => "stopped",
        };
        text.push_str(&format!("  {:<14} {state:<8} {}\n", j.name, j.description));
    }
    let (name, tasks) = app.board.view();
    if !name.is_empty() {
        let done = tasks.iter().filter(|t| t.status == Status::Done).count();
        text.push_str(&format!("Team {name} · {done} of {} done\n", tasks.len()));
        for line in app.board.lines() {
            text.push_str(&format!("  {line}\n"));
        }
    }
    text.push_str("/swarm GOAL fans a goal out · /tasks output N · /tasks stop N");
    app.info(text);
}

/// Planner, builders, reviewer and tester, until the build and the tests pass.
fn team(app: &mut App, goal: &str) {
    if goal.is_empty() {
        return swarm(app, "");
    }
    let briefing = format!(
        "Run a team on this: {goal}\n\n1. Start a planner (task tool, type planner) and write its plan to plan.md. \
         2. team_create with the plan's steps as tasks, with blocked_by where one needs another. 3. Start builder \
         workers in the background, each named, taking tasks with team_task; never two on the same file. 4. When \
         they end, start a reviewer and a tester (types review and test). 5. Fix what they find and repeat until \
         the build and the tests pass, or say exactly why they cannot. Then team_delete and report."
    );
    app.ask_agent(briefing, format!("/team {goal}"));
}
