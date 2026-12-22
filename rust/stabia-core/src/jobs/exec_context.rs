/// Execution context for tool operations — working directory, environment variables, timeouts.
/// Equivalent to the C# `ExecContext` / `JobContext` from KodinnCli.Core.Jobs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use serde::{Deserialize, Serialize};

/// Controls which users can invoke a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AdmissionLevel {
    /// No one can use this tool yet — always ask user first.
    #[default]
    AlwaysAsk,
    /// Allowed automatically without prompting.
    AllowAlways,
}

impl AdmissionLevel {
    pub fn needs_user_approval(&self) -> bool {
        matches!(self, AdmissionLevel::AlwaysAsk)
    }
}

/// Configures a single folder with a tool-admission policy.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FolderConfig {
    /// Absolute or relative path (relative to the workspace root).
    pub dir: String,
    /// How to handle sub-folders inside this one.
    pub inherit: Option<bool>,
}

mod admission_hashmap {
    use super::AdmissionLevel;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::collections::HashMap;

    pub fn serialize<S>(map: &HashMap<String, AdmissionLevel>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        use serde::ser::SerializeMap;
        let mut seq = serializer.serialize_map(Some(map.len()))?;
        for (k, v) in map {
            seq.serialize_entry(k, v)?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<HashMap<String, AdmissionLevel>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let pairs: HashMap<String, AdmissionLevel> = HashMap::deserialize(deserializer)?;
        Ok(pairs)
    }
}

/// A collection of per-folder policies combined with session-wide defaults.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PermissionPolicy {
    #[serde(default)]
    pub folders: Vec<FolderConfig>,
    #[serde(default, with = "admission_hashmap")]
    pub default_level: HashMap<String, AdmissionLevel>,
}

impl PermissionPolicy {
    /// Returns the admission level for the given tool name.
    pub fn get_admission_level(&self, tool_name: &str) -> AdmissionLevel {
        self.default_level
            .get(tool_name)
            .copied()
            .unwrap_or(AdmissionLevel::AlwaysAsk)
    }

    /// Returns true if tool_name is allowed without user approval everywhere.
    pub fn is_tool_allowed(&self, tool_name: &str) -> bool {
        !self.get_admission_level(tool_name).needs_user_approval()
    }

    /// Check if a path is contained within any allowed directory.
    pub fn contains_path(&self, path: &std::path::Path) -> bool {
        for folder in &self.folders {
            if path.starts_with(&folder.dir) {
                return true;
            }
            if let Some(true) = folder.inherit {
                // If inherit is true, allow subdirectories too (already covered by starts_with)
                return true;
            }
        }
        false
    }
}

/// Progress message sent via send_progress callback.
#[derive(Debug, Clone)]
pub struct ProgressMessage {
    /// Current percentage (0.0 – 100.0), or None if indeterminate.
    pub percent: f64,
    /// Human-readable status text.
    pub message: String,
}

/// Callback receiving the progress of a tool.
#[derive(Clone)]
pub struct ProgressSender(pub Arc<dyn Fn(&ProgressMessage) + Send + Sync>);

impl std::fmt::Debug for ProgressSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProgressSender")
    }
}

/// Execution context for tool operations — working directory, environment variables, timeouts.
#[derive(Debug, Clone)]
pub struct ExecContext {
    /// Working directory for command execution.
    pub work_dir: PathBuf,
    /// Environment variables injected into the process.
    pub env_vars: HashMap<String, String>,
    /// Maximum time before the job is forcibly terminated.
    pub timeout: Option<Duration>,
    /// Whether to capture and return stdout/stderr.
    pub capture_output: bool,
    /// Directory from which relative file paths resolve.
    pub working_directory: PathBuf,
    /// Paths the agent is allowed to access. Tools check this before touching the filesystem.
    pub allowed_paths: Arc<Mutex<Vec<PathBuf>>>,
    /// Security policy determining which tools require user confirmation.
    pub permission_policy: Arc<Mutex<Option<PermissionPolicy>>>,
    /// Directory where spill/output files go when a command's stdout/stderr exceed limits.
    pub output_dir: Option<PathBuf>,
    /// Callbacks raised when the tool reports progress or logs a line.
    pub progress_sender: Arc<Mutex<Option<ProgressSender>>>,
    /// Whether this agent may spawn sub-agents.
    pub allow_spawning_agents: bool,
}

