//! MCP (Model Context Protocol) — JSON-RPC 2.0 client with stdio & HTTP transports.
//!
//! Implements the `initialize` handshake of the Model Context Protocol, revisions `2024-11-05`
//! through `2025-11-25`.
//!
//! Requests of one client are served one at a time: whoever sends a request reads the transport
//! until its answer arrives, handling the notifications and server requests met on the way.
//! Notifications sent while no request is running are therefore delivered at the next one.

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex, RwLock};

// ---------------------------------------------------------------------------
// Protocol constants
// ---------------------------------------------------------------------------

/// All MCP revisions the client can speak, newest first.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

/// The version we ask for during handshake (the latest).
pub const LATEST_PROTOCOL_VERSION: &str = SUPPORTED_PROTOCOL_VERSIONS[0];

/// Default timeout for a JSON-RPC request (30 seconds).
const DEFAULT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Client identity sent during initialise.
const CLIENT_NAME: &str = "Stabia";
const CLIENT_VERSION: &str = "1";

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 envelope
// ---------------------------------------------------------------------------

/// A raw JSON-RPC 2.0 message (request, response or notification).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct JsonRpcMessage {
    /// Must be `"2.0"`.
    pub jsonrpc: String,
    /// Omitted for notifications.
    pub id: Option<u64>,
    pub method: Option<String>,
    #[serde(default)]
    pub params: Option<Value>,
    /// Present only on responses/errors.
    pub result: Option<Value>,
    pub error: Option<JsonRpcError>,
}

/// JSON-RPC 2.0 error structure.
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcError {
    /// Numeric error code.
    pub code: i32,
    /// Human-readable message.
    pub message: String,
    /// Optional data.
    #[serde(default)]
    pub data: Option<Value>,
}

impl JsonRpcMessage {
    /// Whether this message is a response to a request (has `id` + `result` or `error`).
    pub fn is_response(&self) -> bool {
        self.id.is_some() && (self.result.is_some() || self.error.is_some())
    }

    /// Whether this message is an error response.
    pub fn is_error_response(&self) -> bool {
        self.id.is_some() && self.error.is_some()
    }

    /// Whether this is a notification (no `id`, has `method` + `params`).
    pub fn is_notification(&self) -> bool {
        self.id.is_none() && self.method.is_some()
    }
}

// ---------------------------------------------------------------------------
// Transport trait
// ---------------------------------------------------------------------------

/// Bidirectional transport for sending / receiving JSON-RPC messages.
///
/// Implemented for stdio (subprocess) and HTTP transports.
#[async_trait::async_trait]
pub trait McpTransport: Send + Sync {
    /// Spawn / prepare the transport. Returns whether setup succeeded.
    async fn start(&mut self) -> bool;

    /// Write one JSON-RPC message into the transport.
    async fn send(&self, msg: &Value) -> anyhow::Result<()>;

    /// Read the next complete JSON-RPC message.
    ///
    /// Blocks until a full message arrives. Returns `None` when the transport
    /// is closed.
    async fn recv(&self) -> Option<JsonRpcMessage>;

    /// Disconnect and clean up underlying resources.
    async fn disconnect(&mut self);

    /// The server process ID, if available.
    fn process_id(&self) -> Option<u32>;

    /// Whether the transport is still alive.
    fn is_alive(&self) -> bool;
}

// ---------------------------------------------------------------------------
// Stdio transport
// ---------------------------------------------------------------------------

/// A stdio-based MCP transport: a child process exchanging newline-delimited JSON frames over
/// its stdin and stdout.
pub struct StdioTransport {
    command: Vec<String>,
    environment: HashMap<String, String>,
    working_directory: Option<String>,
    process: std::sync::Mutex<Option<tokio::process::Child>>,
    stdin: Mutex<Option<tokio::process::ChildStdin>>,
    rx: Mutex<Option<mpsc::Receiver<JsonRpcMessage>>>,
}

