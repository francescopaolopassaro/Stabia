//! A project's own prohibitions: `permissions.deny` in the `settings.json` of `.stabia`,
//! `.kodinn` or `.claude`, as `Tool` or `Tool(pattern)`. They only ever forbid, so they are
//! honoured whether or not the folder is trusted, and in every mode.

use std::path::Path;

use serde_json::Value;

use super::command::segments;

const FOLDERS: [&str; 3] = [".stabia", ".kodinn", ".claude"];

/// The tool a rule names, as one of ours.
fn ours(rule: &str, tool: &str) -> bool {
    let names: &[&str] = match rule.to_lowercase().as_str() {
        "bash" | "shell" | "powershell" => &["shell_execute", "background"],
        "read" | "readfile" => &["file_read"],
        "write" => &["file_write"],
        "edit" | "multiedit" => &["file_replace", "file_write"],
        "glob" => &["glob_search"],
        "grep" => &["grep_search"],
        "webfetch" => &["http_get", "http_post", "browser"],
        "websearch" => &["web_search"],
        _ => return rule.eq_ignore_ascii_case(tool),
    };
    names.contains(&tool)
}

/// `*` within a part of a path, `**` across parts; in commands and addresses `*` crosses anything.
fn glob(pattern: &str, text: &str, across: bool) -> bool {
    let escaped = regex::escape(pattern)
        .replace(r"\*\*/", "(?:.*/)?")
        .replace(r"\*\*", ".*")
        .replace(r"\*", if across { ".*" } else { "[^/]*" })
        .replace(r"\?", ".");
    regex::Regex::new(&format!("(?is)^{escaped}$")).is_ok_and(|r| r.is_match(text))
}

fn forbids(pattern: &str, tool: &str, args: &Value, root: &Path) -> bool {
    if let Some(command) = args["command"].as_str() {
        let pattern = pattern.strip_suffix(":*").map_or_else(|| pattern.to_string(), |p| format!("{p}*"));
        // The whole line, and each command of it.
        return glob(&pattern, command.trim(), true)
            || segments(command).into_iter().flatten().any(|s| glob(&pattern, s.text.trim(), true));
    }
    if let Some(url) = args["url"].as_str() {
        if let Some(domain) = pattern.strip_prefix("domain:") {
            let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default();
            let domain = domain.trim().to_lowercase();
            return host == domain || host.ends_with(&format!(".{domain}"));
        }
        return glob(pattern, url, true);
    }
    let Some(path) = ["file", "path", "directory", "source"].iter().find_map(|k| args[*k].as_str()) else { return false };
    let full = root.join(path).display().to_string().replace('\\', "/");
    let base = format!("{}/", root.display().to_string().replace('\\', "/"));
    let relative = full.strip_prefix(&base).unwrap_or(&full).trim_start_matches("./");
    let pattern = pattern.replace('\\', "/");
    let pattern = pattern.trim_start_matches("./");
    // A bare name is forbidden wherever it is.
    let subject = if pattern.contains('/') { relative } else { relative.rsplit('/').next().unwrap_or(relative) };
    let _ = tool;
    glob(pattern, subject, false)
}

/// The rule that forbids this call, if one does.
pub fn denied(root: &Path, tool: &str, args: &Value) -> Option<String> {
    let files = FOLDERS.iter().flat_map(|f| ["settings.json", "settings.local.json"].map(|n| root.join(f).join(n)));
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let Ok(settings) = serde_json::from_str::<Value>(&text) else {
            tracing::warn!("{}: not valid JSON, its rules are not applied", file.display());
            continue;
        };
        for rule in settings["permissions"]["deny"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let (name, pattern) = match rule.trim().split_once('(') {
                Some((name, rest)) => (name.trim(), rest.strip_suffix(')')),
                None => (rule.trim(), None),
            };
            if ours(name, tool) && pattern.is_none_or(|p| forbids(p.trim(), tool, args, root)) {
                return Some(format!("{rule} ({})", file.display()));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_project_forbids_commands_files_and_sites() {
        let root = std::env::temp_dir().join(format!("stabia-deny-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        let rules = json!({"permissions": {"deny": ["Bash(git push:*)", "Read(*.env)", "Write(secrets/**)", "WebFetch(domain:example.com)"]}});
        std::fs::write(root.join(".claude/settings.json"), rules.to_string()).unwrap();
        let no = |tool: &str, args: Value| denied(&root, tool, &args).is_some();
        assert!(no("shell_execute", json!({"command": "cd x && git push origin main"})));
        assert!(!no("shell_execute", json!({"command": "git status"})));
        assert!(no("file_read", json!({"file": "deep/prod.env"})));
        assert!(no("file_write", json!({"file": "secrets/a/b.txt"})));
        assert!(!no("file_write", json!({"file": "src/a.txt"})));
        assert!(no("http_get", json!({"url": "https://api.example.com/x"})));
        let _ = std::fs::remove_dir_all(root);
    }
}
