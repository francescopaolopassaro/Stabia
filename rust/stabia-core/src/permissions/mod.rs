//! Who may do what: the one gate every tool call passes before it runs.
//! Ported from `KodinnCli.Core.Permissions`.
//!
//! Not ported: the model that reviews requests in auto mode, hooks, the sandbox,
//! narrowed sub-agent policies and read-also folders.

pub mod command;
pub mod deny;
pub mod paths;
mod policy;
mod store;

#[cfg(test)]
mod tests;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

pub use policy::{PermissionPolicy, PermissionRequest};
pub use store::{scope_for, PermissionRulesStore, Rule};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionKind {
    Shell,
    FileRead,
    FileWrite,
    Http,
    Mcp,
    Tool,
    Plugin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TrustState {
    #[default]
    Unknown,
    Trusted,
    Untrusted,
}

/// When a write happens without asking. The strictest is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EditMode {
    #[default]
    AlwaysAsk,
    AcceptEdits,
    /// Read-only: nothing changes until the plan is accepted.
    Plan,
    /// Everything goes ahead in a trusted folder, with no review.
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionChoice {
    Once,
    Always,
    TrustFolder,
    Deny,
}

/// The person (or whoever stands for them) answering prompts.
#[async_trait]
pub trait Approver: Send + Sync {
    async fn ask(&self, request: &PermissionRequest, offer_trust: bool) -> PermissionChoice;
}

/// Refuses everything: for unattended runs.
pub struct DenyAll;

#[async_trait]
impl Approver for DenyAll {
    async fn ask(&self, _: &PermissionRequest, _: bool) -> PermissionChoice {
        PermissionChoice::Deny
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PermissionOutcome {
    Allowed,
    Denied(String),
}

pub struct PermissionGate {
    approver: Box<dyn Approver>,
    /// One prompt at a time.
    prompting: Mutex<()>,
}

/// Plan mode refuses outright whatever changes something.
fn plan_refuses(request: &PermissionRequest) -> bool {
    match request.kind {
        PermissionKind::FileRead => false,
        PermissionKind::FileWrite => !std::path::Path::new(&request.display)
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("plan.md")),
        PermissionKind::Shell => !command::is_read_only(request.what()),
        _ => true,
    }
}

impl PermissionGate {
    pub fn new(approver: impl Approver + 'static) -> Self {
        Self {
            approver: Box::new(approver),
            prompting: Mutex::new(()),
        }
    }

    pub async fn check(&self, policy: &PermissionPolicy, request: &PermissionRequest) -> PermissionOutcome {
        use PermissionOutcome::{Allowed, Denied};
        if policy.edits() == EditMode::Plan {
            if plan_refuses(request) {
                return Denied(
                    "Plan mode is read-only: do not change anything. Finish the plan and present it; \
                     the user switches to build mode to execute it."
                        .into(),
                );
            }
            // The plan file at the top of the project.
            if request.kind == PermissionKind::FileWrite
                && std::path::Path::new(&request.display).parent() == Some(policy.boundary())
            {
                return Allowed;
            }
        }
        // Auto mode asks nothing, trusted folder or not: that is what it is for.
        if policy.is_silently_allowed(request) || policy.edits() == EditMode::Auto {
            return Allowed;
        }

        let _turn = self.prompting.lock().await;
        // The answer to the prompt before this one may already cover it.
        if policy.is_silently_allowed(request) {
            return Allowed;
        }
        let mut shown = request.clone();
        if shown.always_rule.is_some() && !policy.rule_could_match(request) {
            shown.always_rule = None;
        }
        let offer_trust = matches!(request.kind, PermissionKind::FileRead | PermissionKind::FileWrite)
            && policy.trust() != TrustState::Trusted
            && policy.can_be_trusted()
            && policy.is_in_boundary(std::path::Path::new(&request.display));

        match self.approver.ask(&shown, offer_trust).await {
            PermissionChoice::Once => Allowed,
            PermissionChoice::Always => {
                if let Some(rule) = &shown.always_rule {
                    if let Err(e) = policy.rules().add(policy.root(), request.kind, rule) {
                        tracing::warn!("could not save this rule for next time: {e}");
                    }
                }
                Allowed
            }
            PermissionChoice::TrustFolder if offer_trust => {
                if let Err(e) = policy.rules().set_trust(policy.root(), TrustState::Trusted) {
                    tracing::warn!("could not save folder trust for next time: {e}");
                }
                Allowed
            }
            _ => Denied(format!(
                "permission denied by the user: {}. Do not retry this operation or plan it again \
                 unless the user explicitly asks.",
                request.display
            )),
        }
    }
}
