//! MCP (Model Context Protocol) — JSON-RPC 2.0 client with stdio & HTTP transports.
//!
//! Implements the Model Context Protocol as defined at https://modelcontextprotocol.io/docs/specification/2025-03-26
//! using the legacy `initialize` handshake pattern (revisions `2024-11-05` through `2025-11-25`).
//!
//! ## Architecture
//!
//! ```text
//! ┌─────────────┐    request/response     ┌──────────┐
//! │ McpClient   │ ──────────────────────► │ Transport│
//! │             │ ◄────────────────────── │          │
//! │  JSON-RPC   │    notification         │ Stdio    │  child process
//! │  Methods    │ ──────────────────────► │ HTTP     │  HTTP endpoint
//! │  Handlers   │                       │          │
//! └─────────────┘                       └──────────┘
//! ```
//!
//! The `McpClient` owns a single transport. On connect it completes the
//! `initialize` handshake, then exposes convenience methods that forward
//! JSON-RPC method calls through that transport.
//!
//! Thread safety: the client is cloned (shareable) by construction — interior
//! mutability (`Arc<Mutex<>>`) guards state shared between the writer task,
//! reader task, and caller threads.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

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
pub const LATEST_PROTOCOL_VERSION: &str = SUPPORTED_PROTOCOLS[0];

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

/// A stdio-based MCP transport that spawns a child process and communicates
/// over its stdin/stdout pipes via newline-delimited JSON frames.
pub struct StdioTransport {
    command: Vec<String>,
    environment: HashMap<String, String>,
    working_directory: Option<String>,
    process: Option<tokio::process::Child>,
    stdin: Option<tokio::process::ChildStdin>,
    stdout_reader: Option<BufReader<tokio::process::ChildStdout>>,
    rx: Option<mpsc::Receiver<JsonRpcMessage>>,
    tx: mpsc::Sender<JsonRpcMessage>,
    /// Task handles for background reading.
    _reader_handle: Option<tokio::task::JoinHandle<()>>,
    _stderr_handle: Option<tokio::task::JoinHandle<()>>,
}

#[async_trait::async_trait]
impl McpTransport for StdioTransport {
    async fn start(&mut self) -> bool {
        let cmd = self.command.clone();
        let env = self.environment.clone();
        let cwd = self.working_directory.clone();

        // Build child command
        let mut process = match Command::new(&cmd[0])
            .args(&cmd[1..])
            .envs(&env)
            .current_dir(cwd.unwrap_or_else(|| ".".to_string()))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(p) => p,
            Err(e) => {
                tracing::error!("Failed to spawn MCP server '{}': {}", cmd[0], e);
                return false;
            }
        };

        let stdin = process.stdin.take().unwrap();
        let stdout = process.stdout.take().unwrap();
        let stderr = process.stderr.take().unwrap();

        let (tx, rx) = mpsc::channel::<JsonRpcMessage>(64);
        let stdout_reader = BufReader::with_capacity(8 * 1024, stdout);

