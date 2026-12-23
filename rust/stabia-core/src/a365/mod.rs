//! Microsoft Agent 365: telemetry, the MCP servers it governs, and the endpoint it calls.
//! Nothing is created or sent unless `STABIA_A365=1`; Kodinn CLI's `KODINNCLI_A365*` variables work too.

pub mod auth;
pub mod server;
pub mod telemetry;
pub mod tooling;

/// The Agent 365 observability resource.
pub const RESOURCE: &str = "9b975845-388f-4429-889e-eab1ef63949c";

static SETTINGS: once_cell::sync::OnceCell<Settings> = once_cell::sync::OnceCell::new();

/// The secrets that are read once and then taken out of the environment.
const SECRETS: [&str; 4] =
    ["STABIA_A365_CLIENT_SECRET", "KODINNCLI_A365_CLIENT_SECRET", "STABIA_A365_CLIENT_CERT_PASSWORD", "KODINNCLI_A365_CLIENT_CERT_PASSWORD"];

/// The settings of this process.
pub fn settings() -> &'static Settings {
    SETTINGS.get_or_init(Settings::from_env)
}

/// Keeps the secrets to Stabia: what it starts, shell commands included, does not inherit them.
pub fn take_secrets() {
    settings();
    SECRETS.iter().for_each(|name| std::env::remove_var(name));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Target {
    #[default]
    Agent365,
    /// One JSON request per line in `logs/telemetry.jsonl`, to try it without an account.
    File,
    Otlp,
}

#[derive(Clone, Default)]
pub struct Settings {
    pub enabled: bool,
    pub target: Target,
    pub record_content: bool,
    pub tenant_id: String,
    pub agent_id: String,
    pub blueprint_id: String,
    pub agent_name: String,
    pub agent_description: String,
    pub agent_version: String,
    pub agentic_user_id: String,
    pub agentic_user_email: String,
    /// The Entra object id of the person at the keyboard.
    pub user_id: String,
    pub client_id: String,
    pub client_secret: String,
    pub certificate: String,
    pub certificate_password: String,
    pub s2s: bool,
    pub scope: String,
    pub tooling: bool,
    pub otlp_endpoint: String,
}

impl Settings {
    pub fn from_env() -> Self {
        Self::from(|name| std::env::var(name).ok())
    }

    pub fn from(get: impl Fn(&str) -> Option<String>) -> Self {
        let read = |name: &str| {
            ["STABIA_A365", "KODINNCLI_A365"]
                .iter()
                .filter_map(|prefix| get(&if name.is_empty() { prefix.to_string() } else { format!("{prefix}_{name}") }))
                .map(|v| v.trim().to_string())
                .find(|v| !v.is_empty())
                .unwrap_or_default()
        };
        let on = |v: &str| ["1", "true", "yes", "on"].iter().any(|w| v.eq_ignore_ascii_case(w));
        let or = |v: String, other: &str| if v.is_empty() { other.to_string() } else { v };
        Settings {
            enabled: on(&read("")),
            target: match read("EXPORT").to_lowercase().as_str() {
                "file" | "console" => Target::File,
                "otlp" => Target::Otlp,
                _ => Target::Agent365,
            },
            record_content: on(&read("RECORD_CONTENT")),
            tenant_id: read("TENANT_ID"),
            agent_id: read("AGENT_ID"),
            blueprint_id: read("BLUEPRINT_ID"),
            agent_name: or(read("AGENT_NAME"), "Stabia"),
            agent_description: read("AGENT_DESCRIPTION"),
            agent_version: or(read("AGENT_VERSION"), env!("CARGO_PKG_VERSION")),
            agentic_user_id: read("AGENTIC_USER_ID"),
            agentic_user_email: read("AGENTIC_USER_EMAIL"),
            user_id: read("USER_ID"),
            client_id: read("CLIENT_ID"),
            client_secret: read("CLIENT_SECRET"),
            certificate: read("CLIENT_CERT_PATH"),
            certificate_password: read("CLIENT_CERT_PASSWORD"),
            s2s: match read("S2S").as_str() {
                "" => true,
                v => on(v),
            },
            scope: read("SCOPE"),
            tooling: on(&read("TOOLING")),
            otlp_endpoint: read("OTLP_ENDPOINT"),
        }
    }

    fn missing_credentials(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.agent_id.is_empty() {
            missing.push("STABIA_A365_AGENT_ID");
        }
        if self.tenant_id.is_empty() {
            missing.push("STABIA_A365_TENANT_ID");
        }
        if self.client_id.is_empty() {
            missing.push("STABIA_A365_CLIENT_ID");
        }
        if self.client_secret.is_empty() && self.certificate.is_empty() {
            missing.push("STABIA_A365_CLIENT_SECRET or STABIA_A365_CLIENT_CERT_PATH");
        }
        missing
    }

    /// What keeps the telemetry from being sent.
    pub fn problems(&self) -> Vec<&'static str> {
        match self.target {
            _ if !self.enabled => Vec::new(),
            Target::Agent365 => self.missing_credentials(),
            Target::Otlp if self.otlp_endpoint.is_empty() => vec!["STABIA_A365_OTLP_ENDPOINT"],
            _ => Vec::new(),
        }
    }

    pub fn tooling_problems(&self) -> Vec<&'static str> {
        if self.enabled && self.tooling { self.missing_credentials() } else { Vec::new() }
    }

    /// For `/a365`: never a secret.
    pub fn describe(&self) -> String {
        if !self.enabled {
            return "Agent 365 is off: nothing is sent. To turn it on, set STABIA_A365=1 before starting Stabia, with \
                    STABIA_A365_AGENT_ID, STABIA_A365_TENANT_ID, STABIA_A365_CLIENT_ID and STABIA_A365_CLIENT_SECRET \
                    (or STABIA_A365_CLIENT_CERT_PATH). STABIA_A365_EXPORT=file writes the spans to logs/telemetry.jsonl \
                    instead, to try it without an account."
                .into();
        }
        let missing = self.problems();
        if !missing.is_empty() {
            return format!("Agent 365 is on but not set up: missing {}. Nothing is sent.", missing.join(", "));
        }
        let dash = |v: &str| if v.is_empty() { "-".to_string() } else { v.to_string() };
        let mut text = format!(
            "Agent 365: on, to {:?}. Agent \"{}\" ({}), tenant {}.\nMessage text and tool arguments: {}.\nMCP servers: {}.",
            self.target,
            self.agent_name,
            dash(&self.agent_id),
            dash(&self.tenant_id),
            if self.record_content { "SENT (STABIA_A365_RECORD_CONTENT is on)" } else { "not sent" },
            if self.tooling { "taken from Agent 365" } else { "not asked for (STABIA_A365_TOOLING=1)" },
        );
        if self.target == Target::Agent365 && self.user_id.is_empty() {
            text.push_str("\nSTABIA_A365_USER_ID is not set: Agent 365 wants the Entra object id of the caller on every span.");
        }
        if let Some(e) = telemetry::last_error() {
            text.push_str(&format!("\nLast problem: {e}"));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_read_both_prefixes_and_say_what_is_missing() {
        assert!(Settings::from(|_| None).problems().is_empty());
        let s = Settings::from(|n| match n {
            "STABIA_A365" => Some("on".into()),
            "KODINNCLI_A365_AGENT_ID" => Some("a".into()),
            "STABIA_A365_CLIENT_SECRET" => Some("very-secret".into()),
            _ => None,
        });
        assert_eq!(s.agent_id, "a");
        assert_eq!(s.problems(), ["STABIA_A365_TENANT_ID", "STABIA_A365_CLIENT_ID"]);
        assert!(s.s2s && !s.record_content);
        assert!(!s.describe().contains("very-secret"));
    }
}
