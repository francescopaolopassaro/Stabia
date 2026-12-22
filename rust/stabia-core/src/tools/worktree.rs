//! Isolated git worktrees in `.stabia/worktrees/NAME`, each on its own branch.

use std::path::Path;
use std::process::Stdio;

use serde_json::Value;

/// The arguments given to git for this call.
pub fn arguments(args: &Value) -> Result<Vec<String>, String> {
    let action = args["action"].as_str().unwrap_or_default();
    let name = args["name"].as_str().unwrap_or_default();
    if action == "list" {
        return Ok(vec!["worktree".into(), "list".into()]);
    }
    if name.is_empty() || name.len() > 60 || name.starts_with('-') || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
        return Err("give a name of letters, digits, - and _".into());
    }
    let folder = format!(".stabia/worktrees/{name}");
    let branch = format!("stabia/{name}");
    let words: Vec<&str> = match action {
        "create" => {
            let base = args["base"].as_str().unwrap_or_default();
            if base.starts_with('-') || !base.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c)) {
                return Err("base is a branch or a commit".into());
            }
            let mut words = vec!["worktree", "add", "-b", &branch, &folder];
            words.extend((!base.is_empty()).then_some(base));
            words
        }
        "status" => vec!["-C", &folder, "status", "--short", "--branch"],
        "remove" if args["force"] == true => vec!["worktree", "remove", "--force", &folder],
        "remove" => vec!["worktree", "remove", &folder],
        _ => return Err("action is create, list, status or remove".into()),
    };
    Ok(words.into_iter().map(str::to_string).collect())
}

pub(crate) async fn call(args: &Value, root: &Path) -> Result<String, String> {
    let words = arguments(args)?;
    let out = tokio::process::Command::new("git")
        .args(&words)
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("git: {e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let text = text.trim();
    if !out.status.success() {
        return Err(text.to_string());
    }
    Ok(match args["action"].as_str() {
        Some("create") => format!("{text}\nWork there with paths under .stabia/worktrees/{}", args["name"].as_str().unwrap_or_default()),
        _ if text.is_empty() => "done".into(),
        _ => text.to_string(),
    })
}