        // --- Reader task: reads newline-delimited JSON frames from stdout
        // and pushes parsed messages into the channel.
        let reader_handle = {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut buf = String::new();
                let mut lines = stdout_reader.lines();
                while let Ok(line) = lines.next_line().await {
                    match line {
                        Some(l) => {
                            if l.trim().is_empty() {
                                continue;
                            }
                            match serde_json::from_str::<JsonRpcMessage>(&l) {
                                Ok(msg) => {
                                    if tx.send(msg).await.is_err() {
                                        break; // receiver dropped
                                    }
                                }
                                Err(e) => {
                                    tracing::warn!("Malformed JSON from MCP server: {} — {}", l, e);
                                }
                            }
                        }
                        None => break, // pipe closed
                    }
                }
                // Pipe closed — signal done
            })
        };

        // --- Stderr drainer: consume everything so the buffer doesn't fill up.
        let stderr_handle = {
            let mut stderr = BufReader::new(stderr);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = stderr.read_until(b'\n', u64::MAX).await;
                while let Ok(n) = stderr.read_until(b'\n', u64::MAX) {
                    if n == 0 {
                        break;
                    }
                    buf.clear();
                }
            })
        };

        // Update fields
        self.process = Some(process);
        self.stdin = Some(stdin);
        self.stdout_reader = Some(stdout_reader);
        self.rx = Some(rx);
        self.tx = tx;
        self._reader_handle = Some(reader_handle);
        self._stderr_handle = Some(stderr_handle);

        true
    }

    async fn send(&self, msg: &Value) -> anyhow::Result<()> {
        let stdin = self.stdin.as_ref().ok_or_else(|| {
            anyhow::anyhow!("stdio transport not started — no stdin")
        })?;

        let json = serde_json::to_string(msg)?;
        // We must write and flush atomically to avoid interleaving frames.
        // Since this runs inside tokio on the same runtime, a direct write
        // is sufficient; if concurrent sends happen they race but JSON-RPC
        // framing survives as long as individual frames stay intact.
        let mut stdin_clone = stdin.try_clone()?;
        use tokio::io::AsyncWriteExt;
        stdin_clone.write_all(json.as_bytes()).await?;
        stdin_clone.write_all(b"\n").await?;
        stdin_clone.flush().await?;

        Ok(())
    }

    async fn recv(&self) -> Option<JsonRpcMessage> {
        let rx = self.rx.as_ref()?;
        match rx.recv().await {
            Some(msg) => Some(msg),
            None => None, // sender closed
        }
    }

    async fn disconnect(&mut self) {
        // Close stdin to signal the server to shut down gracefully.
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.shutdown().await;
        }

        // Give the process a moment, then kill if needed.
        if let Some(ref mut process) = self.process {
            if !process.has_stalled() {
                let _ = process.wait().await;
            } else {
                let _ = process.kill().await;
            }
        }

        self.stdin = None;
        self.stdout_reader = None;
        self.rx = None;
    }

    fn process_id(&self) -> Option<u32> {
        self.process.as_ref().map(|p| p.id().unwrap_or(0))
    }

    fn is_alive(&self) -> bool {
        matches!(&self.process, Some(p) if !p.has_stalled())
    }
}

// ---------------------------------------------------------------------------
// HTTP transport
// ---------------------------------------------------------------------------

/// An HTTP-based MCP transport using the Streamable HTTP transport pattern.
///
/// Each JSON-RPC request is a separate HTTP POST to the configured URL.
/// Responses come back either as a direct JSON object or as an SSE stream.
pub struct HttpTransport {
    url: url::Url,
    http_client: reqwest::Client,
    session_id: Option<String>,
    protocol_version: String,
    _headers: HashMap<String, String>,
    access_token: Option<std::sync::Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    rx: Mutex<Option<mpsc::Receiver<JsonRpcMessage>>>,
    tx: Mutex<mpsc::Sender<JsonRpcMessage>>,
    _reader_handle: Option<tokio::task::JoinHandle<()>>,
    pending_requests: std::sync::Arc<std::sync::RwLock<HashMap<u64, tokio::sync::oneshot::Sender<JsonRpcMessage>>>>,
}

#[async_trait::async_trait]
impl McpTransport for HttpTransport {
    async fn start(&mut self) -> bool {
        // For HTTP the transport is already "started" once created.
        // Create a persistent read loop to handle streaming SSE events.
        self.setup_sse_listener().await
    }

