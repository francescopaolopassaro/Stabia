//! The agent's further tools, after Kodinn CLI's: sleep, web search, notify, send_file,
//! notebook_edit, github, ops and computer.

pub mod computer;
pub mod dev;
pub mod lsp;
pub mod native;
pub mod ops;
pub mod preview;
pub mod sandbox;
#[cfg(windows)]
mod sandbox_windows;
pub mod schema;
pub mod web;
pub mod worktree;

use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use crate::llm::ToolDefinition;

pub const SLEEP: &str = "sleep";
pub const WEB_SEARCH: &str = "web_search";
pub const NOTIFY: &str = "notify";
pub const SEND_FILE: &str = "send_file";
pub const NOTEBOOK: &str = "notebook_edit";
pub const GITHUB: &str = "github";
pub const OPS: &str = "ops";
pub const COMPUTER: &str = "computer";
pub const BUILD: &str = "build";
pub const TEST: &str = "test";
pub const GIT: &str = "git";
/// The longest one sleep.
const MOST_SECONDS: u64 = 600;

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: description.into(),
        parameters: json!({"type": "object", "properties": properties, "required": required}),
    }
}

pub fn is_extra(name: &str) -> bool {
    [SLEEP, WEB_SEARCH, NOTIFY, SEND_FILE, NOTEBOOK, GITHUB, OPS, COMPUTER, BUILD, TEST, GIT].contains(&name)
}

pub fn definitions() -> Vec<ToolDefinition> {
    let text = json!({"type": "string"});
    let mut all = vec![
        tool(SLEEP, "Wait, for something that takes time (a server starting, a deploy). 1 to 600 seconds.",
             json!({"seconds": {"type": "integer"}, "reason": text}), &["seconds"]),
        tool(WEB_SEARCH, "Search the web. Returns titles, addresses and snippets; read a page with http_get.",
             json!({"query": text, "count": {"type": "integer"}}), &["query"]),
        tool(NOTIFY, "Tell the user something that should not wait for the end of the turn (rings the terminal).",
             json!({"message": text}), &["message"]),
        tool(SEND_FILE, "Hand the user a file of this project you made or they asked for.",
             json!({"path": text, "note": text}), &["path"]),
        tool(NOTEBOOK, "Edit a Jupyter notebook by cell: replace, insert (before index; past the end appends) or delete.",
             json!({"path": text, "action": {"type": "string", "enum": ["replace", "insert", "delete"]},
                    "index": {"type": "integer"}, "source": text, "cell_type": {"type": "string", "enum": ["code", "markdown"]}}),
             &["path", "action", "index"]),
        tool(GITHUB, "GitHub through the gh CLI. operation: pr_view NUMBER, pr_diff, pr_list, pr_checks, pr_comment BODY, \
             issue_view, issue_list, issue_comment, issue_create TITLE BODY. NUMBER may be a URL or branch. Comments and new \
             issues are visible to others.",
             json!({"operation": text, "number": text, "title": text, "body": text}), &["operation"]),
        tool(OPS, "Ready-made operations: git, systemd, web servers, Docker, Kubernetes, builds, databases, cloud deploys, \
             diagnostics. action=list (category or query) shows ids and parameters; action=run runs one with params. \
             host=user@server runs it over SSH. Never a shell: values are arguments.",
             json!({"action": {"type": "string", "enum": ["list", "run"]}, "category": text, "query": text,
                    "operation": text, "params": {"type": "object"}}), &["action"]),
    ];
    all.push(tool(BUILD, "Build the project (detects .NET, Rust, Python, Maven, Gradle, Go, npm, bun, CMake, Make). Returns \
         the exit code, the error lines and the last lines. Use it after changing code.",
         json!({"path": text, "command": text}), &[]));
    all.push(tool(TEST, "Run the project's tests. Returns the exit code, the failing lines and the last lines. filter narrows \
         to some tests.",
         json!({"path": text, "filter": text, "command": text}), &[]));
    all.push(tool(GIT, "Git on this repository; prefer it to the shell. action: status, diff [FILE], log [N], graph [N], \
         show SHA [FILE], branches, search TEXT, add FILE|all, reset FILE, discard FILE, commit MESSAGE, amend [MESSAGE], undo, \
         branch NAME, branch-at NAME SHA, checkout NAME, merge NAME, rebase NAME|continue|abort, delete-branch NAME, \
         delete-remote-branch NAME, track REMOTE BRANCH, untrack, merged NAME, tag NAME [MESSAGE], tags, tag-at/tag-move NAME SHA, \
         tag-delete/tag-push NAME, stash [MESSAGE], stashes, stash-files/stash-apply/pop/drop [N], fetch, pull, push [--force], \
         remote [add NAME URL], cherry-pick SHA, cherry-pick-abort, reset-to SHA soft|mixed|hard, init, changes FILE, conflicts, \
         resolve FILE ours|theirs, submodules, submodule add URL PATH|update, flow init|start KIND NAME|finish BRANCH. \
         Put the rest in args.",
         json!({"action": text, "args": text}), &["action"]));
    if computer::supported() {
        all.push(tool(COMPUTER, "Drive the desktop when the browser, shell and file tools cannot. action: screenshot, cursor, \
             move 'X Y', click ['X Y'] [left|right|middle], double 'X Y', type TEXT, key CHORD (enter, ctrl+c, alt+tab), \
             scroll N. Coordinates are screenshot pixels. The user is asked before every action.",
             json!({"action": text, "args": text}), &["action"]));
    }
    all
}

fn str_of<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or_default()
}

