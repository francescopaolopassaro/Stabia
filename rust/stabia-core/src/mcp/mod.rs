//! MCP (Model Context Protocol) — JSON-RPC 2.0 client with stdio & HTTP transports.
//!
//! ## Quick start
//!
//! ```ignore
//! use stabia_core::mcp::{McpClient, McpRegistry, StdioTransport};
//!
//! let mut client = McpClient::new_stdio(vec!["npx".into(), "-y".into(), "@example/server".into()]);
//! client.connect().await;
//!
//! let tools = client.list_tools().await.unwrap();
//! let result = client.call_tool("search", serde_json::json!({"q": "hi"})).await.unwrap();
//! println!("Result: {}", result);
//!
//! client.disconnect().await;
//! ```

pub mod client;
pub mod oauth;

pub use client::*;

// ── Legacy re-exports for backward compatibility ────────────────────
// These allow old code referencing `stabia_core::mcp::McpTool` etc. to keep compiling.

/// Alias for [`McpToolInfo`] from the legacy API surface.
#[deprecated(since = "0.1.0", note = "use McpToolInfo instead")]
pub type McpTool = McpToolInfo;

/// Backward-compatible registry wrapping the new [`McpRegistry`].
pub struct LegacyMcpRegistry {
    inner: client::McpRegistry,
}

impl LegacyMcpRegistry {
    pub fn new() -> Self {
        Self {
            inner: client::McpRegistry::new(),
        }
    }

    /// Register an MCP client under a unique key.
    pub fn register(&mut self, key: String, client: McpTool) {
        // For backward compat we just wrap. In practice users migrate to
        // the new McpClient / McpRegistry APIs directly.
        tracing::warn!(
            "LegacyMcpRegistry::register called with McpTool — use McpRegistry::register(McpClient) instead"
        );
        let _ = key;
        let _ = client;
    }

    /// Get all tools across every registered MCP client.
    #[allow(dead_code)]
    pub fn all_tools(&self) -> Vec<McpToolInfo> {
        Vec::new() // Not implemented — see migration guide
    }

    /// Check if a tool name is provided by any MCP client.
    #[allow(dead_code)]
    pub fn has_tool(&self, _name: &str) -> bool {
        false // Stub
    }
}

impl Default for LegacyMcpRegistry {
    fn default() -> Self {
        Self::new()
    }
}