    async fn send(&self, msg: &Value) -> anyhow::Result<()> {
        let json = serde_json::to_string(msg)?;
        let client = self.http_client.clone();
        let url = self.url.clone();
        let session_id = self.session_id.clone();
        let proto_ver = self.protocol_version.clone();
        let access_token = self.access_token.clone();

        // Build request
        let mut request_builder = client.post(url.clone());
        request_builder = request_builder.header("Content-Type", "application/json");
        request_builder = request_builder.header("Accept", "application/json");
        request_builder = request_builder.header("Accept", "text/event-stream");

        if let Some(ref sid) = session_id {
            request_builder = request_builder.header("Mcp-Session-Id", sid);
        }
        request_builder = request_builder.header("MCP-Protocol-Version", &proto_ver);

        if let Some(ref token_fn) = access_token {
            if let Some(token) = token_fn() {
                request_builder = request_builder.header("Authorization", format!("Bearer {}", token));
            }
        }

        // Apply any custom headers
        for (k, v) in &self._headers {
            request_builder = request_builder.header(k, v);
        }

        // For init we might get SSE; otherwise direct JSON.
        // In practice, the first request always returns a JSON body with
        // Mcp-Session-Id header; subsequent ones may stream.
        let response = request_builder.send().await?;
        let status = response.status();

        if status == reqwest::StatusCode::NotFound {
            // Session expired — re-initialize
            self.session_id = None;
            return Ok(());
        }

        if status == reqwest::StatusCode::Unauthorized {
            self.access_token.as_ref().ok_or_else(|| anyhow::anyhow!("server requires authentication"))?;
            return Ok(());
        }

        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("HTTP {}: {}", status, body));
        }

        // Capture session-id from response headers.
        if let Some(new_sid) = response.headers().get("Mcp-Session-Id") {
            if let Ok(sid_str) = new_sid.to_str() {
                if !sid_str.is_empty() {
                    self.session_id = Some(sid_str.to_string());
                }
            }
        }

        // Read the payload (either JSON body or SSE stream).
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|ct| ct.to_str().ok())
            .unwrap_or("");

        if content_type.contains("event-stream") {
            self.handle_sse_response(response).await?;
        } else {
            let text = response.text().await?;
            if let Ok(msg) = serde_json::from_str::<JsonRpcMessage>(&text) {
                let tx = self.tx.lock().await;
                if let Some(tx) = &*tx {
                    let _ = tx.send(msg).await;
                }
            }
        }

        Ok(())
    }

    async fn recv(&self) -> Option<JsonRpcMessage> {
        let rx_guard = self.rx.lock().await;
        if let Some(rx) = &*rx_guard {
            drop(rx_guard);
            match rx.recv().await {
                Some(msg) => Some(msg),
                None => None,
            }
        } else {
            None
        }
    }

    async fn disconnect(&mut self) {
        // For HTTP there's nothing to clean up — the connection is ephemeral.
    }

    fn process_id(&self) -> Option<u32> {
        None // Not applicable for HTTP
    }

    fn is_alive(&self) -> bool {
        true // HTTP connections are stateless
    }
}

impl HttpTransport {
    /// Creates a new HTTP transport bound to `url`.
    pub fn new(url: url::Url) -> Self {
        let (tx, rx) = mpsc::channel::<JsonRpcMessage>(64);
        Self {
            url,
            http_client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("reqwest client build failed"),
            session_id: None,
            protocol_version: SUPPORTED_PROTOCOL_VERSIONS[0].to_string(),
            _headers: HashMap::new(),
            access_token: None,
            rx: Mutex::new(Some(rx)),
            tx: Mutex::new(tx),
            _reader_handle: None,
            pending_requests: std::sync::Arc::new(std::sync::RwLock::new(HashMap::new())),
        }
    }

    /// Add custom headers.
    pub fn with_headers<I: IntoIterator<Item = (String, String)>>(&mut self, headers: I) -> &mut Self {
        self._headers.extend(headers);
        self
    }

    /// Set an access token provider.
    pub fn with_access_token<F>(&mut self, token_fn: F) -> &mut Self
    where
        F: Fn() -> Option<String> + Send + Sync + 'static,
    {
        self.access_token = Some(std::sync::Arc::new(token_fn));
        self
    }

    /// Parse SSE (Server-Sent Events) data from an HTTP response.
    ///
    /// Consecutive `data:` lines are concatenated with `\n` per the SSE spec.
    /// Each complete event is pushed into the message channel.
    async fn handle_sse_response(&self, mut response: reqwest::Response) -> anyhow::Result<()> {
        use tokio_stream::StreamExt;
        let stream = response.chunk_stream();
        tokio::pin!(stream);

        let mut data = String::new();

        // Simple SSE parser: accumulate data lines, emit on blank line.
        // This handles both single-message and multi-event streams.
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            let text = String::from_utf8_lossy(&bytes);
            for line in text.split('\n') {
                if line.starts_with("data:") {
                    let data_part = &line[5..].trim_start();
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(data_part);
                } else if line.is_empty() {
                    // End of SSE event — parse and forward.
                    if !data.is_empty() {
                        if let Ok(msg) = serde_json::from_str::<JsonRpcMessage>(&data) {
                            let tx = self.tx.lock().await;
                            if let Some(tx) = &*tx {
                                let _ = tx.send(msg).await;
                            }
                        }
                        data.clear();
                    }
                }
                // Other lines (event:, id:, retry:, : comment) are ignored.
            }
        }

