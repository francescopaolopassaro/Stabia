//! A sub-agent that works in a git worktree of its own, so that it can change files without
//! touching the ones the conversation is working on.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use super::{Agent, EditMode};
use crate::jobs::{builtin_tools, ToolRegistry};

pub(super) struct Worktree {
    name: String,
    root: PathBuf,
    /// The commit it started from.
    base: String,
}

async fn git(folder: &Path, words: &[&str]) -> Option<String> {
    let out = tokio::process::Command::new("git").args(words).current_dir(folder).stdin(std::process::Stdio::null()).output().await.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

impl Worktree {
    fn folder(&self) -> PathBuf {
        self.root.join(".stabia").join("worktrees").join(&self.name)
    }

    /// Removes a worktree the job left as it found it; says where the work is otherwise.
    pub(super) async fn close(self) -> String {
        let folder = self.folder();
        let clean = git(&folder, &["status", "--porcelain"]).await.is_some_and(|s| s.is_empty())
            && git(&folder, &["rev-parse", "HEAD"]).await.is_some_and(|head| head == self.base);
        if clean && crate::tools::worktree::call(&json!({"action": "remove", "name": self.name}), &self.root).await.is_ok() {
            git(&self.root, &["branch", "-d", &format!("stabia/{}", self.name)]).await;
            return String::new();
        }
        format!("\n\n[its changes are in .stabia/worktrees/{}, on the branch stabia/{}]", self.name, self.name)
    }
}

impl Agent {
    /// A new worktree of the project for a sub-agent.
    pub(super) async fn isolate(&self) -> Result<Worktree, String> {
        if self.policy.edits() == EditMode::Plan {
            return Err("plan mode: no worktree is created".into());
        }
        let root = self.policy.root().to_path_buf();
        let base = git(&root, &["rev-parse", "HEAD"]).await.ok_or("a worktree needs a git repository with a commit")?;
        let name = format!("agent-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        crate::tools::worktree::call(&json!({"action": "create", "name": name}), &root).await?;
        Ok(Worktree { name, root, base })
    }

    /// Gives `child` the worktree as its project.
    pub(super) fn move_into(&self, child: &mut Agent, worktree: &Worktree) {
        let folder = worktree.folder();
        let kept: Vec<String> = child.tools.list_tools().iter().map(|t| t.to_string()).collect();
        let mut tools = ToolRegistry::new(folder.clone());
        builtin_tools::register_builtins(&mut tools);
        tools.retain(|name| kept.iter().any(|k| k == name));
        child.tools = tools;
        child.policy = Arc::new(self.policy.inside(&folder));
    }
}