impl ExecContext {
    /// Create a default execution context for the given working directory.
    pub fn new(work_dir: PathBuf) -> Self {
        let mut env_vars = HashMap::new();

        // Inherit PATH so system commands are accessible.
        if let Ok(path) = std::env::var("PATH") {
            env_vars.insert("PATH".to_string(), path);
        }

        // On Windows, add common paths; on Unix, do the same via PATH.
        #[cfg(target_os = "windows")]
        {
            if let Ok(system_root) = std::env::var("SystemRoot") {
                env_vars.insert(
                    "SYSTEMROOT".to_string(),
                    system_root.clone() + "\\System32",
                );
            }
        }

        Self {
            work_dir: work_dir.clone(),
            env_vars,
            timeout: Some(Duration::from_secs(60)),
            capture_output: true,
            working_directory: work_dir.clone(),
            allowed_paths: Arc::new(Mutex::new(vec![work_dir])),
            permission_policy: Arc::new(Mutex::new(None)),
            output_dir: None,
            progress_sender: Arc::new(Mutex::new(None)),
            allow_spawning_agents: false,
        }
    }

    /// Add an environment variable to this context.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env_vars.insert(key.into(), value.into());
        self
    }

    /// Set execution timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Disable output capture.
    pub fn no_capture(mut self) -> Self {
        self.capture_output = false;
        self
    }

    /// Get effective timeout (fallback to 60s if none set).
    pub fn get_timeout(&self) -> Duration {
        self.timeout.unwrap_or(Duration::from_secs(60))
    }

    /// Set allowed paths for sandboxing.
    pub fn set_allowed_paths(&self, paths: Vec<PathBuf>) {
        let mut guard = self.allowed_paths.lock().unwrap();
        *guard = paths;
    }

    /// Set the permission policy for this context.
    pub fn set_permission_policy(&self, policy: Option<PermissionPolicy>) {
        let mut guard = self.permission_policy.lock().unwrap();
        *guard = policy;
    }

    /// Set the output/spill directory for large command outputs.
    pub fn set_output_dir(&mut self, dir: PathBuf) {
        self.output_dir = Some(dir);
    }

    /// Set a progress reporter function.
    pub fn set_progress_callback<F>(&self, callback: F)
    where
        F: Fn(&ProgressMessage) + Send + Sync + 'static,
    {
        let mut guard = self.progress_sender.lock().unwrap();
        *guard = Some(ProgressSender(Arc::new(callback)));
    }

    /// Enable or disable sub-agent spawning.
    pub fn set_allow_spawning_agents(&mut self, allow: bool) {
        self.allow_spawning_agents = allow;
    }

    /// Get the current allowed paths.
    pub fn get_allowed_paths(&self) -> Vec<PathBuf> {
        self.allowed_paths.lock().unwrap().clone()
    }

    /// Get the current permission policy (if any).
    pub fn get_permission_policy(&self) -> Option<PermissionPolicy> {
        self.permission_policy.lock().unwrap().clone()
    }

    /// Send a progress update through the registered callback.
    pub fn send_progress(&self, percent: f64, message: &str) {
        let guard = self.progress_sender.lock().unwrap();
        if let Some(ref sender) = *guard {
            (sender.0)(&ProgressMessage {
                percent,
                message: message.to_string(),
            });
        }
    }
}

impl Default for ExecContext {
    fn default() -> Self {
        Self::new(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }
}
