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
        has.join(", ")
    }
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
        return Err("that repository holds no commands, skills, agents or mcp.json".into());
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
