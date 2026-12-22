//! The repository, read and changed with the `git` program.

use std::path::Path;
use std::process::{Command, Stdio};

/// Runs git in `root`. Nothing may stop to ask on the terminal the interface owns.
pub(crate) fn run(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(["-c", "core.quotepath=false", "-c", "color.ui=false"])
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        return Ok(said);
    }
    let failed = format!("{}{}", String::from_utf8_lossy(&out.stderr), said);
    Err(failed.trim().to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Change {
    pub path: String,
    pub staged: bool,
    /// M, A, D, R, ? or ! for a conflict.
    pub mark: char,
    pub added: u32,
    pub removed: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Status {
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<Change>,
    /// "merge", "rebase" or "cherry-pick" left half way.
    pub doing: Option<&'static str>,
}

/// `git status --porcelain=v1 -z -b`.
fn parse_status(text: &str) -> Status {
    let mut status = Status::default();
    let mut parts = text.split('\0').filter(|p| !p.is_empty());
    while let Some(part) = parts.next() {
        if let Some(head) = part.strip_prefix("## ") {
            let (names, counts) = head.split_once(" [").unwrap_or((head, ""));
            let (branch, upstream) = match names.split_once("...") {
                Some((branch, upstream)) => (branch, Some(upstream.to_string())),
                None => (names, None),
            };
            status.branch = branch.strip_prefix("No commits yet on ").unwrap_or(branch).to_string();
            status.upstream = upstream;
            let number = |word: &str| {
                counts.split(word).nth(1).and_then(|r| r.trim().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()).unwrap_or(0)
            };
            (status.ahead, status.behind) = (number("ahead"), number("behind"));
            continue;
        }
        let Some((code, path)) = part.split_at_checked(3) else { continue };
        let mut letters = code.chars();
        let (x, y) = (letters.next().unwrap_or(' '), letters.next().unwrap_or(' '));
        // A rename or a copy is followed by the old name.
        if matches!(x, 'R' | 'C') {
            parts.next();
        }
        let mut add = |staged: bool, mark: char| {
            status.changes.push(Change { path: path.to_string(), staged, mark, added: 0, removed: 0 })
        };
        match (x, y) {
            ('?', _) => add(false, '?'),
            ('!', _) => {}
            ('D', 'D') | ('A', 'A') | ('U', _) | (_, 'U') => add(false, '!'),
            _ => {
                if x != ' ' {
                    add(true, x);
                }
                if y != ' ' {
                    add(false, y);
                }
            }
        }
    }
    status.changes.sort_by_key(|c| (c.mark != '!', !c.staged, c.path.clone()));
    status
}

pub(crate) fn status(root: &Path) -> Result<Status, String> {
    let mut status = parse_status(&run(root, &["status", "--porcelain=v1", "-z", "-b", "--untracked-files=all"])?);
    for (staged, args) in [(true, &["diff", "--numstat", "--cached"][..]), (false, &["diff", "--numstat"][..])] {
        for line in run(root, args).unwrap_or_default().lines() {
            let mut fields = line.split('\t');
            let (added, removed, path) = (fields.next(), fields.next(), fields.next());
            for change in status.changes.iter_mut().filter(|c| c.staged == staged && Some(c.path.as_str()) == path) {
                change.added = added.and_then(|n| n.parse().ok()).unwrap_or(0);
                change.removed = removed.and_then(|n| n.parse().ok()).unwrap_or(0);
            }
        }
    }
    let inside = |name: &str| run(root, &["rev-parse", "--git-path", name]).is_ok_and(|p| root.join(p.trim()).exists());
    status.doing = if inside("rebase-merge") || inside("rebase-apply") {
        Some("rebase")
    } else if inside("CHERRY_PICK_HEAD") {
        Some("cherry-pick")
    } else if inside("MERGE_HEAD") {
        Some("merge")
    } else {
        None
    };
    Ok(status)
}

#[derive(Debug, Clone)]
pub(crate) struct Commit {
    pub sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub when: String,
    pub refs: String,
    pub subject: String,
}

/// The latest commits of every branch, children before parents.
pub(crate) fn log(root: &Path, most: usize) -> Vec<Commit> {
    let most = format!("-{most}");
    let text = run(root, &["log", "--all", "--topo-order", &most, "--format=%H%x1f%P%x1f%an%x1f%ar%x1f%D%x1f%s"]).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\u{1f}');
            Some(Commit {
                sha: fields.next()?.to_string(),
                parents: fields.next()?.split_whitespace().map(str::to_string).collect(),
                author: fields.next()?.to_string(),
                when: fields.next()?.to_string(),
                refs: fields.next()?.to_string(),
                subject: fields.next().unwrap_or_default().to_string(),
            })
        })
        .collect()
}

