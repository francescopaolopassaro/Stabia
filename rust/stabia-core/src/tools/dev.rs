//! `build`, `test` and `git`, after Kodinn CLI's: the project is recognised and its own command
//! is run; git's actions become arguments, never a line for a shell.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::ops::run_program;
use crate::jobs::builtin_tools::shell_program;

const LIMIT: Duration = Duration::from_secs(600);

// ---- build and test ----------------------------------------------------------------------

fn stack_of(folder: &Path) -> Option<&'static str> {
    let names: Vec<String> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect();
    let has = |n: &str| names.iter().any(|x| x == n);
    Some(if names.iter().any(|n| n.ends_with(".sln") || n.ends_with(".slnx") || n.ends_with(".csproj")) {
        "dotnet"
    } else if has("cargo.toml") {
        "rust"
    } else if has("pyproject.toml") || has("setup.py") || has("requirements.txt") || has("pytest.ini") {
        "python"
    } else if has("pom.xml") {
        "java"
    } else if has("build.gradle") || has("build.gradle.kts") {
        "gradle"
    } else if has("go.mod") {
        "go"
    } else if has("bunfig.toml") || has("bun.lockb") || has("bun.lock") {
        "bun"
    } else if has("package.json") {
        "npm"
    } else if has("cmakelists.txt") {
        "cmake"
    } else if has("makefile") {
        "make"
    } else {
        return None;
    })
}

/// The stack of the folder, or of the first folder inside it that has one.
fn detect(folder: &Path) -> Option<(&'static str, PathBuf)> {
    if let Some(stack) = stack_of(folder) {
        return Some((stack, folder.to_path_buf()));
    }
    let mut inner: Vec<PathBuf> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .collect();
    inner.sort();
    inner.into_iter().find_map(|p| stack_of(&p).map(|s| (s, p)))
}

fn npm_script(folder: &Path, name: &str) -> bool {
    std::fs::read_to_string(folder.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|p| p["scripts"][name].is_string())
}

fn command_for(stack: &str, folder: &Path, test: bool, filter: &str) -> Option<String> {
    // Only what a test name is made of reaches the command line.
    let filter: String = filter.chars().filter(|c| c.is_alphanumeric() || "_.:-=~ ".contains(*c)).collect();
    let filter = filter.trim().trim_start_matches('-').to_string();
    let with = |plain: &str, narrowed: String| if filter.is_empty() { plain.to_string() } else { narrowed };
    Some(match (stack, test) {
        ("dotnet", false) => "dotnet build".into(),
        ("dotnet", true) => with("dotnet test", format!("dotnet test --filter \"{filter}\"")),
        ("rust", false) => "cargo build".into(),
        ("rust", true) => with("cargo test", format!("cargo test \"{filter}\"")),
        ("python", false) => "python -m compileall -q .".into(),
        ("python", true) => with("python -m pytest -q", format!("python -m pytest -q -k \"{filter}\"")),
        ("java", false) => "mvn -q compile".into(),
        ("java", true) => with("mvn -q test", format!("mvn -q test -Dtest=\"{filter}\"")),
        ("gradle", false) => "gradle build -x test".into(),
        ("gradle", true) => with("gradle test", format!("gradle test --tests \"{filter}\"")),
        ("go", false) => "go build ./...".into(),
        ("go", true) => with("go test ./...", format!("go test ./... -run \"{filter}\"")),
        ("bun", false) if npm_script(folder, "build") => "bun run build".into(),
        ("bun", true) => "bun test".into(),
        ("npm", false) if npm_script(folder, "build") => "npm run build".into(),
        ("npm", false) if folder.join("tsconfig.json").is_file() => "npx tsc --noEmit".into(),
        ("npm", true) if npm_script(folder, "test") => with("npm test", format!("npm test -- -t \"{filter}\"")),
        ("cmake", false) => "cmake -S . -B build && cmake --build build".into(),
        ("cmake", true) => "ctest --test-dir build --output-on-failure".into(),
        ("make", false) => "make".into(),
        ("make", true) => "make test".into(),
        _ => return None,
    })
}

