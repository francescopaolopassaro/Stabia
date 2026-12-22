//! Kodinn's sandboxes: copies of the project where agents work side by side without touching it,
//! and a board they talk on. What one changed is listed, and only copied back when asked.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MOST_BYTES: u64 = 600 * 1024 * 1024;
const MOST_FILES: usize = 60_000;
const MOST_MESSAGE: usize = 8_000;
const MOST_MESSAGES: usize = 100;
const SKIPPED: [&str; 11] = [".git", "node_modules", "bin", "obj", ".vs", "dist", "target", "__pycache__", ".venv", "venv", ".idea"];
const NOTE: &str = "AGENTS.sandbox.md";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Copy {
    pub name: String,
    pub source: PathBuf,
    pub work: PathBuf,
    #[serde(default)]
    pub purpose: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Changed,
    Removed,
}

#[derive(Serialize, Deserialize)]
struct Message {
    id: u64,
    from: String,
    to: String,
    text: String,
}

#[derive(Debug, Clone)]
pub struct Copies(PathBuf);

fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
}

/// The files under `root`, relative, without the folders that are not the project; links are
/// not followed.
fn walk(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let (path, Ok(kind)) = (entry.path(), entry.file_type()) else { continue };
            if kind.is_dir() {
                if !SKIPPED.iter().any(|s| entry.file_name().eq_ignore_ascii_case(s)) {
                    folders.push(path);
                }
            } else if kind.is_file() {
                if let Ok(relative) = path.strip_prefix(root) {
                    found.push(relative.to_path_buf());
                }
            }
        }
    }
    found.sort();
    found
}

fn digest(path: &Path) -> Option<[u8; 32]> {
    std::fs::read(path).ok().map(|bytes| Sha256::digest(bytes).into())
}

impl Copies {
    pub fn new(home: &Path) -> Self {
        Self(home.join("sandboxes"))
    }

    pub fn get(&self, name: &str) -> Option<Copy> {
        let file = valid(name).then(|| self.0.join(name).join("sandbox.json"))?;
        serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
    }

    pub fn list(&self) -> Vec<Copy> {
        let mut all: Vec<Copy> = std::fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| self.get(&e.file_name().to_string_lossy()))
            .collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    /// The copy `folder` is inside of.
    pub fn containing(&self, folder: &Path) -> Option<Copy> {
        self.list().into_iter().find(|c| folder.starts_with(&c.work))
    }