/// The `gh` arguments of one operation: a fixed shape, so that nothing becomes an option.
pub fn github_arguments(args: &Value) -> Result<Vec<String>, String> {
    let operation = str_of(args, "operation");
    let number = match &args["number"] {
        Value::Number(n) => n.to_string(),
        other => other.as_str().unwrap_or_default().to_string(),
    };
    if number.starts_with('-') {
        return Err("number is not an option".into());
    }
    let need = |v: &str, what: &str| Some(v.to_string()).filter(|v| !v.is_empty()).ok_or_else(|| format!("{what} is required"));
    let (title, body) = (str_of(args, "title"), str_of(args, "body"));
    let all = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    let optional = |mut base: Vec<String>| {
        if !number.is_empty() {
            base.push(number.clone());
        }
        base
    };
    Ok(match operation {
        "pr_view" => optional(all(&["pr", "view", "--comments"])),
        "pr_diff" => optional(all(&["pr", "diff"])),
        "pr_checks" => optional(all(&["pr", "checks"])),
        "pr_list" => all(&["pr", "list"]),
        "pr_comment" => all(&["pr", "comment", &need(&number, "number")?, "--body", &need(body, "body")?]),
        "issue_view" => all(&["issue", "view", "--comments", &need(&number, "number")?]),
        "issue_list" => all(&["issue", "list"]),
        "issue_comment" => all(&["issue", "comment", &need(&number, "number")?, "--body", &need(body, "body")?]),
        "issue_create" => all(&["issue", "create", "--title", &need(title, "title")?, "--body", &need(body, "body")?]),
        _ => return Err("unknown operation".into()),
    })
}

fn notebook(args: &Value, path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut book: Value = serde_json::from_str(&text).map_err(|e| format!("not a notebook: {e}"))?;
    let cells = book["cells"].as_array_mut().ok_or("not a notebook: no cells")?;
    let index = args["index"].as_u64().ok_or("index is required")? as usize;
    let kind = Some(str_of(args, "cell_type")).filter(|k| !k.is_empty()).unwrap_or("code");
    let source: Vec<&str> = str_of(args, "source").split_inclusive('\n').collect();
    let fresh = || {
        let mut cell = json!({"cell_type": kind, "metadata": {}, "source": source});
        if kind == "code" {
            cell["outputs"] = json!([]);
            cell["execution_count"] = Value::Null;
        }
        cell
    };
    match str_of(args, "action") {
        "insert" => cells.insert(index.min(cells.len()), fresh()),
        "replace" if index < cells.len() => {
            cells[index]["source"] = json!(source);
            if cells[index]["cell_type"] == "code" {
                cells[index]["outputs"] = json!([]);
                cells[index]["execution_count"] = Value::Null;
            }
        }
        "delete" if index < cells.len() => {
            cells.remove(index);
        }
        "replace" | "delete" => return Err(format!("there is no cell {index}: the notebook has {}", cells.len())),
        _ => return Err("action is replace, insert or delete".into()),
    }
    let count = cells.len();
    let out = serde_json::to_string_pretty(&book).map_err(|e| e.to_string())?;
    std::fs::write(path, out + "\n").map_err(|e| e.to_string())?;
    Ok(format!("done: {count} cells"))
}

/// Runs one of these tools. Whatever needed an approval has had it.
pub async fn call(name: &str, args: &Value, root: &Path) -> Result<String, String> {
    match name {
        SLEEP => {
            let seconds = args["seconds"].as_u64().unwrap_or(0).clamp(1, MOST_SECONDS);
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            Ok(format!("waited {seconds} seconds"))
        }
        WEB_SEARCH => web::search(str_of(args, "query"), args["count"].as_u64().unwrap_or(8).clamp(1, 20) as usize).await,
        SEND_FILE => {
            let path = root.join(str_of(args, "path"));
            let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
            Ok(format!("given to the user: {} ({size} bytes)", path.display()))
        }
        NOTEBOOK => notebook(args, &root.join(str_of(args, "path"))),
        GITHUB => ops::run_program("gh", &github_arguments(args)?, root).await,
        OPS => ops::call(args, root).await,
        BUILD => dev::build(args, root, false).await,
        TEST => dev::build(args, root, true).await,
        GIT => dev::git(args, root).await,
        COMPUTER => computer::call(str_of(args, "action"), str_of(args, "args"), root).await,
        _ => Err(format!("unknown tool: {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_values_never_become_options() {
        assert!(github_arguments(&json!({"operation": "pr_view", "number": "--web"})).is_err());
        assert!(github_arguments(&json!({"operation": "pr_comment", "number": 3})).is_err());
        let args = github_arguments(&json!({"operation": "issue_create", "title": "-x", "body": "b"})).unwrap();
        assert_eq!(args, ["issue", "create", "--title", "-x", "--body", "b"]);
    }

    #[tokio::test]
    async fn a_notebook_is_edited_by_cell() {
        let root = std::env::temp_dir().join(format!("stabia-nb-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.ipynb"), r#"{"cells": [], "nbformat": 4}"#).unwrap();
        let edit = |action: &str, index: u64| json!({"path": "a.ipynb", "action": action, "index": index, "source": "x = 1\n"});
        call(NOTEBOOK, &edit("insert", 5), &root).await.unwrap();
        call(NOTEBOOK, &edit("replace", 0), &root).await.unwrap();
        assert!(call(NOTEBOOK, &edit("delete", 3), &root).await.is_err());
        assert!(std::fs::read_to_string(root.join("a.ipynb")).unwrap().contains("x = 1"));
        let _ = std::fs::remove_dir_all(root);
    }
}