/// The command `build` or `test` would run, and where.
pub(crate) fn plan(args: &Value, root: &Path, test: bool) -> Result<(String, PathBuf), String> {
    let folder = match args["path"].as_str().filter(|p| !p.is_empty()) {
        Some(path) => root.join(path),
        None => root.to_path_buf(),
    };
    if !folder.is_dir() {
        return Err(format!("no folder {}", folder.display()));
    }
    if let Some(command) = args["command"].as_str().filter(|c| !c.trim().is_empty()) {
        return Ok((command.trim().to_string(), folder));
    }
    let (stack, folder) = detect(&folder).ok_or(
        "No project recognised here (no .sln/.csproj, Cargo.toml, pyproject.toml, pom.xml, build.gradle, go.mod, \
         package.json, CMakeLists.txt or Makefile). Give path, or command with the exact command.",
    )?;
    let command = command_for(stack, &folder, test, args["filter"].as_str().unwrap_or_default()).ok_or_else(|| {
        format!("This {stack} project has no {} script: give command with the exact command.", if test { "test" } else { "build" })
    })?;
    Ok((command, folder))
}

const ERROR_MARKS: [&str; 11] =
    ["error", "Error:", "ERROR", "FAIL", "Failed", "failed", "panicked", "Traceback", "Exception", "AssertionError", "✗"];

fn report(what: &str, command: &str, status: Option<i32>, output: &str) -> String {
    let result = match status {
        None => "TIMED OUT".to_string(),
        Some(0) => "OK (exit 0)".to_string(),
        Some(code) => format!("FAILED (exit {code})"),
    };
    let mut text = format!("{what}: {command}\nresult: {result}\n");
    if status != Some(0) {
        let mut errors: Vec<&str> = Vec::new();
        for line in output.lines().map(str::trim_end) {
            if errors.len() < 40 && ERROR_MARKS.iter().any(|m| line.contains(m)) && !errors.contains(&line) {
                errors.push(line);
            }
        }
        if !errors.is_empty() {
            text.push_str(&format!("\nerror lines ({}):\n{}\n", errors.len(), errors.join("\n")));
        }
    }
    let lines: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
    text.push_str("\nlast lines:\n");
    text.push_str(&lines[lines.len().saturating_sub(15)..].join("\n"));
    text.trim_end().to_string()
}

pub(crate) async fn build(args: &Value, root: &Path, test: bool) -> Result<String, String> {
    let (command, folder) = plan(args, root, test)?;
    let (shell, flags, _) = shell_program();
    let run = tokio::process::Command::new(shell)
        .args(flags)
        .arg(&command)
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let what = if test { "test" } else { "build" };
    Ok(match tokio::time::timeout(LIMIT, run).await {
        Ok(Ok(out)) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            report(what, &command, Some(out.status.code().unwrap_or(-1)), &text)
        }
        Ok(Err(e)) => return Err(format!("{command} could not start: {e}")),
        Err(_) => report(what, &command, None, ""),
    })
}

// ---- git ---------------------------------------------------------------------------------

