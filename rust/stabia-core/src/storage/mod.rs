// Stabia Core — Cross-platform application paths and session folder management.
// Equivalent to the C# `AppPaths` / `SessionFolder` from KodinnCli.Core.Storage.

use std::path::PathBuf;

/// Where KodinnCli keeps its files across platforms.
///
/// Uses [`directories`] crate for platform-appropriate base directories.
#[derive(Debug, Clone)]
pub struct AppPaths {
    /// Base directory for all KodinnCli data.
    pub base_dir: PathBuf,
    /// Directory for individual session folders.
    pub sessions_dir: PathBuf,
}

impl AppPaths {
    /// Discover platform-default application directories.
    pub fn new() -> Self {
        let project_name = "stabia";

        // Use the configured data dir or default to the platform default.
        let base_dir = if let Ok(val) = std::env::var("STABIA_DATA_DIR") {
            PathBuf::from(val)
        } else {
            directories::ProjectDirs::from("", "", project_name)
                .map(|d| d.data_local_dir().to_path_buf())
                .unwrap_or_else(|| {
                    let mut p = PathBuf::from(".");
                    p.push(project_name);
                    p
                })
        };

        let sessions_dir = base_dir.join("sessions");

        Self {
            base_dir,
            sessions_dir,
        }
    }

    /// Ensure all required directories exist.
    pub fn ensure(&self) -> anyhow::Result<()> {
        fs_all(self.base_dir.as_path())?;
        fs_all(self.sessions_dir.as_path())?;
        Ok(())
    }
}

impl Default for AppPaths {
    fn default() -> Self {
        Self::new()
    }
}

fn fs_all<P: AsRef<std::path::Path>>(path: P) -> anyhow::Result<()> {
    std::fs::create_dir_all(&path)?;
    Ok(())
}

/// A single agent's session folder within the sessions directory.
#[derive(Debug, Clone)]
pub struct SessionFolder {
    /// The full path to this agent's folder.
    pub dir: PathBuf,
    /// Path to history.jsonl (if present).
    pub history_path: PathBuf,
    /// Legacy path to context.json (pre-0.9.30 sessions).
    pub context_path: PathBuf,
    /// Legacy transcript path.
    pub transcript_path: PathBuf,
}

impl SessionFolder {
    /// Create a session folder for the given agent ID.
    pub fn new(paths: &AppPaths, agent_id: &str) -> Self {
        let dir = paths.sessions_dir.join(agent_id);
        Self {
            dir: dir.clone(),
            history_path: dir.join("history.jsonl"),
            context_path: dir.join("context.json"),
            transcript_path: dir.join("transcript.txt"),
        }
    }

    /// Check if the folder exists.
    pub fn exists(&self) -> bool {
        self.dir.exists()
    }

    /// Read lines from a text file safely, returning None if the file doesn't exist.
    pub fn read_lines(path: &std::path::Path) -> Option<Vec<String>> {
        match std::fs::read_to_string(path) {
            Ok(content) => Some(content.lines().map(String::from).collect()),
            Err(_) => None,
        }
    }

    /// Read the entire file as a string, returning None on failure.
    pub fn read_str(path: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}