    pub fn create(&self, name: &str, source: &Path, purpose: &str) -> Result<Copy, String> {
        let name = name.trim().to_lowercase();
        if !valid(&name) {
            return Err("a sandbox name is letters, digits, - and _ (up to 40)".into());
        }
        let folder = self.0.join(&name);
        if folder.exists() {
            return Err(format!("there is already a sandbox called '{name}'"));
        }
        if source.starts_with(&self.0) {
            return Err("a sandbox cannot be copied from a sandbox".into());
        }
        let files = walk(source);
        let bytes: u64 = files.iter().filter_map(|f| std::fs::metadata(source.join(f)).ok()).map(|m| m.len()).sum();
        if files.len() > MOST_FILES || bytes > MOST_BYTES {
            return Err("that folder is too big for a sandbox: make one from a smaller project folder".into());
        }
        let work = folder.join("work");
        let copy = Copy { name: name.clone(), source: source.to_path_buf(), work: work.clone(), purpose: purpose.trim().into() };
        let made = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&work)?;
            for file in &files {
                let to = work.join(file);
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(source.join(file), to)?;
            }
            std::fs::write(
                work.join(NOTE),
                format!(
                    "# You are working in the sandbox '{name}'\n\nPurpose: {}\n\nThis folder is a COPY of `{}`: nothing you change here \
                     reaches the project unless the user applies it. Other sandboxes may be at work: the `sandbox` tool lists them, \
                     and sends and reads messages. Say plainly what you did and what you did not.\n",
                    copy.purpose,
                    source.display()
                ),
            )?;
            std::fs::write(folder.join("sandbox.json"), serde_json::to_string_pretty(&copy).unwrap_or_default())
        })();
        if let Err(e) = made {
            let _ = std::fs::remove_dir_all(&folder);
            return Err(format!("could not create the sandbox: {e}"));
        }
        Ok(copy)
    }

    /// What differs between the copy and the project as it is now.
    pub fn diff(&self, name: &str) -> Result<Vec<(Change, PathBuf)>, String> {
        let copy = self.get(name).ok_or_else(|| format!("there is no sandbox called '{name}'"))?;
        let mine: Vec<PathBuf> = walk(&copy.work).into_iter().filter(|f| f != Path::new(NOTE)).collect();
        let theirs = walk(&copy.source);
        let mut changes = Vec::new();
        for file in &mine {
            if !theirs.contains(file) {
                changes.push((Change::Added, file.clone()));
            } else if digest(&copy.work.join(file)) != digest(&copy.source.join(file)) {
                changes.push((Change::Changed, file.clone()));
            }
        }
        changes.extend(theirs.into_iter().filter(|f| !mine.contains(f)).map(|f| (Change::Removed, f)));
        Ok(changes)
    }

    /// Copies the changes back: those of `paths`, or all. Files the copy no longer has are only
    /// removed with `removals`. Returns `(copied, removed)`.
    pub fn apply(&self, name: &str, paths: &[String], removals: bool) -> Result<(usize, usize), String> {
        let copy = self.get(name).ok_or_else(|| format!("there is no sandbox called '{name}'"))?;
        if !copy.source.is_dir() {
            return Err(format!("the project folder is gone: {}", copy.source.display()));
        }
        let wanted: Vec<PathBuf> = paths.iter().map(|p| p.split(['/', '\\']).collect()).collect();
        let (mut copied, mut removed) = (0, 0);
        for (change, file) in self.diff(name)? {
            if !wanted.is_empty() && !wanted.contains(&file) {
                continue;
            }
            let to = copy.source.join(&file);
            // A link in the project must not carry the write outside it.
            let parent = to.parent().filter(|p| p.exists()).and_then(|p| p.canonicalize().ok());
            if parent.is_some_and(|p| copy.source.canonicalize().is_ok_and(|s| !p.starts_with(s))) || to.is_symlink() {
                return Err(format!("refused: '{}' leaves the project folder", file.display()));
            }
            match change {
                Change::Removed if removals => {
                    std::fs::remove_file(&to).map_err(|e| format!("{}: {e}", file.display()))?;
                    removed += 1;
                }
                Change::Removed => {}
                _ => {
                    if let Some(parent) = to.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    std::fs::copy(copy.work.join(&file), &to).map_err(|e| format!("{}: {e}", file.display()))?;
                    copied += 1;
                }
            }
        }
        Ok((copied, removed))
    }

    pub fn close(&self, name: &str) -> Result<(), String> {
        self.get(name).ok_or_else(|| format!("there is no sandbox called '{name}'"))?;
        std::fs::remove_dir_all(self.0.join(name)).map_err(|e| e.to_string())
    }

    fn messages(&self) -> Vec<Message> {
        std::fs::read_to_string(self.0.join("board.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    pub fn send(&self, from: &str, to: &str, text: &str) -> Result<u64, String> {
        let (to, text) = (to.trim().to_lowercase(), text.trim());
        if text.is_empty() || text.chars().count() > MOST_MESSAGE {
            return Err(format!("a message is 1 to {MOST_MESSAGE} characters"));
        }
        if to != "all" && to != "user" && self.get(&to).is_none() {
            return Err(format!("there is no sandbox called '{to}'"));
        }
        let all = self.messages();
        if from != "user" && all.iter().filter(|m| m.from == from).count() >= MOST_MESSAGES {
            return Err("this sandbox reached its limit of messages: stop here and report to the user".into());
        }
        let message = Message { id: all.last().map_or(0, |m| m.id) + 1, from: from.into(), to, text: text.into() };
        std::fs::create_dir_all(&self.0).map_err(|e| e.to_string())?;
        let line = serde_json::to_string(&message).map_err(|e| e.to_string())?;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join("board.jsonl"))
            .and_then(|mut f| writeln!(f, "{line}"))
            .map_err(|e| e.to_string())?;
        Ok(message.id)
    }

    pub fn read(&self, reader: &str, after: u64) -> String {
        let lines: Vec<String> = self
            .messages()
            .into_iter()
            .filter(|m| m.id > after && m.from != reader && (reader == "user" || m.to == "all" || m.to == reader))
            .map(|m| format!("#{} {} → {}: {}", m.id, m.from, m.to, m.text))
            .collect();
        if lines.is_empty() { "Nothing new.".into() } else { lines.join("\n") }
    }

    /// The `sandbox` tool, for whoever works in `root`.
    pub(crate) fn tool(&self, args: &serde_json::Value, root: &Path) -> Result<String, String> {
        let text = |key: &str| args[key].as_str().unwrap_or_default();
        let inside = self.containing(root);
        let me = inside.as_ref().map_or("user", |c| c.name.as_str());
        match args["action"].as_str().unwrap_or("list") {
            "list" => {
                let lines: Vec<String> = self
                    .list()
                    .iter()
                    .map(|c| format!("- {} · {} · {} changed · folder {}", c.name, c.purpose, self.diff(&c.name).map_or(0, |d| d.len()), c.work.display()))
                    .collect();
                Ok(format!("You are: {me}\n{}", if lines.is_empty() { "No sandboxes yet.".into() } else { lines.join("\n") }))
            }
            "send" => self.send(me, text("to"), text("text")).map(|id| format!("sent #{id}")),
            "read" => Ok(self.read(me, args["after"].as_u64().unwrap_or(0))),
            "create" if inside.is_some() => Err("a sandbox cannot create another sandbox".into()),
            "create" => self
                .create(text("name"), root, text("purpose"))
                .map(|c| format!("created '{}' at {}. The user opens an agent in it with /sandbox open {}.", c.name, c.work.display(), c.name)),
            "diff" => {
                let name = if text("name").is_empty() { me } else { text("name") };
                let lines: Vec<String> = self.diff(name)?.iter().take(200).map(|(c, f)| format!("{c:?} {}", f.display())).collect();
                Ok(if lines.is_empty() { "No differences from the project.".into() } else { lines.join("\n") })
            }
            "apply" | "close" if inside.is_some() => Err("only the user's session applies or closes a sandbox".into()),
            "apply" => {
                let paths: Vec<String> = text("paths").split([';', '\n']).map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).collect();
                let removals = args["removals"].as_bool() == Some(true);
                self.apply(text("name"), &paths, removals).map(|(c, r)| format!("{c} copied, {r} removed"))
            }
            "close" => self.close(text("name")).map(|()| "closed".into()),
            other => Err(format!("unknown action '{other}'")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_changes_nothing_until_applied() {
        let base = std::env::temp_dir().join(format!("stabia-copies-{}", std::process::id()));
        let (home, project) = (base.join("home"), base.join("project"));
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(project.join("target")).unwrap();
        std::fs::write(project.join("src/a.txt"), "one").unwrap();
        std::fs::write(project.join("old.txt"), "old").unwrap();
        std::fs::write(project.join("target/big"), "built").unwrap();
        let copies = Copies::new(&home);
        let copy = copies.create("Try-1", &project, "a try").unwrap();
        assert!(!copy.work.join("target").exists());
        std::fs::write(copy.work.join("src/a.txt"), "two").unwrap();
        std::fs::write(copy.work.join("new.txt"), "new").unwrap();
        std::fs::remove_file(copy.work.join("old.txt")).unwrap();
        assert_eq!(copies.diff("try-1").unwrap().len(), 3);
        assert_eq!(std::fs::read_to_string(project.join("src/a.txt")).unwrap(), "one");
        assert_eq!(copies.apply("try-1", &[], false).unwrap(), (2, 0));
        assert!(project.join("old.txt").exists() && !project.join(NOTE).exists());
        assert_eq!(copies.apply("try-1", &[], true).unwrap(), (0, 1));
        copies.send("user", "try-1", "hello").unwrap();
        assert!(copies.read("try-1", 0).contains("hello"));
        assert!(copies.create("../x", &project, "").is_err());
        copies.close("try-1").unwrap();
        let _ = std::fs::remove_dir_all(base);
    }
}
