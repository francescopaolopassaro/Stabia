//! The MCP servers Agent 365 governs for this agent, each with its own token.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;

use super::Settings;

/// The shared gateway that lists the servers.
const GATEWAY: &str = "ea9ffc3e-8a23-4a7d-836d-234d7c7565c1";

pub struct Server {
    pub name: String,
    pub url: String,
    pub headers: HashMap<String, String>,
}

/// The scope of a server's token: its own audience when it has one, else the gateway's.
fn scope_of(server: &Value) -> String {
    let text = |key: &str| server[key].as_str().unwrap_or_default().trim();
    let audience = text("audience");
    let own = !audience.is_empty() && !audience.eq_ignore_ascii_case(GATEWAY) && !audience.eq_ignore_ascii_case(&format!("api://{GATEWAY}"));
    match (own, text("scope")) {
        (false, _) => format!("{GATEWAY}/.default"),
        (true, "") => format!("{audience}/.default"),
        (true, scope) => format!("{audience}/{scope}"),
    }
}

/// The servers of an answer that can be used: named, and reached over TLS.
fn listed(body: &Value) -> Vec<(String, String, String)> {
    let all = body["mcpServers"].as_array().or_else(|| body.as_array()).cloned().unwrap_or_default();
    all.iter()
        .filter_map(|server| {
            let name = server["mcpServerName"].as_str().or(server["mcpServerUniqueName"].as_str()).or(server["id"].as_str())?;
            let url = server["url"].as_str()?;
            let name: String = name.chars().map(|c| if c.is_alphanumeric() || "-_".contains(c) { c } else { '-' }).collect();
            (url.starts_with("https://") && !name.is_empty()).then(|| (format!("a365-{name}"), url.to_string(), scope_of(server)))
        })
        .collect()
}

/// The servers, and what could not be had.
pub async fn discover(settings: &Settings) -> (Vec<Server>, Vec<String>) {
    let missing = settings.tooling_problems();
    if !missing.is_empty() {
        return (Vec::new(), vec![format!("Agent 365 tooling needs {}", missing.join(", "))]);
    }
    match list(settings).await {
        Ok(found) => {
            let mut servers = Vec::new();
            let mut problems = Vec::new();
            for (name, url, scope) in found {
                match super::auth::token(settings, &scope).await {
                    Ok(token) => servers.push(Server { name, url, headers: HashMap::from([("Authorization".into(), format!("Bearer {token}"))]) }),
                    Err(e) => problems.push(format!("Agent 365 server '{name}': {e}")),
                }
            }
            (servers, problems)
        }
        Err(e) => (Vec::new(), vec![format!("Agent 365 tooling could not list the servers: {e}")]),
    }
}

async fn list(settings: &Settings) -> Result<Vec<(String, String, String)>, String> {
    let token = super::auth::token(settings, &format!("{GATEWAY}/.default")).await?;
    let agent: String = url::form_urlencoded::byte_serialize(settings.agent_id.as_bytes()).collect();
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let answer = client
        .get(format!("https://agent365.svc.cloud.microsoft/agents/v2/{agent}/mcpServers"))
        .header("User-Agent", concat!("Stabia/", env!("CARGO_PKG_VERSION")))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !answer.status().is_success() {
        return Err(format!("the gateway answered {}", answer.status()));
    }
    Ok(listed(&answer.json().await.map_err(|e| e.to_string())?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn servers_are_read_with_the_scope_each_wants() {
        let found = listed(&json!({"mcpServers": [
            {"mcpServerName": "mcp_Mail Tools", "url": "https://x/mcp", "scope": "McpServers.Mail.All", "audience": "AUD"},
            {"mcpServerName": "shared", "url": "https://y/mcp", "audience": GATEWAY},
            {"mcpServerName": "plain", "url": "http://z/mcp"},
        ]}));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], ("a365-mcp_Mail-Tools".into(), "https://x/mcp".into(), "AUD/McpServers.Mail.All".into()));
        assert_eq!(found[1].2, format!("{GATEWAY}/.default"));
    }
}