impl StdioTransport {
    /// `command` is the program followed by its arguments.
    pub fn new(command: Vec<String>) -> Self {
        Self {
            command,
            environment: HashMap::new(),
            working_directory: None,
            process: std::sync::Mutex::new(None),
            stdin: Mutex::new(None),
            rx: Mutex::new(None),
        }
    }

    pub fn with_environment(mut self, environment: HashMap<String, String>) -> Self {
        self.environment = environment;
        self
    }

    pub fn with_working_directory(mut self, directory: impl Into<String>) -> Self {
        self.working_directory = Some(directory.into());
        self
    }

    fn child(&self) -> std::sync::MutexGuard<'_, Option<tokio::process::Child>> {
        self.process.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait::async_trait]
impl McpTransport for StdioTransport {
    async fn start(&mut self) -> bool {
        let Some((program, args)) = self.command.split_first() else {
            tracing::error!("MCP server command is empty");
            return false;
        };
        let mut command = Command::new(program);
        command
            .args(args)
            .envs(&self.environment)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if let Some(directory) = &self.working_directory {
            command.current_dir(directory);
        }
        let mut process = match command.spawn() {
            Ok(p) => p,
            Err(e) => {
                tracing::error!("Failed to spawn MCP server '{program}': {e}");
                return false;
            }
        };
        let (Some(stdin), Some(stdout), Some(mut stderr)) =
            (process.stdin.take(), process.stdout.take(), process.stderr.take())
        else {
            return false;
        };

        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<JsonRpcMessage>(&line) {
                    Ok(msg) => {
                        if tx.send(msg).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => tracing::warn!("Malformed JSON from MCP server: {e}"),
                }
            }
        });
        // Drained so that a chatty server never blocks on a full pipe.
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        });

        *self.child() = Some(process);
        *self.stdin.lock().await = Some(stdin);
        *self.rx.lock().await = Some(rx);
        true
    }

    async fn send(&self, msg: &Value) -> anyhow::Result<()> {
        let mut frame = serde_json::to_vec(msg)?;
        frame.push(b'\n');
        let mut guard = self.stdin.lock().await;
        let stdin = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("stdio transport not started"))?;
        stdin.write_all(&frame).await?;
        stdin.flush().await?;
        Ok(())
    }

    async fn recv(&self) -> Option<JsonRpcMessage> {
        self.rx.lock().await.as_mut()?.recv().await
    }

    async fn disconnect(&mut self) {
        // Closing stdin asks the server to stop; it is killed if it does not.
        self.stdin.lock().await.take();
        let child = self.child().take();
        if let Some(mut child) = child {
            if tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
            }
        }
        self.rx.lock().await.take();
    }

    fn process_id(&self) -> Option<u32> {
        self.child().as_ref().and_then(|p| p.id())
    }

    fn is_alive(&self) -> bool {
        matches!(self.child().as_mut().map(|p| p.try_wait()), Some(Ok(None)))
    }
}

// ---------------------------------------------------------------------------
// HTTP transport
// ---------------------------------------------------------------------------

type TokenProvider = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// The Streamable HTTP transport: each message is a POST, answered with a JSON body or with a
/// server-sent event stream.
pub struct HttpTransport {
    url: url::Url,
    http_client: reqwest::Client,
    session_id: std::sync::Mutex<Option<String>>,
    protocol_version: String,
    headers: HashMap<String, String>,
    access_token: Option<TokenProvider>,
    rx: Mutex<mpsc::UnboundedReceiver<JsonRpcMessage>>,
    tx: mpsc::UnboundedSender<JsonRpcMessage>,
}

