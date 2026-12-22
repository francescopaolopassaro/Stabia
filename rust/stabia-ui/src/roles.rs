//! `/roles`: which model answers each role, as in Kodinn's multi-provider teams. A role is an
//! agent type (planner, builder, review, test, explore, general or one of yours). Kept in
//! `~/.stabia/roles.json`; more than one entry for a role means fallbacks, tried in order.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use stabia_core::llm::failover::FailoverRouter;
use stabia_core::llm::{ChatMessage, LlmProvider, LlmStream, ProviderError, ToolDefinition};
use tokio_util::sync::CancellationToken;


use crate::app::App;
use crate::settings;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct Choice {
    pub provider: String,
    #[serde(default)]
    pub model: Option<String>,
}

pub(crate) type Roles = BTreeMap<String, Vec<Choice>>;

pub(crate) fn load(home: &Path) -> Roles {
    std::fs::read_to_string(home.join("roles.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(home: &Path, roles: &Roles) -> Result<(), String> {
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(roles).map_err(|e| e.to_string())?;
    std::fs::write(home.join("roles.json"), text).map_err(|e| e.to_string())
}

/// The providers of the roles; `make` builds one, and a role that cannot be built keeps the
/// lead's model and is reported.
pub(crate) fn build(
    roles: &Roles,
    make: impl Fn(&Choice) -> Result<Box<dyn LlmProvider>, String>,
) -> (HashMap<String, Box<dyn LlmProvider>>, Vec<String>) {
    let mut built = HashMap::new();
    let mut problems = Vec::new();
    for (role, choices) in roles {
        let mut chain = Vec::new();
        for choice in choices {
            match make(choice) {
                Ok(provider) => chain.push(provider),
                Err(e) => problems.push(format!("role {role}, {}: {e}", choice.provider)),
            }
        }
        match chain.len() {
            0 => {}
            1 => built.extend(chain.pop().map(|p| (role.clone(), p))),
            _ => {
                built.insert(role.clone(), Box::new(FailoverRouter::new(chain)) as Box<dyn LlmProvider>);
            }
        }
    }
    (built, problems)
}

/// A shared provider where an owned one is wanted.
pub(crate) struct Held(pub Arc<dyn LlmProvider>);

#[async_trait]
impl LlmProvider for Held {
    fn provider_id(&self) -> &str {
        self.0.provider_id()
    }

    fn display_name(&self) -> &str {
        self.0.display_name()
    }

    fn model_id(&self) -> &str {
        self.0.model_id()
    }

    fn supports_tool_calling(&self) -> bool {
        self.0.supports_tool_calling()
    }

    fn supports_streaming(&self) -> bool {
        self.0.supports_streaming()
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        self.0.chat_stream(messages, tools, cancel).await
    }
}

pub(crate) fn shared(built: HashMap<String, Box<dyn LlmProvider>>) -> HashMap<String, Arc<dyn LlmProvider>> {
    built.into_iter().map(|(role, provider)| (role, Arc::from(provider))).collect()
}

pub(crate) fn run(app: &mut App, command: &str, rest: &[&str]) -> bool {
    if command != "/roles" {
        return false;
    }
    let home = settings::home();
    let mut roles = load(&home);
    match rest {
        [] => {
            let mut text = String::from("Model of each role (none set: the tab's model)\n");
            for (role, choices) in &roles {
                let chain: Vec<String> =
                    choices.iter().map(|c| format!("{} {}", c.provider, c.model.as_deref().unwrap_or(""))).collect();
                text.push_str(&format!("  {role}: {}\n", chain.join(" → ")));
            }
            text.push_str("/roles ROLE PROVIDER [MODEL] · /roles ROLE + PROVIDER [MODEL] (fallback) · /roles ROLE off");
            app.info(text);
        }
        [role, "off"] => {
            roles.remove(*role);
            match save(&home, &roles) {
                Ok(()) => {
                    app.apply_roles();
                    app.info(format!("{role} follows the tab's model again."));
                }
                Err(e) => app.error(e),
            }
        }
        [role, tail @ ..] => {
            let (fallback, tail) = match tail {
                ["+", rest @ ..] => (true, rest),
                rest => (false, rest),
            };
            let Some(provider) = tail.first() else { return { app.error("/roles ROLE PROVIDER [MODEL]"); true } };
            let choice = Choice { provider: provider.to_string(), model: tail.get(1).map(|m| m.to_string()) };
            if let Err(e) = app.try_provider(&choice) {
                app.error(e);
                return true;
            }
            let chain = roles.entry(role.to_string()).or_default();
            if !fallback {
                chain.clear();
            }
            chain.push(choice);
            match save(&home, &roles) {
                Ok(()) => {
                    app.apply_roles();
                    app.info(format!("{role} is answered by {provider}."));
                }
                Err(e) => app.error(e),
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use stabia_core::llm::MockProvider;

    #[test]
    fn a_role_with_fallbacks_becomes_one_provider_and_a_bad_one_is_reported() {
        let choice = |p: &str| Choice { provider: p.into(), model: None };
        let roles: Roles = [("planner".to_string(), vec![choice("a"), choice("b")]), ("test".to_string(), vec![choice("none")])]
            .into_iter()
            .collect();
        let (built, problems) = build(&roles, |c| {
            if c.provider == "none" {
                Err("not configured".into())
            } else {
                Ok(Box::new(MockProvider::new([])) as Box<dyn LlmProvider>)
            }
        });
        assert_eq!(built["planner"].provider_id(), "failover");
        assert!(!built.contains_key("test") && problems.len() == 1);
    }
}
