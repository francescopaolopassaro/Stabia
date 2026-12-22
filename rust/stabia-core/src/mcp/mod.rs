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