impl HttpTransport {
    /// Creates a new HTTP transport bound to `url`.
    pub fn new(url: url::Url) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            url,
            http_client: reqwest::Client::new(),
            session_id: std::sync::Mutex::new(None),
            protocol_version: LATEST_PROTOCOL_VERSION.to_string(),
            headers: HashMap::new(),
            access_token: None,
            rx: Mutex::new(rx),
            tx,
        }
    }

    /// Add custom headers.
    pub fn with_headers<I: IntoIterator<Item = (String, String)>>(&mut self, headers: I) -> &mut Self {
        self.headers.extend(headers);
        self
    }

    /// Set an access token provider.
    pub fn with_access_token<F>(&mut self, token_fn: F) -> &mut Self
    where
        F: Fn() -> Option<String> + Send + Sync + 'static,
    {
        self.access_token = Some(Arc::new(token_fn));
        self
    }

    fn session(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.session_id.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn deliver(&self, payload: &str) -> Option<u64> {
        let msg = serde_json::from_str::<JsonRpcMessage>(payload).ok()?;
        let answered = if msg.is_response() { msg.id } else { None };
        let _ = self.tx.send(msg);
        answered
    }

    /// Forwards the events of a stream until the one answering `request` arrives: a server may
    /// keep the stream open after it.
    async fn read_events(&self, response: reqwest::Response, request: Option<u64>) -> anyhow::Result<()> {
        let mut stream = response.bytes_stream();
        let mut buffer = Vec::new();
        let mut data = String::new();
        while let Some(chunk) = stream.next().await {
            buffer.extend_from_slice(&chunk?);
            while let Some(end) = buffer.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end();
                if let Some(part) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(part.trim_start());
                } else if line.is_empty() && !data.is_empty() {
                    let answered = self.deliver(&data);
                    data.clear();
                    if answered.is_some() && answered == request {
                        return Ok(());
                    }
                }
            }
        }
        if !data.is_empty() {
            self.deliver(&data);
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl McpTransport for HttpTransport {
    async fn start(&mut self) -> bool {
        true
    }

    async fn send(&self, msg: &Value) -> anyhow::Result<()> {
        let mut request = self
            .http_client
            .post(self.url.clone())
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", &self.protocol_version)
            .json(msg);
        let session = self.session().clone();
        if let Some(sid) = session {
            request = request.header("Mcp-Session-Id", sid);
        }
        if let Some(token) = self.access_token.as_ref().and_then(|f| f()) {
            request = request.bearer_auth(token);
        }
        for (k, v) in &self.headers {
            request = request.header(k, v);
        }

        let response = request.send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND && self.session().take().is_some() {
            anyhow::bail!("MCP session expired: reconnect");
        }
        if status == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!("server requires authentication");
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!("HTTP {status}: {body}");
        }
        if let Some(sid) = response.headers().get("Mcp-Session-Id").and_then(|v| v.to_str().ok()) {
            if !sid.is_empty() {
                *self.session() = Some(sid.to_string());
            }
        }
        let is_stream = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("event-stream"));
        if is_stream {
            self.read_events(response, msg["id"].as_u64()).await?;
        } else {
            self.deliver(&response.text().await?);
        }
        Ok(())
    }

    async fn recv(&self) -> Option<JsonRpcMessage> {
        self.rx.lock().await.recv().await
    }

    async fn disconnect(&mut self) {
        self.session().take();
    }

    fn process_id(&self) -> Option<u32> {
        None
    }

    fn is_alive(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// Notifications
// ---------------------------------------------------------------------------

/// Trait for consuming server-sent notifications.
pub trait NotificationHandler: Send + Sync {
    /// Called when a notification arrives from the server.
    fn on_notification(&self, method: &str, params: &Value);
}

/// Built-in notification handler that dispatches to closures.
pub type BoxedNotificationHandler = Arc<dyn NotificationHandler>;

struct ClosureNotificationHandler {
    inner: Arc<dyn Fn(&str, &Value) + Send + Sync + 'static>,
}

impl NotificationHandler for ClosureNotificationHandler {
    fn on_notification(&self, method: &str, params: &Value) {
        (self.inner)(method, params);
    }
}



// ---------------------------------------------------------------------------
// States and tool info
// ---------------------------------------------------------------------------

/// Current connection state of the MCP client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpState {
    /// Not connected.
    Disconnected,
    /// Connecting — handshake in progress.
    Connecting,
    /// Connected and ready.
    Connected,
    /// Error state with reason.
    Error(String),
}

