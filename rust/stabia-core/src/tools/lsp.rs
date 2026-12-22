//! Code intelligence from whatever language server is installed, over the Language Server
//! Protocol: definition, references, hover, symbols and diagnostics. Nothing is downloaded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::UnboundedReceiver;

const LOADING: Duration = Duration::from_secs(30);

/// A program, its arguments, and how to install it.
type Server = (&'static str, &'static [&'static str], &'static str);

fn servers(extension: &str) -> &'static [Server] {
    match extension {
        "cs" => &[("csharp-ls", &[], "dotnet tool install -g csharp-ls")],
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
            &[("typescript-language-server", &["--stdio"], "npm i -g typescript typescript-language-server")]
        }
        "py" => &[
            ("pyright-langserver", &["--stdio"], "npm i -g pyright"),
            ("pylsp", &[], "pip install python-lsp-server"),
        ],
        "go" => &[("gopls", &[], "go install golang.org/x/tools/gopls@latest")],
        "rs" => &[("rust-analyzer", &[], "rustup component add rust-analyzer")],
        "c" | "h" | "cpp" | "hpp" | "cc" | "cxx" => &[("clangd", &[], "install clangd (LLVM)")],
        "java" => &[("jdtls", &[], "install Eclipse JDT Language Server (jdtls)")],
        _ => &[],
    }
}

fn language(extension: &str) -> &'static str {
    match extension {
        "cs" => "csharp",
        "ts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "py" => "python",
        "go" => "go",
        "rs" => "rust",
        "c" | "h" => "c",
        "java" => "java",
        _ => "cpp",
    }
}

fn on_path(program: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|d| endings.iter().map(move |e| d.join(format!("{program}{e}"))))
        .find(|p| p.is_file())
}

struct Client {
    _child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    messages: UnboundedReceiver<Value>,
    next: u64,
    /// The last diagnostics pushed for each file.
    diagnostics: HashMap<String, Value>,
    /// The version and text each open file was last sent with.
    open: HashMap<String, (u64, String)>,
    /// A server just started may still be reading the project.
    started: Instant,
}

/// The servers started, one per program and folder.
#[derive(Clone, Default)]
pub struct Lsp(Arc<tokio::sync::Mutex<HashMap<(String, PathBuf), Client>>>);

fn uri(path: &Path) -> String {
    url::Url::from_file_path(path).map(String::from).unwrap_or_default()
}

/// Servers write drive letters and escapes their own way.
fn same_file(a: &str, b: &str) -> bool {
    let path = |u: &str| url::Url::parse(u).ok().and_then(|u| u.to_file_path().ok()).map(|p| p.to_string_lossy().to_lowercase());
    a == b || (path(a).is_some() && path(a) == path(b))
}

impl Client {
    async fn start(program: &Path, args: &[&str], root: &Path) -> Result<Self, String> {
        let mut command = tokio::process::Command::new(program);
        command.args(args).current_dir(root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        let input = child.stdin.take().ok_or("no input")?;
        let mut output = BufReader::new(child.stdout.take().ok_or("no output")?);
        let (tx, messages) = tokio::sync::mpsc::unbounded_channel();
        let reading = Arc::new(Mutex::new(()));
        tokio::spawn(async move {
            let _reading = reading;
            loop {
                let mut length = 0usize;
                loop {
                    let mut header = String::new();
                    if !matches!(output.read_line(&mut header).await, Ok(n) if n > 0) {
                        return;
                    }
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some(n) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap_or(0);
                    }
                }
                if length > 32 * 1024 * 1024 {
                    return;
                }
                let mut body = vec![0; length];
                if output.read_exact(&mut body).await.is_err() {
                    return;
                }
                if let Ok(message) = serde_json::from_slice(&body) {
                    if tx.send(message).is_err() {
                        return;
                    }
                }
            }
        });
        let mut client = Self { _child: child, input, messages, next: 0, diagnostics: HashMap::new(), open: HashMap::new(), started: Instant::now() };
        client
            .request(
                "initialize",
                json!({"processId": std::process::id(), "rootUri": uri(root),
                    "workspaceFolders": [{"uri": uri(root), "name": "project"}],
                    "capabilities": {"textDocument": {"hover": {"contentFormat": ["plaintext"]},
                        "documentSymbol": {"hierarchicalDocumentSymbolSupport": true}, "publishDiagnostics": {}}}}),
            )
            .await?;
        client.notify("initialized", json!({})).await?;
        Ok(client)
    }