/// Lines of `git ... --format=a<TAB>b<TAB>c`.
pub(crate) fn table(root: &Path, args: &[&str]) -> Vec<Vec<String>> {
    run(root, args)
        .unwrap_or_default()
        .lines()
        .map(|l| l.split('\t').map(str::to_string).collect())
        .collect()
}

/// A name typed by the user, which git must not read as an option.
pub(crate) fn name(text: &str) -> Result<&str, String> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('-') {
        return Err("a name cannot be empty or start with -".into());
    }
    Ok(text)
}

// ---- git flow ------------------------------------------------------------------------------

fn setting(root: &Path, key: &str) -> Option<String> {
    run(root, &["config", "--get", key]).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn has_branch(root: &Path, branch: &str) -> bool {
    run(root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok()
}

/// The main and develop branches, when git flow has been set up here.
pub(crate) fn flow(root: &Path) -> Option<(String, String)> {
    Some((setting(root, "gitflow.branch.master")?, setting(root, "gitflow.branch.develop")?))
}

pub(crate) fn flow_init(root: &Path) -> Result<String, String> {
    let main = ["main", "master"].into_iter().find(|b| has_branch(root, b)).ok_or("git flow needs a commit on main or master first")?;
    if !has_branch(root, "develop") {
        run(root, &["branch", "develop", main])?;
    }
    for (key, value) in [("branch.master", main), ("branch.develop", "develop"), ("prefix.feature", "feature/"), ("prefix.release", "release/"), ("prefix.hotfix", "hotfix/"), ("prefix.versiontag", "")] {
        run(root, &["config", &format!("gitflow.{key}"), value])?;
    }
    Ok(format!("git flow set up: {main} and develop"))
}

/// `feature NAME`, `release NAME` or `hotfix NAME`, from where each starts.
pub(crate) fn flow_start(root: &Path, words: &str) -> Result<String, String> {
    let (main, develop) = flow(root).ok_or("git flow is not set up here")?;
    let (kind, called) = words.trim().split_once(' ').ok_or("write: feature NAME, release NAME or hotfix NAME")?;
    let from = match kind {
        "feature" | "release" => develop,
        "hotfix" => main,
        _ => return Err("write: feature NAME, release NAME or hotfix NAME".into()),
    };
    let prefix = setting(root, &format!("gitflow.prefix.{kind}")).unwrap_or_else(|| format!("{kind}/"));
    let branch = format!("{prefix}{}", name(called)?);
    run(root, &["checkout", "-b", &branch, &from])?;
    Ok(format!("on {branch}, from {from}"))
}

/// Merges a flow branch where it belongs, tags a release or a hotfix, and removes it.
pub(crate) fn flow_finish(root: &Path, branch: &str) -> Result<String, String> {
    let (main, develop) = flow(root).ok_or("git flow is not set up here")?;
    let (kind, called) = ["feature", "release", "hotfix"]
        .into_iter()
        .find_map(|kind| {
            let prefix = setting(root, &format!("gitflow.prefix.{kind}")).unwrap_or_else(|| format!("{kind}/"));
            branch.strip_prefix(&prefix).map(|called| (kind, called.to_string()))
        })
        .ok_or("this is not a feature, release or hotfix branch")?;
    let merge = |into: &str| -> Result<(), String> {
        run(root, &["checkout", into])?;
        run(root, &["merge", "--no-ff", "--no-edit", branch]).map(drop)
    };
    if kind != "feature" {
        merge(&main)?;
        if run(root, &["rev-parse", "--verify", "--quiet", &format!("refs/tags/{called}")]).is_err() {
            run(root, &["tag", "-a", &called, "-m", &format!("{kind} {called}")])?;
        }
    }
    merge(&develop)?;
    run(root, &["branch", "-d", branch])?;
    Ok(format!("{branch} finished"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_is_read() {
        let status = parse_status("## main...origin/main [ahead 2, behind 1]\0MM a b.txt\0R  new\0old\0?? n\0UU c\0");
        assert_eq!((status.branch.as_str(), status.ahead, status.behind), ("main", 2, 1));
        let seen: Vec<(&str, bool, char)> = status.changes.iter().map(|c| (c.path.as_str(), c.staged, c.mark)).collect();
        assert_eq!(seen, [("c", false, '!'), ("a b.txt", true, 'M'), ("new", true, 'R'), ("a b.txt", false, 'M'), ("n", false, '?')]);
    }
}