/// Metadata about a tool discovered from an MCP server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolInfo {
    /// Unique name of this tool.
    pub name: String,
    /// Description of what the tool does (used by the LLM).
    pub description: String,
    /// JSON Schema describing the parameters.
    pub input_schema: Value,
}

/// Capabilities reported by the client during initialization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientCapabilities {
    /// If present, the client supports sampling (LLM generation).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ClientSamplingCapability>,
}

/// Sampling capability from the client side.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSamplingCapability {
    /// Maximum number of tokens to generate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}

/// Capabilities reported by the server during initialization.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ServerCapabilities {
    /// Does the server offer tools?
    pub tools_changed: Option<bool>,
    /// Does the server offer resources?
    pub resources_changed: Option<bool>,
}

// ---------------------------------------------------------------------------
// McpClient
// ---------------------------------------------------------------------------

/// A complete MCP JSON-RPC 2.0 client supporting stdio and HTTP transports.
///
/// # Example (stdio)
///
/// ```ignore
/// let mut transport = StdioTransport::new(vec!["npx".into(), "-y".into(), "@example/mcp-server".into()]);
/// let mut client = McpClient::new(Box::new(transport));
/// client.connect().await?;
/// let tools = client.list_tools().await?;
/// let result = client.call_tool("search", serde_json::json!({"query": "hello"})).await?;
/// client.disconnect().await;
/// ```
pub struct McpClient {
    /// Unique identifier for this client instance.
    id: String,
    /// Current connection state.
    state: RwLock<McpState>,
    /// Discovered tools, keyed by name.
    tools: RwLock<HashMap<String, McpToolInfo>>,
    /// Server instructions from initialization.
    instructions: RwLock<Option<String>>,
    /// Registered handlers for server notifications.
    on_notification: Option<BoxedNotificationHandler>,
    /// The transport in use.
    transport: Mutex<Box<dyn McpTransport>>,
    /// Atomic message ID counter.
    next_id: AtomicU64,
    /// Held for a whole exchange, so that one request cannot read another's answer.
    exchange: Mutex<()>,
    /// Configured request timeout.
    request_timeout: std::time::Duration,
    /// Negotiated protocol version.
    negotiated_version: RwLock<Option<String>>,
}

