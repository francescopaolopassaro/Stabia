//! What can follow an `@` being typed: the files and folders of the project.

use std::path::Path;

/// Entries looked at before giving up on a large tree.
const MOST_SEEN: usize = 20_000;
const MOST_SHOWN: usize = 40;
/// Build output and version control: never what is meant.
const SKIPPED: [&str; 7] = [".git", "target", "node_modules", "bin", "obj", ".venv", "__pycache__"];

/// The `@` token the cursor is in: where it starts, and what follows the sign.
pub(crate) fn token(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let before = &text[..cursor];
    let at = before.rfind('@')?;
    if before[..at].chars().next_back().is_some_and(|c| !c.is_whitespace() && c != '(') {
        return None;
    }
    let typed = &before[at + 1..];
    match typed.strip_prefix('"') {
        Some(quoted) => (!quoted.contains('"')).then_some((at, quoted)),
        None => (!typed.contains(char::is_whitespace)).then_some((at, typed)),
    }
}

/// Paths under `root` for what was typed, folders first; folders end with `/`. Without a `/` the
/// whole tree is searched by name.
pub(crate) fn find(root: &Path, typed: &str) -> Vec<String> {
    let typed = typed.replace('\\', "/");
    let (folder, needle) = typed.rfind('/').map_or(("", typed.as_str()), |at| typed.split_at(at + 1));
    let needle = needle.to_lowercase();
    let deep = folder.is_empty() && !needle.is_empty();
    let mut waiting = std::collections::VecDeque::from([folder.to_string()]);
    let (mut found, mut seen) = (Vec::new(), 0);
    while let Some(prefix) = waiting.pop_front() {
        // `join` keeps an absolute folder as it is.
        let Ok(entries) = std::fs::read_dir(root.join(&prefix)) else { continue };
        for entry in entries.flatten() {
            seen += 1;
            let name = entry.file_name().to_string_lossy().into_owned();
            // Links are not followed: a tree can point back into itself.
            let is_folder = entry.file_type().is_ok_and(|t| t.is_dir());
            if SKIPPED.contains(&name.as_str()) || (name.starts_with('.') && !needle.starts_with('.')) {
                continue;
            }
            let path = format!("{prefix}{name}{}", if is_folder { "/" } else { "" });
            if deep && is_folder {
                waiting.push_back(path.clone());
            }
            if name.to_lowercase().contains(&needle) {
                found.push(path);
            }
        }
        if seen >= MOST_SEEN || found.len() >= MOST_SHOWN * 4 {
            break;
        }
    }
    found.sort_by_key(|p| (!p.ends_with('/'), p.matches('/').count(), p.to_lowercase()));
    found.truncate(MOST_SHOWN);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_found_and_its_paths_listed() {
        assert_eq!(token("see @src/ma", 11), Some((4, "src/ma")));
        assert_eq!(token("@\"my fo", 7), Some((0, "my fo")));
        assert_eq!(token("me@example", 10), None);
        assert_eq!(token("@a b", 4), None);
        let root = std::env::temp_dir().join(format!("stabia-paths-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        for file in ["src/deep/Main.rs", "main.txt", "target/main.o", ".main"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        assert_eq!(find(&root, "main"), ["main.txt", "src/deep/Main.rs"]);
        assert_eq!(find(&root, "src/"), ["src/deep/"]);
        assert_eq!(find(&root, ""), ["src/", "main.txt"]);
        let _ = std::fs::remove_dir_all(root);
    }
}