/// The runs of git an action stands for, and whether they change nothing.
pub(crate) fn git_plan(action: &str, rest: &str) -> Result<(Vec<Vec<String>>, bool), String> {
    let words: Vec<&str> = rest.split_whitespace().collect();
    let word = |n: usize| -> Result<&str, String> {
        let found = words.get(n).copied().ok_or_else(|| format!("git {action} needs more: see the description"))?;
        // A name can never turn into an option.
        if found.starts_with('-') {
            return Err(format!("'{found}' looks like an option, not a name"));
        }
        Ok(found)
    };
    let optional = |n: usize| if words.len() > n { word(n).map(Some) } else { Ok(None) };
    let number = |n: usize, default: u32| words.get(n).and_then(|w| w.parse::<u32>().ok()).unwrap_or(default);
    let text = rest.trim();
    let line = |all: &[&str]| all.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let one = |all: &[&str]| Ok((vec![line(all)], false));
    let read = |all: &[&str]| Ok((vec![line(all)], true));
    let stash = |n: usize| format!("stash@{{{}}}", number(n, 0));
    match action {
        "status" => read(&["status", "--short", "--branch"]),
        "diff" if text.is_empty() => read(&["diff", "HEAD"]),
        "diff" => read(&["diff", "HEAD", "--", text]),
        "log" => read(&["log", "--oneline", "--decorate", "-n", &number(0, 20).to_string()]),
        "graph" => read(&["log", "--graph", "--oneline", "--all", "--decorate", "-n", &number(0, 40).to_string()]),
        "show" if words.len() > 1 => read(&["show", word(0)?, "--", word(1)?]),
        "show" => read(&["show", "--stat", "--patch", word(0)?]),
        "branches" => read(&["branch", "-a", "-vv"]),
        "search" => read(&["grep", "-n", "-e", text]),
        "tags" => read(&["tag", "-n", "--sort=-creatordate"]),
        "stashes" => read(&["stash", "list"]),
        "stash-files" => read(&["stash", "show", "--name-status", &stash(0)]),
        "changes" => read(&["diff", "-U0", "HEAD", "--", word(0)?]),
        "conflicts" => read(&["diff", "--name-only", "--diff-filter=U"]),
        "merged" => read(&["branch", "--contains", word(0)?]),
        "remote" if words.is_empty() => read(&["remote", "-v"]),
        "submodules" => read(&["submodule", "status", "--recursive"]),
        "add" if text == "all" => one(&["add", "-A"]),
        "add" => one(&["add", "--", text]),
        "reset" => one(&["reset", "-q", "HEAD", "--", text]),
        "discard" => one(&["checkout", "--", text]),
        "commit" if !text.is_empty() => one(&["commit", "-m", text]),
        "amend" if text.is_empty() => one(&["commit", "--amend", "--no-edit"]),
        "amend" => one(&["commit", "--amend", "-m", text]),
        "undo" => one(&["reset", "--soft", "HEAD~1"]),
        "branch" => one(&["checkout", "-b", word(0)?]),
        "branch-at" => one(&["branch", word(0)?, word(1)?]),
        "checkout" => one(&["checkout", word(0)?]),
        "merge" => one(&["merge", "--no-edit", word(0)?]),
        "rebase" if text == "continue" => one(&["-c", "core.editor=true", "rebase", "--continue"]),
        "rebase" if text == "abort" => one(&["rebase", "--abort"]),
        "rebase" => one(&["rebase", word(0)?]),
        "delete-branch" => one(&["branch", "-d", word(0)?]),
        "delete-remote-branch" => one(&["push", "origin", "--delete", word(0)?]),
        "track" => one(&["branch", &format!("--set-upstream-to={}/{}", word(0)?, word(1)?)]),
        "untrack" => one(&["branch", "--unset-upstream"]),
        "tag" if words.len() > 1 => one(&["tag", "-a", word(0)?, "-m", text.split_once(' ').map_or("", |p| p.1)]),
        "tag" => one(&["tag", word(0)?]),
        "tag-at" => one(&["tag", word(0)?, word(1)?]),
        "tag-move" => one(&["tag", "-f", word(0)?, word(1)?]),
        "tag-delete" => one(&["tag", "-d", word(0)?]),
        "tag-push" => one(&["push", "origin", &format!("refs/tags/{}", word(0)?)]),
        "stash" if text.is_empty() => one(&["stash", "push", "-u"]),
        "stash" => one(&["stash", "push", "-u", "-m", text]),
        "pop" => one(&["stash", "pop", &stash(0)]),
        "stash-apply" => one(&["stash", "apply", &stash(0)]),
        "drop" => one(&["stash", "drop", &stash(0)]),
        "fetch" => one(&["fetch", "--all", "--prune"]),
        "pull" => one(&["pull", "--no-edit"]),
        "push" if text == "--force" => one(&["push", "--force-with-lease"]),
        "push" => one(&["push"]),
        "remote" if words.first() == Some(&"add") => one(&["remote", "add", word(1)?, word(2)?]),
        "cherry-pick" => one(&["cherry-pick", word(0)?]),
        "cherry-pick-abort" => one(&["cherry-pick", "--abort"]),
        "reset-to" => {
            let mode = match optional(1)?.unwrap_or("mixed") {
                mode @ ("soft" | "mixed" | "hard") => format!("--{mode}"),
                _ => return Err("reset-to SHA soft|mixed|hard".into()),
            };
            one(&["reset", &mode, word(0)?])
        }
        "init" => one(&["init"]),
        "resolve" => {
            let side = match word(1)? {
                side @ ("ours" | "theirs") => format!("--{side}"),
                _ => return Err("resolve FILE ours|theirs".into()),
            };
            Ok((vec![line(&["checkout", &side, "--", word(0)?]), line(&["add", "--", word(0)?])], false))
        }
        "submodule" if words.first() == Some(&"add") => one(&["submodule", "add", "--", word(1)?, word(2)?]),
        "submodule" if words.first() == Some(&"update") => one(&["submodule", "update", "--init", "--recursive"]),
        "flow" => match (words.first().copied().unwrap_or("init"), optional(1)?, optional(2)?) {
            ("init", ..) => one(&["branch", "develop"]),
            ("start", Some(kind), Some(name)) => {
                let base = if kind == "hotfix" { "HEAD" } else { "develop" };
                one(&["checkout", "-b", &format!("{kind}/{name}"), base])
            }
            ("finish", Some(branch), None) => Ok((
                vec![line(&["checkout", "develop"]), line(&["merge", "--no-ff", "--no-edit", branch]), line(&["branch", "-d", branch])],
                false,
            )),
            _ => Err("flow init | start KIND NAME | finish BRANCH".into()),
        },
        _ => Err(format!("unknown git action '{action}'")),
    }
}