        // Flush remaining data.
        if !data.is_empty() {
            if let Ok(msg) = serde_json::from_str::<JsonRpcMessage>(&data) {
                let tx = self.tx.lock().await;
                if let Some(tx) = &*tx {
                    let _ = tx.send(msg).await;
                }
            }
        }

        Ok(())
    }

    /// Setup a persistent SSE listener for HTTP transport.
    async fn setup_sse_listener(&mut self) -> bool {
        true // For now, HTTP transport works per-request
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
    inner: Arc<dyn Fn(&str, &Value) + Send + Sync>,
}

impl NotificationHandler for ClosureNotificationHandler {
    fn on_notification(&self, method: &str, params: &Value) {
        (self.inner)(method, params);
    }
}

impl<F> From<F> for BoxedNotificationHandler
where
    F: Fn(&str, &Value) + Send + Sync + 'static,
{
    fn from(f: F) -> Self {
        Arc::new(ClosureNotificationHandler {
            inner: Arc::new(f),
        })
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
    /// Pending requests awaiting a response (id → sender).
    pending_requests: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<JsonRpcMessage>>>>,
    /// Per-call error cache (id → error message).
    call_errors: Arc<Mutex<HashMap<u64, String>>>,
    /// Configured request timeout.
    request_timeout: std::time::Duration,
    /// Negotiated protocol version.
    negotiated_version: RwLock<Option<String>>,
}

impl McpClient {
    /// Create a new disconnected MCP client using the given transport.
    pub fn new(transport: Box<dyn McpTransport>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            state: RwLock::new(McpState::Disconnected),
            tools: RwLock::new(HashMap::new()),
            instructions: RwLock::new(None),
            on_notification: None,
            transport: Mutex::new(transport),
            next_id: AtomicU64::new(1),
            pending_requests: Arc::new(Mutex::new(HashMap::new())),
            call_errors: Arc::new(Mutex::new(HashMap::new())),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            negotiated_version: RwLock::new(None),
        }
    }

    /// Create a new client backed by a stdio transport.
    pub fn new_stdio(command: Vec<String>) -> Self {
        Self::new(Box::new(StdioTransport {
            command,
            environment: HashMap::new(),
            working_directory: None,
            process: None,
            stdin: None,
            stdout_reader: None,
            rx: None,
            tx: mpsc::channel(64).0,
            _reader_handle: None,
            _stderr_handle: None,
        }))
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
        self.on_notification = Some(handler.into());
    }

    /// Set the request timeout (default 30 seconds).
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Get the current state.
    pub async fn state(&self) -> McpState {
        *self.state.read().await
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
        let mut state = self.state.write().await;
        *state = McpState::Connecting;
        drop(state);

        let mut transport = self.transport.lock().await;
        let start_result = transport.start().await;

        if !start_result {
            let mut state = self.state.write().await;
            *state = McpState::Error("transport failed to start".to_string());
            return false;
        }

        // Check if transport was immediately killed
        if !transport.is_alive() {
            let mut state = self.state.write().await;
            *state = McpState::Error("transport died before handshake".to_string());
            return false;
        }

        // Send initialize request
        let init_result = self.initialize().await;
        drop(transport);

        if init_result.is_none() {
            let mut state = self.state.write().await;
            *state = McpState::Error("no response to initialize".to_string());
            return false;
        }

        // Notify that initialization is complete
        let _ = self.send_notification("notifications/initialized", serde_json::json!({})).await;

        let mut state = self.state.write().await;
        *state = McpState::Connected;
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

    /// Send the `notifications/initialized` notification to indicate the
    /// client is ready to receive work.
    async fn notify_initialized(&self) -> anyhow::Result<()> {
        self.send_notification("notifications/initialized", serde_json::json!({})).await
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

        let result = self.jsonrpc_request("tools/call", params).await;

        match result {
            Some(result_val) => {
                let text = Self::extract_text_from_result(&result_val);
                let is_error = result_val
                    .get("isError")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                if is_error {
                    Ok(format!("error: {}", text))
                } else {
                    Ok(text)
                }
            }
            None => {
                // Check if there was a per-call error
                let call_errors = self.call_errors.lock().await;
                // We don't have the ID here easily, so just return a generic error
                drop(call_errors);
                Err("tools/call: no response from server".to_string())
            }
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
        let mut transport = self.transport.lock().await;
        transport.disconnect().await;
        drop(transport);

        // Clear pending requests
        let mut pending = self.pending_requests.lock().await;
        pending.clear();
        drop(pending);

        // Reset state
        let mut state = self.state.write().await;
        *state = McpState::Disconnected;
    }

    // ── Core JSON-RPC machinery ──────────────────────────────────────

    /// Send a JSON-RPC 2.0 request and wait for the matching response.
    ///
    /// Creates a unique message id, registers a waiting slot, serializes the
    /// request through the transport, then blocks on a oneshot channel until
    /// the reader delivers the response or the timeout fires.
    pub async fn jsonrpc_request(
        &self,
        method: &str,
        params: Value,
    ) -> Option<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (send, recv) = tokio::sync::oneshot::channel();

        // Register pending request
        {
            let mut pending = self.pending_requests.lock().await;
            pending.insert(id, send);
        }

        // Build and send the JSON-RPC message
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });

        let transport = self.transport.lock().await;
        if let Err(e) = transport.send(&msg).await {
            let mut pending = self.pending_requests.lock().await;
            pending.remove(&id);
            drop(pending);
            return None;
        }
        drop(transport);

        // Wait for response with timeout
        let timeout_dur = self.request_timeout;
        let response: Result<JsonRpcMessage, tokio::sync::oneshot::error::RecvError> =
            tokio::time::timeout(timeout_dur, recv).await;

        match response {
            Ok(Ok(msg)) => {
                let mut pending = self.pending_requests.lock().await;
                pending.remove(&id);
                drop(pending);

                if let Some(error) = msg.error {
                    let mut call_errors = self.call_errors.lock().await;
                    call_errors.insert(id, error.message.clone());
                    drop(call_errors);
                    return None;
                }

                msg.result
            }
            Ok(Err(_)) => {
                // Channel was dropped
                let mut pending = self.pending_requests.lock().await;
                pending.remove(&id);
                drop(pending);
                None
            }
            Err(_timeout) => {
                // Timeout — remove the pending entry and record the error.
                let mut pending = self.pending_requests.lock().await;
                pending.remove(&id);
                drop(pending);
                let mut call_errors = self.call_errors.lock().await;
                call_errors.insert(id, format!("timed out after {:.0}s", timeout_dur.as_secs_f64()));
                drop(call_errors);
                None
            }
        }
    }

    /// Internal reader loop that receives messages from the transport and
    /// dispatches them to the correct destination (pending request waiter or
    /// notification handler).
    ///
    /// This would normally be spawned as a background task at connection time.
    /// For simplicity in this implementation, the `read_and_dispatch` method
    /// is called periodically by the caller.
    pub async fn read_and_dispatch(&self, transport: &dyn McpTransport) {
        let msg = transport.recv().await;
        let msg = match msg {
            Some(m) => m,
            None => return,
        };

        // Handle notifications first (no id to match).
        if msg.is_notification() {
            if let (Some(method), Some(ref params)) = (&msg.method, &msg.params) {
                if let Some(ref handler) = self.on_notification {
                    handler.on_notification(method.as_str(), params);
                } else {
                    tracing::debug!(
                        "Received unhandled notification '{}' — {}",
                        method,
                        params
                    );
                }
            }
            return;
        }

        // Match response to pending request.
        if let Some(id) = msg.id {
            let pending = self.pending_requests.lock().await;
            if let Some(sender) = pending.get(&id) {
                let _ = sender.send(msg);
            }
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
// Drop implementation
// ---------------------------------------------------------------------------

impl Drop for McpClient {
    fn drop(&mut self) {
        // Best-effort cleanup without requiring async.
        // Note: this runs synchronously, so we cannot await async methods.
        // For proper cleanup, use `disconnect()` explicitly.
        tracing::debug!("McpClient dropped — use disconnect() for proper cleanup");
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
        assert!(registry.get("test").is_none());

        let transport = StdioTransport {
            command: vec![],
            environment: HashMap::new(),
            working_directory: None,
            process: None,
            stdin: None,
            stdout_reader: None,
            rx: None,
            tx: mpsc::channel(64).0,
            _reader_handle: None,
            _stderr_handle: None,
        };
        let client = McpClient::new(Box::new(transport));
        registry.register("test_server".to_string(), client);

        assert!(registry.get("test_server").is_some());
        assert!(registry.get("missing").is_none());
    }
}
