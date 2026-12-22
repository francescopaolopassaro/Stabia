//! Kodinn's operations catalogue and its runner. An operation is a template of arguments:
//! `[...]` is left out when a value in it is missing, `<name=default>` is a parameter. Nothing
//! goes through a shell here; over SSH every argument is quoted.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;

const CATALOGUE: &str = include_str!("../ops_catalog.txt");
const TIMEOUT: Duration = Duration::from_secs(600);
const OUTPUT: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Read,
    Change,
    Destructive,
}

#[derive(Debug)]
pub struct Operation {
    pub category: &'static str,
    pub id: &'static str,
    pub risk: Risk,
    pub summary: &'static str,
    pub template: &'static str,
    head: Option<usize>,
    tail: Option<usize>,
}

pub fn all() -> Vec<Operation> {
    CATALOGUE
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(5, '|').map(str::trim);
            let (category, id, risk, summary, mut template) =
                (parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?);
            let (mut head, mut tail) = (None, None);
            if let Some((command, tags)) = template.split_once(" @head").map(|(c, t)| (c, format!("head{t}")))
                .or_else(|| template.split_once(" @tail").map(|(c, t)| (c, format!("tail{t}"))))
            {
                for tag in tags.split([' ', '@']) {
                    head = head.or_else(|| tag.strip_prefix("head=").and_then(|n| n.parse().ok()));
                    tail = tail.or_else(|| tag.strip_prefix("tail=").and_then(|n| n.parse().ok()));
                }
                template = command.trim();
            }
            let risk = match risk {
                "r" => Risk::Read,
                "d" => Risk::Destructive,
                _ => Risk::Change,
            };
            Some(Operation { category, id, risk, summary, template, head, tail })
        })
        .collect()
}

pub fn find(id: &str) -> Option<Operation> {
    all().into_iter().find(|o| o.id.eq_ignore_ascii_case(id.trim()))
}

/// Words of a template: quoted text and `[groups]` stay together.
fn tokens(template: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut word = String::new();
    let (mut depth, mut quote) = (0i32, None);
    for c in template.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '"') => quote = Some('"'),
            (None, '[') => {
                depth += 1;
                word.push(c);
            }
            (None, ']') => {
                depth -= 1;
                word.push(c);
            }
            (None, c) if c.is_whitespace() && depth == 0 => {
                if !word.is_empty() {
                    found.push(std::mem::take(&mut word));
                }
            }
            (None, c) => word.push(c),
        }
    }
    if !word.is_empty() {
        found.push(word);
    }
    found
}

