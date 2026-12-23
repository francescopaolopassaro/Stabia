//! Plugins: a folder that adds commands, skills, agent types and MCP servers together, kept in
//! `~/.stabia/plugins/NAME` and installed from git. Only the user's own: a project cannot bring
//! one.
//!
//! ```text
//! NAME/plugin.json        {"description": "..."}   (optional)
//! NAME/commands/*.md      slash commands
//! NAME/skills/*/SKILL.md
//! NAME/agents/*.md
//! NAME/mcp.json           MCP servers
//! ```

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Plugin {
    pub name: String,
    pub description: String,
    pub folder: PathBuf,
}

impl Plugin {
    /// What it brings, for the list.
    pub fn parts(&self) -> String {
        let has: Vec<&str> = ["commands", "skills", "agents", "mcp.json"]
            .into_iter()
            .filter(|p| self.folder.join(p).exists())
            .collect();
        let mut parts = has.join(", ");
        let native = std::fs::read_dir(&self.folder).into_iter().flatten().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".plugin.json"));
        if native {
            if !parts.is_empty() {
                parts.push_str(", ");
            }
            parts.push_str("a native library");
        }
        parts
    }

    /// The first heading of its README.
    pub fn title(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.folder.join("README.md")).ok()?;
        text.lines().find_map(|l| l.strip_prefix("# ")).map(|t| t.trim().chars().take(120).collect())
    }
}

const MOST_UNPACKED: u64 = 200 * 1024 * 1024;

/// Unpacks a zip into `folder`; a name that would leave it refuses the whole archive.
fn unpack(archive: &Path, folder: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("not a zip: {e}"))?;
    let mut total = 0;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let inside = entry.enclosed_name().ok_or_else(|| format!("'{}' would leave the plugin's folder", entry.name()))?;
        let target = folder.join(inside);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&target).map_err(|e| e.to_string())?;
        // Counted as written: what the archive declares is not to be believed.
        total += std::io::copy(&mut std::io::Read::take(&mut entry, MOST_UNPACKED - total + 1), &mut out).map_err(|e| e.to_string())?;
        if total > MOST_UNPACKED {
            return Err("the archive unpacks to more than 200 MB".into());
        }
    }
    Ok(())
}

fn install_zip(home: &Path, archive: &Path) -> Result<Plugin, String> {
    let name = archive.file_stem().and_then(|n| n.to_str()).filter(|n| valid_name(n)).ok_or("the file's name cannot name a folder")?;
    let folder = home.join("plugins").join(name);
    if folder.exists() {
        return Err(format!("'{name}' is already installed: remove it first"));
    }
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let done = unpack(archive, &folder).and_then(|()| {
        let plugin = read(folder.clone()).ok_or("the folder could not be read")?;
        if plugin.parts().is_empty() {
            return Err("the zip holds no commands, skills, agents, mcp.json or native plugin".into());
        }
        Ok(plugin)
    });
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&folder);
    }
    done
}

fn read(folder: PathBuf) -> Option<Plugin> {
    let name = folder.file_name()?.to_str()?.to_string();
    let description = std::fs::read_to_string(folder.join("plugin.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["description"].as_str().map(str::to_string))
        .unwrap_or_default();
    Some(Plugin { name, description, folder })
}

/// The installed plugins, and those of `extra` folders (`--plugin-dir`).
pub fn plugins(home: &Path, extra: &[PathBuf]) -> Vec<Plugin> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(home.join("plugins"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    folders.sort();
    folders.extend(extra.iter().filter(|p| p.is_dir()).cloned());
    folders.into_iter().filter_map(read).collect()
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(['.', '-']) && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// Clones `source` (`owner/repo` on GitHub, or an https address) as a plugin.
pub async fn install(home: &Path, source: &str) -> Result<Plugin, String> {
    let source = source.trim().trim_end_matches('/');
    if source.to_ascii_lowercase().ends_with(".zip") && !source.starts_with("https://") {
        return install_zip(home, Path::new(source));
    }
    let address = if source.starts_with("https://") {
        source.to_string()
    } else if source.split('/').count() == 2 && source.split('/').all(valid_name) {
        format!("https://github.com/{source}.git")
    } else {
        return Err("give owner/repo or an https address".into());
    };
    let name = source.rsplit('/').next().unwrap_or_default().trim_end_matches(".git");
    if !valid_name(name) {
        return Err("the repository name cannot name a folder".into());
    }
    let folder = home.join("plugins").join(name);
    if folder.exists() {
        return Err(format!("'{name}' is already installed: remove it first"));
    }
    std::fs::create_dir_all(home.join("plugins")).map_err(|e| e.to_string())?;
    let out = tokio::process::Command::new("git")
        .args(["clone", "--depth", "1", "--", &address])
        .arg(&folder)
        .stdin(std::process::Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let plugin = read(folder.clone()).ok_or("the folder could not be read")?;
    if plugin.parts().is_empty() {
        let _ = remove(home, name);
        return Err("that repository holds no commands, skills, agents, mcp.json or native plugin".into());
    }
    Ok(plugin)
}

pub fn remove(home: &Path, name: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err("no such plugin".into());
    }
    let folder = home.join("plugins").join(name);
    if !folder.is_dir() {
        return Err(format!("no plugin '{name}'"));
    }
    // Git keeps its objects read-only, which Windows will not delete.
    fn writable(path: &Path) {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                writable(&entry.path());
            } else if let Ok(meta) = entry.metadata() {
                let mut mode = meta.permissions();
                if cfg!(windows) && mode.readonly() {
                    #[allow(clippy::permissions_set_readonly_false)]
                    mode.set_readonly(false);
                    let _ = std::fs::set_permissions(entry.path(), mode);
                }
            }
        }
    }
    writable(&folder);
    std::fs::remove_dir_all(&folder).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_is_listed_with_its_parts_and_removed() {
        let home = std::env::temp_dir().join(format!("stabia-plugins-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(home.join("plugins/demo/commands")).unwrap();
        std::fs::write(home.join("plugins/demo/plugin.json"), r#"{"description":"A demo"}"#).unwrap();
        let found = plugins(&home, &[]);
        assert_eq!((found[0].name.as_str(), found[0].description.as_str(), found[0].parts().as_str()), ("demo", "A demo", "commands"));
        assert!(remove(&home, "../x").is_err());
        remove(&home, "demo").unwrap();
        assert!(plugins(&home, &[]).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[cfg(test)]
mod zip_tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_zip_installs_inside_its_folder_only() {
        let base = std::env::temp_dir().join(format!("stabia-zip-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let make = |name: &str, entries: &[(&str, &str)]| {
            let path = base.join(name);
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for (entry, text) in entries {
                zip.start_file(*entry, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
            path
        };
        let good = make("good.zip", &[("commands/hello.md", "hi"), ("README.md", "# Says hello\n")]);
        let added = install_zip(&base, &good).unwrap();
        assert_eq!((added.parts().as_str(), added.title().as_deref()), ("commands", Some("Says hello")));
        let bad = make("bad.zip", &[("commands/x.md", "x"), ("../../out.txt", "no")]);
        assert!(install_zip(&base, &bad).unwrap_err().contains("leave"));
        assert!(!base.join("plugins/bad").exists() && !base.join("out.txt").exists());
        std::fs::remove_dir_all(base).unwrap();
    }
}