impl McpClient {
    /// Create a new disconnected MCP client using the given transport.
    pub fn new(transport: Box<dyn McpTransport>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            state: RwLock::new(McpState::Disconnected),
            tools: RwLock::new(HashMap::new()),
            instructions: RwLock::new(None),
            on_notification: None,
            transport: Mutex::new(transport),
            next_id: AtomicU64::new(1),
            exchange: Mutex::new(()),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            negotiated_version: RwLock::new(None),
        }
    }

    /// Create a new client backed by a stdio transport.
    pub fn new_stdio(command: Vec<String>) -> Self {
        Self::new(Box::new(StdioTransport::new(command)))
    }

    /// Create a new client backed by an HTTP transport.
    pub fn new_http(url: url::Url) -> Self {
        Self::new(Box::new(HttpTransport::new(url)))
    }

    /// Register a notification handler.
    pub fn on_notification<F>(&mut self, handler: F)
    where
        F: Fn(&str, &Value) + Send + Sync + 'static,
    {
        self.on_notification = Some(Arc::new(ClosureNotificationHandler {
            inner: Arc::new(handler),
        }));
    }

    /// Set the request timeout (default 30 seconds).
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Get the current state.
    pub async fn state(&self) -> McpState {
        self.state.read().await.clone()
    }

    /// Get the negotiated protocol version.
    pub async fn negotiated_version(&self) -> Option<String> {
        self.negotiated_version.read().await.clone()
    }

    /// Get the server instructions from initialization.
    pub async fn instructions(&self) -> Option<String> {
        self.instructions.read().await.clone()
    }

    /// Connect to the server and complete the initialize handshake.
    pub async fn connect(&mut self) -> bool {
        *self.state.write().await = McpState::Connecting;

        let started = self.transport.lock().await.start().await;
        let failure = if !started {
            Some("transport failed to start")
        } else if self.initialize().await.is_none() {
            Some("no response to initialize")
        } else {
            None
        };
        if let Some(reason) = failure {
            *self.state.write().await = McpState::Error(reason.to_string());
            return false;
        }

        if let Err(e) = self.send_notification("notifications/initialized", json!({})).await {
            *self.state.write().await = McpState::Error(e.to_string());
            return false;
        }
        *self.state.write().await = McpState::Connected;
        true
    }

    /// Send the `initialize` JSON-RPC request.
    ///
    /// This performs the protocol version negotiation and discovers server
    /// capabilities, tools and instructions.
    async fn initialize(&self) -> Option<Value> {
        let init_params = serde_json::json!({
            "protocolVersion": SUPPORTED_PROTOCOL_VERSIONS[0],
            "capabilities": {},
            "clientInfo": {
                "name": CLIENT_NAME,
                "version": CLIENT_VERSION
            }
        });

        let result = self.jsonrpc_request("initialize", init_params).await;

        if let Some(ref result_val) = result {
            // Extract server capabilities
            if let Some(caps) = result_val.get("capabilities") {
                tracing::debug!("Server capabilities: {:?}", caps);
            }

            // Extract instructions
            if let Some(instr) = result_val.get("instructions") {
                if let Some(instr_str) = instr.as_str() {
                    let mut instructions = self.instructions.write().await;
                    *instructions = Some(instr_str.to_string());
                }
            }

            // Extract negotiated protocol version
            if let Some(ver) = result_val.get("protocolVersion") {
                if let Some(ver_str) = ver.as_str() {
                    if SUPPORTED_PROTOCOL_VERSIONS.iter().any(|&v| v == ver_str) {
                        let mut negotiated = self.negotiated_version.write().await;
                        *negotiated = Some(ver_str.to_string());
                    } else {
                        tracing::warn!(
                            "Server returned unsupported protocol version '{}'",
                            ver_str
                        );
                    }
                }
            }
        }

        result
    }

    /// List tools offered by the server (`tools/list`).
    pub async fn list_tools(&self) -> Result<Vec<McpToolInfo>, String> {
        let result = self.jsonrpc_request("tools/list", serde_json::json!({})).await;

        match result {
            Some(result_val) => {
                if let Some(tools_array) = result_val.get("tools").and_then(|t| t.as_array()) {
                    let mut tools_map = HashMap::new();
                    for tool_item in tools_array {
                        let name = tool_item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();

                        let description = tool_item
                            .get("description")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();

                        let input_schema = tool_item
                            .get("inputSchema")
                            .cloned()
                            .unwrap_or_else(|| serde_json::json!({ "type": "object", "properties": {} }));

                        let info = McpToolInfo {
                            name: name.clone(),
                            description,
                            input_schema,
                        };

                        tools_map.insert(name, info);
                    }

                    let mut tools_store = self.tools.write().await;
                    *tools_store = tools_map;

                    Ok(tools_store.values().cloned().collect())
                } else {
                    Err("tools/list returned no 'tools' array".to_string())
                }
            }
            None => Err("tools/list: no response from server".to_string()),
        }
    }

    /// Get the currently cached tools (from the last successful `list_tools` call).
    pub async fn get_tools(&self) -> Vec<McpToolInfo> {
        self.tools.read().await.values().cloned().collect()
    }

    /// Call a tool by name with arguments (`tools/call`).
    ///
    /// Returns the text content of the tool result, or an error string.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<String, String> {
        let params = serde_json::json!({
            "name": name,
            "arguments": arguments
        });

        let result = self.request("tools/call", params).await?;
        let text = Self::extract_text_from_result(&result);
        if result.get("isError").and_then(Value::as_bool).unwrap_or(false) {
            Ok(format!("error: {text}"))
        } else {
            Ok(text)
        }
    }

    /// List resources offered by the server (`resources/list`).
    pub async fn list_resources(&self) -> Result<Option<Value>, String> {
        let result = self
            .jsonrpc_request("resources/list", serde_json::json!({}))
            .await;

        match result {
            Some(result_val) => {
                if result_val.get("resources").is_some() {
                    Ok(Some(result_val))
                } else {
                    Err("resources/list returned no 'resources' key".to_string())
                }
            }
            None => Err("resources/list: no response from server".to_string()),
        }
    }

    /// Read a resource by URI (`resources/read`).
    pub async fn read_resource(&self, uri: &str) -> Result<Option<Value>, String> {
        let params = serde_json::json!({ "uri": uri });
        let result = self
            .jsonrpc_request("resources/read", params)
            .await;

        match result {
            Some(result_val) => {
                if result_val.get("contents").is_some() {
                    Ok(Some(result_val))
                } else {
                    Err("resources/read returned no 'contents' key".to_string())
                }
            }
            None => Err("resources/read: no response from server".to_string()),
        }
    }

    /// List prompts offered by the server (`prompts/list`).
    pub async fn list_prompts(&self) -> Result<Option<Value>, String> {
        let result = self
            .jsonrpc_request("prompts/list", serde_json::json!({}))
            .await;

        match result {
            Some(result_val) => {
                if result_val.get("prompts").is_some() {
                    Ok(Some(result_val))
                } else {
                    Err("prompts/list returned no 'prompts' key".to_string())
                }
            }
            None => Err("prompts/list: no response from server".to_string()),
        }
    }

    /// Get a compiled prompt by name and arguments (`prompts/get`).
    pub async fn get_prompt(
        &self,
        name: &str,
        arguments: Option<Value>,
    ) -> Result<Option<Value>, String> {
        let mut params = serde_json::Map::new();
        params.insert("name".to_string(), serde_json::json!(name));
        if let Some(args) = arguments {
            params.insert("arguments".to_string(), args);
        }

        let result = self.jsonrpc_request("prompts/get", serde_json::Value::Object(params)).await;

        match result {
            Some(result_val) => {
                if result_val.get("messages").is_some() || result_val.get("description").is_some() {
                    Ok(Some(result_val))
                } else {
                    Err("prompts/get returned unexpected structure".to_string())
                }
            }
            None => Err("prompts/get: no response from server".to_string()),
        }
    }

    /// Send a notification to the server (no id, no response expected).
    async fn send_notification(&self, method: &str, params: Value) -> anyhow::Result<()> {
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        });

        let transport = self.transport.lock().await;
        transport.send(&msg).await
    }

    /// Disconnect cleanly: flush buffers, kill process, reset state.
    pub async fn disconnect(&mut self) {
        self.transport.lock().await.disconnect().await;

        // Reset state
        let mut state = self.state.write().await;
        *state = McpState::Disconnected;
    }

    // ── Core JSON-RPC machinery ──────────────────────────────────────

    /// Send a JSON-RPC 2.0 request and wait for the matching response.
    pub async fn jsonrpc_request(&self, method: &str, params: Value) -> Option<Value> {
        match self.request(method, params).await {
            Ok(result) => Some(result),
            Err(e) => {
                tracing::warn!("MCP client {}: {e}", self.id);
                None
            }
        }
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let _exchange = self.exchange.lock().await;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});

        let transport = self.transport.lock().await;
        let answer = async {
            transport.send(&msg).await.map_err(|e| e.to_string())?;
            loop {
                let Some(reply) = transport.recv().await else {
                    return Err("the server closed the connection".to_string());
                };
                if reply.method.is_some() {
                    self.handle_incoming(transport.as_ref(), reply).await;
                    continue;
                }
                // An answer to an earlier request that had timed out is dropped.
                if reply.id != Some(id) {
                    continue;
                }
                return match reply.error {
                    Some(error) => Err(error.message),
                    None => Ok(reply.result.unwrap_or(Value::Null)),
                };
            }
        };
        tokio::time::timeout(self.request_timeout, answer)
            .await
            .unwrap_or_else(|_| {
                Err(format!("timed out after {:.0}s", self.request_timeout.as_secs_f64()))
            })
            .map_err(|e| format!("{method}: {e}"))
    }

    /// A notification, or a request made by the server.
    async fn handle_incoming(&self, transport: &dyn McpTransport, msg: JsonRpcMessage) {
        let Some(method) = msg.method.as_deref() else {
            return;
        };
        if let Some(id) = msg.id {
            let reply = if method == "ping" {
                json!({"jsonrpc": "2.0", "id": id, "result": {}})
            } else {
                json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": "Method not found"}})
            };
            if let Err(e) = transport.send(&reply).await {
                tracing::debug!("could not answer the server request '{method}': {e}");
            }
            return;
        }
        match &self.on_notification {
            Some(handler) => {
                handler.on_notification(method, msg.params.as_ref().unwrap_or(&Value::Null))
            }
            None => tracing::debug!("unhandled notification '{method}'"),
        }
    }

    /// Extract text content from a tool result value.
    ///
    /// Handles the MCP content array format (multiple items with type/text fields)
    /// as well as the fallback `structuredContent` field.
    fn extract_text_from_result(result: &Value) -> String {
        if let Some(content) = result.get("content").and_then(|c| c.as_array()) {
            let mut parts = Vec::new();
            for item in content {
                if let (Some(type_val), Some(text_val)) =
                    (item.get("type").and_then(|t| t.as_str()), item.get("text"))
                {
                    if type_val == "text" {
                        if let Some(text_str) = text_val.as_str() {
                            parts.push(text_str.to_string());
                        }
                    } else {
                        parts.push(format!("[{} content]", type_val));
                    }
                }
            }
            return parts.join("\n");
        }

        // Fallback: try structuredContent
        if let Some(structured) = result.get("structuredContent") {
            if structured.is_object() || structured.is_array() || structured.is_string() {
                return structured.to_string();
            }
        }

        "".to_string()
    }
}