/// Fills the `<name=default>` places of one token; `None` when one has no value.
fn fill(token: &str, values: &HashMap<String, String>) -> Option<(String, bool)> {
    let mut out = String::new();
    let mut rest = token;
    let mut from_value = false;
    while let Some(start) = rest.find('<') {
        let Some(end) = rest[start..].find('>').map(|e| start + e) else { break };
        let inside = &rest[start + 1..end];
        let (name, default) = inside.split_once('=').map_or((inside, None), |(n, d)| (n, Some(d)));
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
            out.push_str(&rest[..=start]);
            rest = &rest[start + 1..];
            continue;
        }
        out.push_str(&rest[..start]);
        match values.get(name).filter(|v| !v.is_empty()) {
            Some(value) => {
                from_value |= start == 0 && out.is_empty();
                out.push_str(value);
            }
            None => out.push_str(default?),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Some((out, from_value))
}

fn quote(word: &str) -> String {
    if !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./~-".contains(c)) {
        word.into()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// The program and arguments of an operation with these values.
pub fn command(op: &Operation, values: &HashMap<String, String>) -> Result<(String, Vec<String>), String> {
    if values.values().any(|v| v.chars().any(|c| c < ' ' && c != '\t')) {
        return Err("a value contains control characters".into());
    }
    let mut words = Vec::new();
    for token in tokens(op.template) {
        let optional = token.starts_with('[') && token.ends_with(']');
        let inner = if optional { tokens(&token[1..token.len() - 1]) } else { vec![token] };
        let filled: Option<Vec<(String, bool)>> = inner.iter().map(|t| fill(t, values)).collect();
        match filled {
            Some(filled) => {
                for (word, from_value) in filled {
                    // A value can never turn into an option.
                    if from_value && word.starts_with('-') {
                        return Err(format!("'{word}' looks like an option, not a value"));
                    }
                    words.push(word);
                }
            }
            None if optional => {}
            None => return Err(format!("a value is missing: {}", op.template)),
        }
    }
    let value = |key: &str| values.get(key).map(String::as_str).unwrap_or_default();
    let sudo = matches!(value("sudo"), "true" | "yes");
    let host = value("host");
    let native = words.first().is_some_and(|w| w == "@native");
    if !host.is_empty() && op.id != "ssh.run" && !native {
        if host.starts_with('-') || !host.chars().all(|c| c.is_ascii_alphanumeric() || "._@-".contains(c)) {
            return Err("host must look like user@server".into());
        }
        let prefix = if sudo { "sudo -n " } else { "" };
        let remote = format!("{prefix}{}", words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" "));
        let mut args: Vec<String> = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15"].map(String::from).to_vec();
        for (flag, key) in [("-i", "key"), ("-p", "ssh_port")] {
            if !value(key).is_empty() && !value(key).starts_with('-') {
                args.push(flag.into());
                args.push(value(key).into());
            }
        }
        args.push(host.into());
        args.push(remote);
        return Ok(("ssh".into(), args));
    }
    if sudo && !native {
        words.splice(0..0, ["sudo".to_string(), "-n".to_string()]);
    }
    if words.is_empty() {
        return Err("empty command".into());
    }
    let program = words.remove(0);
    Ok((program, words))
}

/// Runs a program with these arguments, never through a shell.
pub async fn run_program(program: &str, args: &[String], root: &Path) -> Result<String, String> {
    let mut command = tokio::process::Command::new(program);
    command.args(args).current_dir(root).stdin(Stdio::null()).kill_on_drop(true);
    command.env("GIT_PAGER", "cat").env("GH_PAGER", "cat").env("GH_PROMPT_DISABLED", "1").env("GIT_TERMINAL_PROMPT", "0").env("GIT_EDITOR", "true");
    let output = tokio::time::timeout(TIMEOUT, command.output())
        .await
        .map_err(|_| format!("stopped after {} s", TIMEOUT.as_secs()))?
        .map_err(|e| format!("'{program}' could not be run here: {e}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    let text: String = text.trim().chars().take(OUTPUT).collect();
    if output.status.success() {
        Ok(text)
    } else {
        Err(format!("{program} ended with {}: {text}", output.status.code().unwrap_or(-1)))
    }
}

/// `params` as text values.
pub fn values(args: &Value) -> HashMap<String, String> {
    args["params"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string)))
        .collect()
}

pub async fn call(args: &Value, root: &Path) -> Result<String, String> {
    let text = |key: &str| args[key].as_str().unwrap_or_default();
    if text("action") != "run" {
        let (category, query) = (text("category"), text("query").to_lowercase());
        let all = all();
        if category.is_empty() && query.is_empty() {
            let mut categories: Vec<&str> = all.iter().map(|o| o.category).collect();
            let mut seen = std::collections::HashSet::new();
            categories.retain(|c| seen.insert(*c));
            return Ok(format!("categories: {}. List one with category, or search with query.", categories.join(", ")));
        }
        let found: Vec<String> = all
            .iter()
            .filter(|o| category.is_empty() || o.category.eq_ignore_ascii_case(category))
            .filter(|o| {
                let haystack = format!("{} {} {}", o.id, o.summary, o.template).to_lowercase();
                query.split_whitespace().all(|w| haystack.contains(w))
            })
            .take(60)
            .map(|o| format!("{} [{:?}] {} :: {}", o.id, o.risk, o.summary, o.template))
            .collect();
        return Ok(if found.is_empty() { "nothing matches".into() } else { found.join("\n") });
    }
    let op = find(text("operation")).ok_or("unknown operation: action=list shows the ids")?;
    let values = values(args);
    let (program, arguments) = command(&op, &values)?;
    if program == "@native" {
        super::native::local_only(&values)?;
        return super::native::run(&arguments, root).await;
    }
    let output = run_program(&program, &arguments, root).await?;
    let mut lines: Vec<&str> = output.lines().collect();
    if let Some(head) = op.head {
        lines.truncate(head);
    }
    if let Some(tail) = op.tail {
        lines.drain(..lines.len().saturating_sub(tail));
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_builds_commands_that_values_cannot_bend() {
        assert!(all().len() > 150);
        let values = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
        let status = find("git.status").unwrap();
        assert_eq!(command(&status, &values(&[])).unwrap(), ("git".into(), vec!["status".into()]));
        let (program, args) = command(&status, &values(&[("host", "me@box")])).unwrap();
        assert_eq!((program.as_str(), args.last().unwrap().as_str()), ("ssh", "git status"));
        assert!(command(&status, &values(&[("host", "-oProxyCommand=x")])).is_err());
        let sample = Operation {
            category: "t", id: "t.t", risk: Risk::Read, summary: "", template: "run <name> [--tag <tag>]", head: None, tail: None,
        };
        assert!(command(&sample, &values(&[])).is_err());
        assert!(command(&sample, &values(&[("name", "--force")])).is_err());
        assert_eq!(command(&sample, &values(&[("name", "a b")])).unwrap().1, ["a b"]);
    }
}
