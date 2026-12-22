/// Permission policy and rules for tool execution during agent turns.
/// Equivalent to the C# PermissionPolicy / PermissionRulesStore from KodinnCli.Core.Permissions.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Policy governing what actions require user approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionPolicy {
    /// Every action requires explicit user confirmation.
    AlwaysAsk,
    /// Apply changes within the current working folder without asking.
    Build,
    /// Read-only investigation mode; no edits or executions allowed.
    Plan,
    /// Automatic execution based on configured safe defaults.
    Auto,
}

impl Default for PermissionPolicy {
    fn default() -> Self {
        Self::AlwaysAsk
    }
}

impl PermissionPolicy {
    /// Check whether a given action type is allowed under this policy.
    pub fn allows(&self, action_type: ActionKind) -> bool {
        match self {
            PermissionPolicy::AlwaysAsk => false, // always ask first
            PermissionPolicy::Build => !matches!(action_type, ActionKind::ExecOutsideProject),
            PermissionPolicy::Plan => matches!(action_type, ActionKind::Read | ActionKind::Search),
            PermissionPolicy::Auto => true,
        }
    }
}

/// Categories of actions that may be performed by tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ActionKind {
    /// Reading file contents.
    Read,
    /// Searching for text patterns inside files.
    Search,
    /// Creating or overwriting files.
    Write,
    /// Deleting files or directories.
    Delete,
    /// Running a shell command.
    Exec,
    /// Executing a command outside the current project folder.
    ExecOutsideProject,
    /// Modifying configuration settings.
    ConfigChange,
    /// Making git operations.
    GitOp,
}

/// Stored permission rules with exception entries.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PermissionRulesStore {
    rules: HashMap<ActionKind, Vec<String>>,
    allowlist: Vec<String>,
    denylist: Vec<String>,
}
