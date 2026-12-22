//! The instruction files of a project and of its user, put in front of the model.

use std::path::{Path, PathBuf};

/// The first of these names found anywhere between the repository's root and here is the one used.
const NAMES: [&str; 5] = ["STABIA.md", "KODINN.md", "KODINNCLI.md", "AGENTS.md", "CLAUDE.md"];
const MOST_CHARS: usize = 20_000;

/// The folders from the repository's root down to `start`; only `start` outside a repository.
fn levels(start: &Path, home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for folder in start.ancestors() {
        // The home folder is the user's, not a project's.
        if folder == home && !found.is_empty() {
            break;
        }
        found.push(folder.to_path_buf());
        if folder.join(".git").exists() {
            found.reverse();
            return found;
        }
    }
    vec![start.to_path_buf()]
}

/// The file's text, when it is there and does not lead outside `inside` through a link.
fn read(file: &Path, inside: &Path) -> Option<String> {
    let real = file.canonicalize().ok()?;
    if !real.starts_with(inside.canonicalize().ok()?) {
        tracing::warn!("{} links outside the repository: not read", file.display());
        return None;
    }
    let text = std::fs::read_to_string(real).ok()?;
    let text = text.trim();
    let mut cut: String = text.chars().take(MOST_CHARS).collect();
    if cut.len() < text.len() {
        cut.push_str("\n\n[truncated]");
    }
    (!cut.is_empty()).then_some(cut)
}

/// The user's own file, then the project's, outermost first. The project's only when `trusted`.
pub fn find(root: &Path, home: &Path, trusted: bool) -> Vec<(PathBuf, String)> {
    let own = home.join(".stabia");
    let mut found: Vec<(PathBuf, String)> = Vec::new();
    let global = own.join(NAMES[0]);
    found.extend(read(&global, &own).map(|text| (global, text)));
    if !trusted {
        return found;
    }
    let folders = levels(root, home);
    let Some(top) = folders.first() else { return found };
    for name in NAMES {
        let files: Vec<(PathBuf, String)> = folders
            .iter()
            .filter_map(|folder| {
                let file = folder.join(name);
                read(&file, top).map(|text| (file, text))
            })
            .collect();
        if !files.is_empty() {
            found.extend(files);
            break;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_repository_is_walked_up_and_no_further() {
        let home = std::env::temp_dir().join(format!("stabia-rules-{}", std::process::id()));
        let here = home.join("work/repo/sub");
        std::fs::create_dir_all(&here).unwrap();
        std::fs::create_dir_all(home.join("work/repo/.git")).unwrap();
        std::fs::create_dir_all(home.join(".stabia")).unwrap();
        for (file, text) in [(".stabia/STABIA.md", "mine"), ("work/AGENTS.md", "above the repo"), ("work/repo/AGENTS.md", "root"), ("work/repo/sub/AGENTS.md", "sub"), ("work/repo/sub/CLAUDE.md", "other")] {
            std::fs::write(home.join(file), text).unwrap();
        }
        let texts = |trusted| find(&here, &home, trusted).into_iter().map(|f| f.1).collect::<Vec<_>>();
        assert_eq!(texts(true), ["mine", "root", "sub"]);
        assert_eq!(texts(false), ["mine"]);
        let _ = std::fs::remove_dir_all(home);
    }
}
