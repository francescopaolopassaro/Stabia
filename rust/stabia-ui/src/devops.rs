//! `/git`, `/ops`, `/failover`, `/errors`, `/unload`, `/decisionmodels`.

use stabia_core::tools::ops::{self, Operation, Risk};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use crate::app::{App, Msg};
use crate::settings;

const GIT_HELP: &str = "/git [ANY GIT ARGUMENTS] — runs git in this folder; without arguments, the status.\n\
    e.g. /git log --oneline -20 · /git add -A · /git commit -m \"message\" · /git pull · /git push";

pub(crate) fn run(app: &mut App, command: &str, rest: &[&str], argument: &str) -> bool {
    match command {
        "/git" => git(app, argument),
        "/ops" => operations(app, argument),
        "/failover" => failover(app, argument),
        "/errors" => match rest.first() {
            Some(&"clear") => {
                app.model_errors.clear();
                app.info("Error list cleared.");
            }
            _ if app.model_errors.is_empty() => app.info("No model errors."),
            _ => {
                let said = app.model_errors.join("\n");
                app.info(said);
            }
        },
        "/unload" => {
            stabia_core::llm::providers::unload_local_models();
            app.info("The local model is being freed; the next request loads it again.");
        }
        _ => return false,
    }
    true
}

/// Words of a line; quotes keep spaces together.
fn words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => (quote, any) = (Some(c), true),
            None if c.is_whitespace() => {
                if any || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                any = false;
            }
            None => word.push(c),
        }
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    words
}

fn say(tx: &UnboundedSender<Msg>, outcome: Result<String, String>) {
    let _ = tx.send(match outcome {
        Ok(text) if text.is_empty() => Msg::Info("done".into()),
        Ok(text) => Msg::Info(text),
        Err(text) => Msg::Error(text),
    });
}

/// The user's own git line: no shell, no pager, no prompt and no editor.
fn git(app: &mut App, argument: &str) {
    let mut args = words(argument);
    match args.first().map(String::as_str) {
        Some("help") => return app.info(GIT_HELP),
        None => args = vec!["status".into(), "-sb".into()],
        _ => {}
    }
    let (tx, root) = (app.tx.clone(), app.root.clone());
    tokio::spawn(async move { say(&tx, ops::run_program("git", &args, &root).await) });
}

/// The parameters a template names, with their defaults, and whether each may be left out.
fn parameters(template: &str) -> Vec<(String, Option<String>, bool)> {
    let mut found: Vec<(String, Option<String>, bool)> = Vec::new();
    let (mut optional, mut rest) = (0i32, template);
    while let Some(at) = rest.find(['[', ']', '<']) {
        match rest.as_bytes()[at] {
            b'[' => optional += 1,
            b']' => optional -= 1,
            _ => {
                if let Some(end) = rest[at..].find('>') {
                    let inside = &rest[at + 1..at + end];
                    let (name, default) = match inside.split_once('=') {
                        Some((name, default)) => (name, Some(default.to_string())),
                        None => (inside, None),
                    };
                    if !found.iter().any(|p| p.0 == name) {
                        found.push((name.to_string(), default, optional > 0));
                    }
                    rest = &rest[at + end + 1..];
                    continue;
                }
            }
        }
        rest = &rest[at + 1..];
    }
    found
}

async fn ask(tx: &UnboundedSender<Msg>, chat: u64, question: &str, options: &[String]) -> Option<String> {
    let (reply, answer) = oneshot::channel();
    tx.send(Msg::Question(chat, question.to_string(), options.to_vec(), reply)).ok()?;
    answer.await.ok().flatten().map(|a| a.trim().to_string())
}

/// Asks before anything that changes, then runs.
async fn perform(tx: UnboundedSender<Msg>, chat: u64, op: Operation, values: serde_json::Map<String, serde_json::Value>, root: std::path::PathBuf) {
    let args = serde_json::json!({"action": "run", "operation": op.id, "params": values});
    let (program, arguments) = match ops::command(&op, &ops::values(&args)) {
        Ok(made) => made,
        Err(e) => return say(&tx, Err(e)),
    };
    if op.risk != Risk::Read {
        let warning = if op.risk == Risk::Destructive { " It can destroy data." } else { "" };
        let question = format!("Run `{program} {}`?{warning}", arguments.join(" "));
        if ask(&tx, chat, &question, &["Yes".into(), "No".into()]).await.as_deref() != Some("Yes") {
            return say(&tx, Ok("Not run.".into()));
        }
    }
    say(&tx, ops::call(&args, &root).await);
}

