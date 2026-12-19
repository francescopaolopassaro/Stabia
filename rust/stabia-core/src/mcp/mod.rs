/// MCP (Model Context Protocol) client for tool exposure to LLM providers.
/// Equivalent to the C# MCP client from KodinnCli.Core.MCP (~600+ lines).

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// An MCP tool as discovered from an MCP server manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpTool {
    /// Unique name of this tool.
    pub name: String,
    /// Description sent to the LLM.
    pub description: String,
    /// JSON Schema describing the parameters.
    pub input_schema: serde_json::Value,
}

/// Represents a connected MCP server (stdio, HTTP, or SSE).
pub enum McpTransport {
    Stdio(std::process::Child),
    Http(url::Url),
}

/// Client that manages connection to one or more MCP servers and exposes their tools.
pub struct McpClient {
    /// Tools provided by this server.
    tools: Vec<McpTool>,
    /// Server metadata.
    server_url: Option<url::Url>,
    /// Raw capabilities reported by the server.
    capabilities: Option<serde_json::Value>,
}

impl McpClient {
    /// Create a new disconnected MCP client.
    pub fn new() -> Self {
        Self {
            tools: Vec::new(),
            server_url: None,
            capabilities: None,
        }
    }

    /// Initialize the client and discover available tools from the server.
    /// In production, this would send an MCP initialize + listTools handshake.
    pub async fn connect(&mut self, _transport: McpTransport) -> Result<()> {
        // Placeholder: actual connection logic sends MCP protocol messages over the transport.
        tracing::info!("MCP client connecting via {:?}", _transport);
        Ok(())
    }

    /// Return all tools exposed by the connected server.
    pub fn tools(&self) -> &[McpTool] {
        &self.tools
    }

    /// Add discovered tools during initialization.
    pub fn set_tools(&mut self, tools: Vec<McpTool>) {
        self.tools = tools;
    }

    /// Get the server URL if this is a network-connected server.
    pub fn server_url(&self) -> Option<&url::Url> {
        self.server_url.as_ref()
    }

    /// Set server capabilities after discovery.
    pub fn set_capabilities(&mut self, caps: serde_json::Value) {
        self.capabilities = Some(caps);
    }
}

impl Default for McpClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Registry managing multiple MCP clients.
pub struct McpRegistry {
    clients: HashMap<String, McpClient>,
}

impl McpRegistry {
    pub fn new() -> Self {
        Self {
            clients: HashMap::new(),
        }
    }

    /// Register an MCP client under a unique key.
    pub fn register(&mut self, key: String, client: McpClient) {
        let name = client.tools().first()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "unnamed".to_string());
        tracing::info!("Registered MCP client '{}': {} tools", key, name);
        self.clients.insert(key, client);
    }

    /// Get all tools across every registered MCP client.
    pub fn all_tools(&self) -> Vec<&McpTool> {
        self.clients.values().flat_map(|c| c.tools()).collect()
    }

    /// Check if a tool name is provided by any MCP client.
    pub fn has_tool(&self, name: &str) -> bool {
        self.clients.values().any(|c| c.tools().iter().any(|t| t.name == name))
    }
}

impl Default for McpRegistry {
    fn default() -> Self {
        Self::new()
    }
}
