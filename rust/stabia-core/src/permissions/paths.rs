//! Paths as the filesystem really sees them. Ported from the C# `PathResolver`.

use std::path::{Component, Path, PathBuf};

/// Follows links and applies `..` in order, also for paths that do not exist yet.
/// A relative `path` is taken from `base`.
pub fn real_path(base: &Path, path: &Path) -> PathBuf {
    resolve(&base.join(path), 0)
}

fn resolve(path: &Path, depth: u8) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                resolved.push(name);
                if let Ok(real) = resolved.canonicalize() {
                    resolved = plain(real);
                } else if let Ok(target) = std::fs::read_link(&resolved) {
                    // A dangling link: writing through it would land at its target.
                    if depth < 40 {
                        let parent = resolved.parent().map(Path::to_path_buf).unwrap_or_default();
                        resolved = resolve(&parent.join(target), depth + 1);
                    }
                }
            }
            other => resolved.push(other),
        }
    }
    resolved
}

/// Drops the Windows verbatim prefix that `canonicalize` adds.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str() {
        Some(s) if s.starts_with(r"\\?\UNC\") => PathBuf::from(format!(r"\\{}", &s[8..])),
        Some(s) if s.starts_with(r"\\?\") => PathBuf::from(&s[4..]),
        _ => path,
    }
}

/// Whether `path` is `folder` or lies under it. Both must already be real paths.
pub fn contains(folder: &Path, path: &Path) -> bool {
    path.starts_with(folder)
}

/// A filesystem root may not be trusted or granted as a whole.
pub fn is_filesystem_root(path: &Path) -> bool {
    !path.components().any(|c| matches!(c, Component::Normal(_)))
}
