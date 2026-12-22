//! Notes that outlive a conversation: about the user (every folder) and about one project. One
//! markdown file each; their names and descriptions go into the instructions, the text is read
//! when asked for. After Kodinn CLI's `MemoryStore`.

use std::path::{Path, PathBuf};

use crate::privacy_guard::shield::{PrivacyConfig, Shield};

const MAX_DESCRIPTION: usize = 200;
const MAX_BODY: usize = 20_000;
/// How long the list in the instructions may be.
const INDEX_CAP: usize = 8_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub name: String,
    pub description: String,
    /// `system` or `project`.
    pub scope: &'static str,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct Memory {
    system: PathBuf,
    project: PathBuf,
}

/// Names are file names: nothing that could reach outside the folder.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
}

/// A key, a password or a private key does not belong in a note.
fn holds_a_secret(text: &str) -> bool {
    let Ok(shield) = Shield::new(PrivacyConfig { enabled: true, ..Default::default() }) else {
        return false;
    };
    shield.mask(text) != text && {
        let found = shield.categories();
        found.iter().any(|(k, _)| ["API Key", "Private Key", "Password/Secret"].contains(&k.as_str()))
    }
}

impl Memory {
    /// Notes under `home`, those of a project kept apart by its folder.
    pub fn new(home: &Path, root: &Path) -> Self {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(root.to_string_lossy().to_lowercase().as_bytes());
        let key: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
        let base = home.join("memory");
        Self { system: base.join("system"), project: base.join("projects").join(key) }
    }

    fn folders(&self) -> [(&'static str, &Path); 2] {
        [("system", &self.system), ("project", &self.project)]
    }

    pub fn path_of(&self, name: &str) -> Option<PathBuf> {
        if !valid_name(name) {
            return None;
        }
        self.folders().iter().map(|(_, dir)| dir.join(format!("{name}.md"))).find(|p| p.is_file())
    }

    pub fn list(&self) -> Vec<Note> {
        let mut notes = Vec::new();
        for (scope, dir) in self.folders() {
            let mut here: Vec<Note> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let path = entry.path();
                    let name = path.file_stem()?.to_str()?.to_string();
                    if path.extension()? != "md" || !valid_name(&name) {
                        return None;
                    }
                    let text = std::fs::read_to_string(&path).ok()?;
                    let (first, body) = text.split_once('\n').unwrap_or((text.as_str(), ""));
                    Some(Note {
                        name,
                        description: first.trim_start_matches('#').trim().to_string(),
                        scope,
                        body: body.trim().to_string(),
                    })
                })
                .collect();
            here.sort_by(|a, b| a.name.cmp(&b.name));
            notes.append(&mut here);
        }
        notes
    }

    pub fn find(&self, name: &str) -> Option<Note> {
        self.list().into_iter().find(|n| n.name == name)
    }

    pub fn write(&self, name: &str, scope: &str, description: &str, body: &str) -> Result<(), String> {
        if !valid_name(name) {
            return Err("A note's name is short and kebab-case, like prefers-tabs.".into());
        }
        let dir = match scope {
            "system" => &self.system,
            "project" => &self.project,
            _ => return Err("A write needs a scope: 'system' for something about the user, 'project' for this project.".into()),
        };
        let description = description.replace(['\r', '\n'], " ");
        if description.chars().count() > MAX_DESCRIPTION {
            return Err(format!("Keep the description to one line under {MAX_DESCRIPTION} characters."));
        }
        if body.chars().count() > MAX_BODY {
            return Err(format!("Keep notes under {MAX_BODY} characters. A document belongs in a file."));
        }
        if holds_a_secret(&format!("{description}\n{body}")) {
            return Err("That looks like it holds a key or a password: notes do not keep secrets.".into());
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(format!("{name}.md")), format!("# {description}\n\n{body}\n")).map_err(|e| e.to_string())?;
        // One name, one note: the other scope's copy would answer in its place.
        let other = if scope == "system" { &self.project } else { &self.system };
        let _ = std::fs::remove_file(other.join(format!("{name}.md")));
        Ok(())
    }

    pub fn delete(&self, name: &str) -> bool {
        self.path_of(name).is_some_and(|path| std::fs::remove_file(path).is_ok())
    }

    /// The list for the instructions, empty when there is no note.
    pub fn index(&self) -> String {
        let notes = self.list();
        let mut out = String::new();
        let mut heading = "";
        for (i, note) in notes.iter().enumerate() {
            if note.scope != heading {
                heading = note.scope;
                out.push_str(if heading == "system" { "## About the user\n" } else { "## About this project\n" });
            }
            out.push_str(&format!("- {} — {}\n", note.name, note.description));
            if out.len() > INDEX_CAP {
                out.push_str(&format!("{} more: memory list shows them all.\n", notes.len() - i - 1));
                break;
            }
        }
        out
    }

    /// One call of the `memory` tool. A sub-agent only reads.
    pub fn call(&self, arguments: &serde_json::Value, read_only: bool) -> (bool, String) {
        let text = |key: &str| arguments[key].as_str().unwrap_or_default().trim();
        let name = text("name");
        match text("action") {
            "list" => {
                let lines: Vec<String> =
                    self.list().iter().map(|n| format!("{} · {} — {}", n.scope, n.name, n.description)).collect();
                (true, if lines.is_empty() { "No notes yet.".into() } else { lines.join("\n") })
            }
            "read" => match self.find(name) {
                Some(n) => (true, format!("# {} ({})\n{}\n\n{}", n.name, n.scope, n.description, n.body)),
                None => {
                    let names: Vec<String> = self.list().into_iter().map(|n| n.name).collect();
                    (false, format!("There is no note called '{name}'. Notes: {}.", names.join(", ")))
                }
            },
            "write" | "delete" if read_only => {
                (false, "You can read notes but not change them: say in your report what is worth keeping.".into())
            }
            "write" => match self.write(name, text("scope"), text("description"), text("content")) {
                Ok(()) => (true, format!("Saved '{name}'.")),
                Err(e) => (false, e),
            },
            "delete" if self.delete(name) => (true, format!("Deleted '{name}'.")),
            "delete" => (false, format!("There is no note called '{name}'.")),
            _ => (false, "memory needs an action: list, read, write or delete.".into()),
        }
    }
}