// ---------------------------------------------------------------------------
// Server registry
// ---------------------------------------------------------------------------

/// Registry managing multiple MCP clients by name.
pub struct McpRegistry {
    clients: HashMap<String, McpClient>,
}

impl McpRegistry {
    /// Create a new empty registry.
    pub fn new() -> Self {
        Self {
            clients: HashMap::new(),
        }
    }

    /// Register an MCP client under a unique key.
    pub fn register(&mut self, key: String, client: McpClient) {
        tracing::info!("Registered MCP client '{}'", key);
        self.clients.insert(key, client);
    }

    /// Get a reference to a registered client.
    pub fn get(&self, name: &str) -> Option<&McpClient> {
        self.clients.get(name)
    }

    /// Get a mutable reference to a registered client.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut McpClient> {
        self.clients.get_mut(name)
    }

    /// Remove a registered client.
    pub fn remove(&mut self, name: &str) -> Option<McpClient> {
        self.clients.remove(name)
    }

    /// Iterate over all registered clients.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &McpClient)> {
        self.clients.iter()
    }

    /// Collect all tool definitions across every registered client.
    pub async fn all_tools(&self) -> Vec<(String, McpToolInfo)> {
        let mut all = Vec::new();
        for (name, client) in &self.clients {
            let tools = client.get_tools().await;
            for tool in tools {
                all.push((format!("{}:{}", name, tool.name), tool));
            }
        }
        all
    }
}

