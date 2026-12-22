//! The folders of the project, opened one at a time.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Rows listed before the rest is left out.
const MOST_ROWS: usize = 600;
const SKIPPED: [&str; 6] = [".git", "target", "node_modules", "bin", "obj", "__pycache__"];

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entry {
    pub path: PathBuf,
    pub depth: usize,
    /// `Some(open)` for a folder.
    pub folder: Option<bool>,
}

impl Entry {
    pub fn text(&self) -> String {
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let pad = "  ".repeat(self.depth);
        match self.folder {
            Some(open) => format!("{pad}{} {name}/", if open { "▾" } else { "▸" }),
            None => format!("{pad}  {name}"),
        }
    }
}

/// What is visible of the tree: folders first, only the open ones with their content.
pub(crate) fn list(root: &Path, open: &BTreeSet<PathBuf>) -> Vec<Entry> {
    let mut found = Vec::new();
    walk(root, open, 0, &mut found);
    found
}

fn walk(folder: &Path, open: &BTreeSet<PathBuf>, depth: usize, found: &mut Vec<Entry>) {
    let Ok(read) = std::fs::read_dir(folder) else { return };
    let mut entries: Vec<(bool, String, PathBuf)> = read
        .flatten()
        .map(|e| (e.file_type().is_ok_and(|t| t.is_dir()), e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|e| !(e.0 && SKIPPED.contains(&e.1.as_str())))
        .collect();
    entries.sort_by_key(|e| (!e.0, e.1.to_lowercase()));
    for (is_folder, _, path) in entries {
        if found.len() >= MOST_ROWS {
            return;
        }
        let shown = is_folder && open.contains(&path);
        found.push(Entry { path: path.clone(), depth, folder: is_folder.then_some(shown) });
        if shown {
            walk(&path, open, depth + 1, found);
        }
    }
}