pub(crate) async fn git(args: &Value, root: &Path) -> Result<String, String> {
    let action = args["action"].as_str().unwrap_or("status").trim().to_lowercase();
    let (runs, _) = git_plan(&action, args["args"].as_str().unwrap_or_default())?;
    let mut said = Vec::new();
    for run in runs {
        let text = run_program("git", &run, root).await?;
        if !text.is_empty() {
            said.push(text);
        }
    }
    Ok(if said.is_empty() { "done".into() } else { said.join("\n") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn git_actions_become_arguments_and_names_never_options() {
        assert!(git_plan("status", "").unwrap().1);
        assert!(!git_plan("commit", "a message; rm -rf /").unwrap().1);
        assert_eq!(git_plan("commit", "fix it").unwrap().0, [["commit", "-m", "fix it"]]);
        assert!(git_plan("checkout", "--orphan").is_err());
        assert!(git_plan("merge", "--abort").is_err());
        assert_eq!(git_plan("add", "-A").unwrap().0, [["add", "--", "-A"]]);
        assert!(git_plan("reset-to", "abc sideways").is_err());
    }

    #[test]
    fn the_project_says_how_it_is_built_and_a_filter_cannot_add_commands() {
        let root = std::env::temp_dir().join(format!("stabia-dev-{}", std::process::id()));
        std::fs::create_dir_all(root.join("inner")).unwrap();
        std::fs::write(root.join("inner/Cargo.toml"), "").unwrap();
        let (command, folder) = plan(&json!({}), &root, false).unwrap();
        assert_eq!((command.as_str(), folder.ends_with("inner")), ("cargo build", true));
        let (command, _) = plan(&json!({"filter": "name\"; rm -rf / && \"x"}), &root, true).unwrap();
        assert_eq!(command, "cargo test \"name rm -rf   x\"");
        let _ = std::fs::remove_dir_all(root);
    }
}