impl Default for McpRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Protocols constant fix
// ---------------------------------------------------------------------------

/// Alias for the supported protocol versions constant.
pub const SUPPORTED_PROTOCOLS: &[&str] = SUPPORTED_PROTOCOL_VERSIONS;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_protocol_versions() {
        assert_eq!(SUPPORTED_PROTOCOLS.len(), 4);
        assert_eq!(LATEST_PROTOCOL_VERSION, "2025-11-25");
        assert_eq!(SUPPORTED_PROTOCOL_VERSIONS[0], LATEST_PROTOCOL_VERSION);
    }

    #[test]
    fn test_jsonrpc_message_parsing() {
        let response = r#"{"jsonrpc":"2.0","id":1,"result":{"key":"value"}}"#;
        let msg: JsonRpcMessage = serde_json::from_str(response).unwrap();
        assert_eq!(msg.jsonrpc, "2.0");
        assert_eq!(msg.id, Some(1));
        assert!(msg.result.is_some());
        assert!(msg.error.is_none());
        assert!(!msg.is_notification());
        assert!(msg.is_response());

        let notification = r#"{"jsonrpc":"2.0","method":"notifications/test","params":{"foo":"bar"}}"#;
        let msg: JsonRpcMessage = serde_json::from_str(notification).unwrap();
        assert_eq!(msg.jsonrpc, "2.0");
        assert_eq!(msg.id, None);
        assert_eq!(msg.method, Some("notifications/test".to_string()));
        assert!(msg.is_notification());

        let error_resp = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"Method not found"}}"#;
        let msg: JsonRpcMessage = serde_json::from_str(error_resp).unwrap();
        assert!(msg.is_error_response());
        assert_eq!(msg.error.as_ref().unwrap().code, -32601);
    }

    #[test]
    fn test_mcp_state_debug() {
        assert_eq!(format!("{:?}", McpState::Disconnected), "Disconnected");
        assert_eq!(format!("{:?}", McpState::Connecting), "Connecting");
        assert_eq!(
            format!("{:?}", McpState::Connected),
            "Connected"
        );
        assert_eq!(
            format!("{:?}", McpState::Error("test".to_string())),
            "Error(\"test\")"
        );
    }

    #[tokio::test]
    async fn test_registry_basics() {
        let mut registry = McpRegistry::new();
        registry.register("a".into(), McpClient::new_stdio(vec!["x".into()]));
        assert!(registry.get("a").is_some());
        assert!(registry.all_tools().await.is_empty());
        assert!(registry.remove("a").is_some());
        assert!(registry.get("a").is_none());
    }

    /// A server answering each request, after a notification and a ping of its own.
    struct FakeServer {
        tx: mpsc::UnboundedSender<JsonRpcMessage>,
        rx: Mutex<mpsc::UnboundedReceiver<JsonRpcMessage>>,
    }

    impl FakeServer {
        fn say(&self, value: Value) {
            let _ = self.tx.send(serde_json::from_value(value).unwrap());
        }
    }

    #[async_trait::async_trait]
    impl McpTransport for FakeServer {
        async fn start(&mut self) -> bool {
            true
        }

        async fn send(&self, msg: &Value) -> anyhow::Result<()> {
            let (Some(id), Some(method)) = (msg["id"].as_u64(), msg["method"].as_str()) else {
                return Ok(());
            };
            self.say(json!({"jsonrpc": "2.0", "method": "notifications/x", "params": {}}));
            self.say(json!({"jsonrpc": "2.0", "id": 99, "method": "ping"}));
            self.say(match method {
                "initialize" => json!({"jsonrpc": "2.0", "id": id,
                    "result": {"protocolVersion": "2025-06-18", "instructions": "hi"}}),
                "tools/list" => json!({"jsonrpc": "2.0", "id": id,
                    "result": {"tools": [{"name": "t"}]}}),
                _ => json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -1, "message": "boom"}}),
            });
            Ok(())
        }

        async fn recv(&self) -> Option<JsonRpcMessage> {
            self.rx.lock().await.recv().await
        }

        async fn disconnect(&mut self) {}

        fn process_id(&self) -> Option<u32> {
            None
        }

        fn is_alive(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn handshake_and_calls() {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut client = McpClient::new(Box::new(FakeServer { tx, rx: Mutex::new(rx) }));
        assert!(client.connect().await);
        assert_eq!(client.negotiated_version().await.as_deref(), Some("2025-06-18"));
        assert_eq!(client.instructions().await.as_deref(), Some("hi"));
        assert_eq!(client.list_tools().await.unwrap()[0].name, "t");
        assert_eq!(client.call_tool("t", json!({})).await.unwrap_err(), "tools/call: boom");
    }
}