/// The guided way: category, operation, its values.
async fn wizard(tx: UnboundedSender<Msg>, chat: u64, root: std::path::PathBuf) {
    let all = ops::all();
    let mut categories: Vec<String> = all.iter().map(|o| o.category.to_string()).collect();
    let mut seen = std::collections::HashSet::new();
    categories.retain(|c| seen.insert(c.clone()));
    let Some(category) = ask(&tx, chat, "What are you working on?", &categories).await else { return };
    let listed: Vec<String> = all.iter().filter(|o| o.category == category).map(|o| format!("{} — {}", o.id, o.summary)).collect();
    let Some(picked) = ask(&tx, chat, "Which operation?", &listed).await else { return };
    let Some(op) = picked.split_whitespace().next().and_then(ops::find) else {
        return say(&tx, Err("no such operation".into()));
    };
    let mut values = serde_json::Map::new();
    for (name, default, optional) in parameters(op.template) {
        let hint = match (&default, optional) {
            (Some(d), _) => format!("{name}? (empty: {d})"),
            (None, true) => format!("{name}? (may be left empty)"),
            (None, false) => format!("{name}?"),
        };
        let Some(answer) = ask(&tx, chat, &hint, &[]).await else { return };
        if !answer.is_empty() {
            values.insert(name, answer.into());
        }
    }
    perform(tx, chat, op, values, root).await;
}

fn operations(app: &mut App, argument: &str) {
    let (tx, chat, root) = (app.tx.clone(), app.id, app.root.clone());
    let args = words(argument);
    match args.first().map(String::as_str) {
        None => {
            tokio::spawn(wizard(tx, chat, root));
        }
        Some("list" | "search") => {
            let query = args[1..].join(" ");
            let known = ops::all().iter().any(|o| o.category.eq_ignore_ascii_case(&query));
            let asked = if known { serde_json::json!({"category": query}) } else { serde_json::json!({"query": query}) };
            tokio::spawn(async move { say(&tx, ops::call(&asked, &root).await) });
        }
        Some("run") => {
            let Some(op) = args.get(1).and_then(|id| ops::find(id)) else {
                return app.error("/ops run ID name=value …  (/ops list shows the ids)");
            };
            let values = args[2..].iter().filter_map(|w| w.split_once('=')).map(|(k, v)| (k.to_string(), v.into())).collect();
            tokio::spawn(perform(tx, chat, op, values, root));
        }
        _ => app.info("/ops (guided) · /ops list [WORDS] · /ops run ID name=value [host=user@server]"),
    }
}

/// The saved providers tried, in order, when the one in use fails before answering.
fn failover(app: &mut App, argument: &str) {
    let chain: Vec<String> = match argument.split_once(' ') {
        Some(("set", names)) => names.split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).collect(),
        _ if argument == "off" => Vec::new(),
        _ => {
            let said = match app.settings.failover.as_slice() {
                [] => "No failover: a failing provider stops the turn. /failover set a,b,c".into(),
                chain => format!("Failover: {}", chain.join(" → ")),
            };
            return app.info(said);
        }
    };
    if let Some(unknown) = chain.iter().find(|n| *n != "free-router" && !app.settings.providers.contains_key(n.as_str())) {
        return app.error(format!("No saved provider named '{unknown}' (/providers)."));
    }
    let said = if chain.is_empty() { "Failover off.".into() } else { format!("Failover: {}", chain.join(" → ")) };
    let saved = chain.clone();
    crate::admin::change(app, &settings::home(), move |s| s.failover = saved.clone(), said);
    // The conversation in front takes it at once.
    let (id, model, level) = (app.provider_id.clone(), app.model.clone(), app.thinking.clone());
    let model = (id != "free-router").then_some(model.as_str());
    let _ = app.switch_model(&id, model, level.as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_templates_are_read() {
        assert_eq!(words(r#"commit -m "a b" --author='x y' """#), ["commit", "-m", "a b", "--author=x y", ""]);
        assert_eq!(
            parameters("docker logs <name> [--tail <lines=50>]"),
            [("name".to_string(), None, false), ("lines".to_string(), Some("50".into()), true)]
        );
    }
}