    async fn send(&mut self, message: Value) -> Result<(), String> {
        let body = message.to_string();
        let framed = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        self.input.write_all(framed.as_bytes()).await.map_err(|e| format!("the language server is gone: {e}"))?;
        self.input.flush().await.map_err(|e| e.to_string())
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params})).await
    }

    /// Takes one message in; returns it when it answers `wanted`.
    async fn take(&mut self, message: Value, wanted: u64) -> Result<Option<Value>, String> {
        if message["method"] == "textDocument/publishDiagnostics" {
            let file = message["params"]["uri"].as_str().unwrap_or_default().to_string();
            self.diagnostics.insert(file, message["params"]["diagnostics"].clone());
        } else if message.get("method").is_some() {
            // What the server asks of us gets an empty answer, or it waits for ever.
            if let Some(id) = message.get("id") {
                let result = match message["params"]["items"].as_array() {
                    Some(items) => Value::Array(vec![Value::Null; items.len()]),
                    None => Value::Null,
                };
                self.send(json!({"jsonrpc": "2.0", "id": id, "result": result})).await?;
            }
        } else if message["id"].as_u64() == Some(wanted) {
            if let Some(e) = message.get("error") {
                return Err(e["message"].as_str().unwrap_or("the request failed").to_string());
            }
            return Ok(Some(message["result"].clone()));
        }
        Ok(None)
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        let answer = async {
            while let Some(message) = self.messages.recv().await {
                if let Some(result) = self.take(message, id).await? {
                    return Ok(result);
                }
            }
            Err("the language server stopped".to_string())
        };
        tokio::time::timeout(Duration::from_secs(60), answer).await.map_err(|_| "the language server did not answer".to_string())?
    }

    /// A request whose empty answer is asked again while the server is new.
    async fn ask(&mut self, method: &str, params: Value) -> Result<Value, String> {
        loop {
            let result = self.request(method, params.clone()).await;
            let empty = match &result {
                Ok(v) => v.is_null() || v.as_array().is_some_and(Vec::is_empty),
                // "content modified": the server is still loading.
                Err(e) => e.contains("content modified"),
            };
            if !empty || self.started.elapsed() > LOADING {
                return result;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn sync(&mut self, file: &Path, extension: &str) -> Result<String, String> {
        let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
        let address = uri(file);
        match self.open.get(&address).cloned() {
            Some((_, old)) if old == text => {}
            Some((version, _)) => {
                self.diagnostics.retain(|k, _| !same_file(k, &address));
                self.notify("textDocument/didChange", json!({"textDocument": {"uri": address, "version": version + 1},
                    "contentChanges": [{"text": text}]})).await?;
                self.open.insert(address.clone(), (version + 1, text));
            }
            None => {
                self.notify("textDocument/didOpen", json!({"textDocument": {"uri": address,
                    "languageId": language(extension), "version": 1, "text": text}})).await?;
                self.open.insert(address.clone(), (1, text));
            }
        }
        Ok(address)
    }

    /// The diagnostics of a file: what was pushed, once the server has been quiet for a while.
    async fn wait_diagnostics(&mut self, address: &str) -> Result<Value, String> {
        let started = Instant::now();
        loop {
            let found = self.diagnostics.iter().find(|(k, _)| same_file(k, address)).map(|(_, v)| v.clone());
            let some = found.as_ref().is_some_and(|f| f.as_array().is_some_and(|a| !a.is_empty()));
            let patience = if some { 2 } else if self.started.elapsed() < LOADING { 20 } else { 8 };
            match tokio::time::timeout(Duration::from_secs(patience), self.messages.recv()).await {
                Ok(Some(message)) if started.elapsed() < Duration::from_secs(45) => {
                    self.take(message, 0).await?;
                }
                _ => return Ok(found.unwrap_or_else(|| json!([]))),
            }
        }
    }
}

/// `path:line:column` for a Location or LocationLink.
fn place(location: &Value, root: &Path) -> Option<String> {
    let address = location["uri"].as_str().or_else(|| location["targetUri"].as_str())?;
    let range = location.get("range").or_else(|| location.get("targetSelectionRange"))?;
    let path = url::Url::parse(address).ok()?.to_file_path().ok()?;
    let line = range["start"]["line"].as_u64()? + 1;
    let column = range["start"]["character"].as_u64()? + 1;
    let text = std::fs::read_to_string(&path).ok().and_then(|t| t.lines().nth(line as usize - 1).map(|l| l.trim().to_string()));
    let shown = path.strip_prefix(root).unwrap_or(&path).display().to_string();
    Some(format!("{shown}:{line}:{column}  {}", text.unwrap_or_default()))
}

fn places(result: &Value, root: &Path) -> String {
    let all: Vec<&Value> = match result {
        Value::Array(many) => many.iter().collect(),
        Value::Null => Vec::new(),
        one => vec![one],
    };
    let lines: Vec<String> = all.iter().filter_map(|l| place(l, root)).take(100).collect();
    if lines.is_empty() {
        "nothing found".into()
    } else {
        lines.join("\n")
    }
}

fn outline(symbols: &Value, depth: usize, root: &Path, out: &mut Vec<String>) {
    for symbol in symbols.as_array().into_iter().flatten() {
        let line = symbol["range"]["start"]["line"].as_u64().or_else(|| symbol["location"]["range"]["start"]["line"].as_u64());
        let name = symbol["name"].as_str().unwrap_or_default();
        let detail = symbol["detail"].as_str().unwrap_or_default();
        let at = match symbol.get("location") {
            Some(location) => place(location, root).unwrap_or_default(),
            None => format!("line {}", line.unwrap_or(0) + 1),
        };
        if out.len() < 300 {
            out.push(format!("{}{name} {detail} · {at}", "  ".repeat(depth)));
        }
        outline(&symbol["children"], depth + 1, root, out);
    }
}

/// The position asked for: `character` when given, else where `symbol` is on that line.
fn position(args: &Value, text: &str) -> Result<Value, String> {
    let number = |k: &str| args[k].as_u64().or_else(|| args[k].as_str()?.parse().ok());
    let line = number("line").filter(|l| *l > 0).ok_or("give line (from 1)")?;
    let content = text.lines().nth(line as usize - 1).ok_or("the file has no such line")?;
    let column = match (number("character"), args["symbol"].as_str()) {
        (Some(c), _) if c > 0 => c - 1,
        (_, Some(symbol)) => {
            let byte = content.find(symbol).ok_or("the symbol is not on that line")?;
            content[..byte].encode_utf16().count() as u64
        }
        _ => content.chars().take_while(|c| c.is_whitespace()).count() as u64,
    };
    Ok(json!({"line": line - 1, "character": column}))
}

impl Lsp {
    pub(crate) async fn call(&self, args: &Value, root: &Path) -> Result<String, String> {
        let action = args["action"].as_str().unwrap_or_default();
        let file = root.join(args["path"].as_str().filter(|p| !p.is_empty()).ok_or("give path")?);
        if !file.is_file() {
            return Err("no such file".into());
        }
        let extension = file.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
        let known = servers(&extension);
        if known.is_empty() {
            return Err(format!("no language server is known for .{extension}"));
        }
        let Some((program, path, arguments)) =
            known.iter().find_map(|(name, arguments, _)| on_path(name).map(|p| (*name, p, *arguments)))
        else {
            let how: Vec<&str> = known.iter().map(|s| s.2).collect();
            return Err(format!("no language server for .{extension} is installed: {}", how.join(" or ")));
        };
        let mut servers = self.0.lock().await;
        let key = (program.to_string(), root.to_path_buf());
        if !servers.contains_key(&key) {
            servers.insert(key.clone(), Client::start(&path, arguments, root).await?);
        }
        let client = servers.get_mut(&key).ok_or("no server")?;
        let done = async {
            let address = client.sync(&file, &extension).await?;
            let document = json!({"uri": address});
            let text = client.open[&address].1.clone();
            Ok::<String, String>(match action {
                "definition" | "references" | "hover" => {
                    let at = position(args, &text)?;
                    let mut params = json!({"textDocument": document, "position": at});
                    if action == "references" {
                        params["context"] = json!({"includeDeclaration": true});
                    }
                    let result = client.ask(&format!("textDocument/{action}"), params).await?;
                    if action == "hover" {
                        let contents = &result["contents"];
                        let parts: Vec<&str> = match contents {
                            Value::Array(many) => many.iter().filter_map(|c| c.as_str().or_else(|| c["value"].as_str())).collect(),
                            one => one.as_str().or_else(|| one["value"].as_str()).into_iter().collect(),
                        };
                        if parts.is_empty() { "nothing to say about it".into() } else { parts.join("\n") }
                    } else {
                        places(&result, root)
                    }
                }
                "symbols" => {
                    let result = client.request("textDocument/documentSymbol", json!({"textDocument": document})).await?;
                    let mut lines = Vec::new();
                    outline(&result, 0, root, &mut lines);
                    if lines.is_empty() { "no symbols".into() } else { lines.join("\n") }
                }
                "workspace_symbols" => {
                    let result = client.request("workspace/symbol", json!({"query": args["query"].as_str().unwrap_or_default()})).await?;
                    let mut lines = Vec::new();
                    outline(&result, 0, root, &mut lines);
                    if lines.is_empty() { "no symbols (the project may still be loading)".into() } else { lines.join("\n") }
                }
                "diagnostics" => {
                    let found = client.wait_diagnostics(&address).await?;
                    let lines: Vec<String> = found
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(100)
                        .map(|d| {
                            let level = ["", "error", "warning", "info", "hint"][d["severity"].as_u64().unwrap_or(1).min(4) as usize];
                            format!("{level} line {}: {}", d["range"]["start"]["line"].as_u64().unwrap_or(0) + 1, d["message"].as_str().unwrap_or_default())
                        })
                        .collect();
                    if lines.is_empty() { "no problems reported".into() } else { lines.join("\n") }
                }
                _ => return Err("action is definition, references, hover, symbols, workspace_symbols or diagnostics".into()),
            })
        }
        .await;
        // A server that stopped is started again next time.
        if done.as_ref().is_err_and(|e| e.contains("language server")) {
            servers.remove(&key);
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_and_places() {
        let at = position(&json!({"line": 2, "symbol": "add"}), "x\nfn add() {}").unwrap();
        assert_eq!(at, json!({"line": 1, "character": 3}));
        assert!(position(&json!({"line": 9}), "x").is_err());
        assert_eq!(places(&Value::Null, Path::new(".")), "nothing found");
    }

    /// With a real server installed: `cargo test -p stabia-core --lib real_server -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs rust-analyzer"]
    async fn real_server_answers() {
        let root = std::env::temp_dir().join(format!("stabia-lsp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname=\"t\"\nversion=\"0.1.0\"\nedition=\"2021\"\n").unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn add(a: i32) -> i32 { a }\npub fn two() -> i32 { add(\"x\") }\n").unwrap();
        let lsp = Lsp::default();
        for action in ["symbols", "definition", "hover", "diagnostics"] {
            let args = json!({"action": action, "path": "src/lib.rs", "line": 2, "symbol": "add"});
            println!("LSP {action}: {:?}", lsp.call(&args, &root).await);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
