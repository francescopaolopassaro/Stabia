//! Signing in to an MCP server that asks for OAuth: discovery, registration, the authorization
//! code flow with PKCE through the browser and a loopback address, and refresh. Tokens are kept
//! sealed in `~/.stabia/mcp-auth.json`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

use crate::secrets;

const WAIT_FOR_THE_USER: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Grant {
    /// The server these were given for: they are never sent to another.
    server: String,
    token_endpoint: String,
    client_id: String,
    access: String,
    refresh: Option<String>,
    /// Seconds since the epoch; 0 when the server did not say.
    expires: u64,
}

fn file(home: &Path) -> PathBuf {
    home.join("mcp-auth.json")
}

fn load(home: &Path) -> HashMap<String, Grant> {
    std::fs::read_to_string(file(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn store(home: &Path, name: &str, grant: Option<Grant>) -> Result<(), String> {
    let mut all = load(home);
    match grant {
        Some(grant) => all.insert(name.to_string(), grant),
        None => all.remove(name),
    };
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    std::fs::write(file(home), text).map_err(|e| e.to_string())
}

pub fn logout(home: &Path, name: &str) -> Result<(), String> {
    store(home, name, None)
}

pub fn signed_in(home: &Path, name: &str) -> bool {
    load(home).contains_key(name)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random() -> String {
    // Two random UUIDs: 244 bits from the system's generator.
    let mut bytes = uuid::Uuid::new_v4().into_bytes().to_vec();
    bytes.extend(uuid::Uuid::new_v4().into_bytes());
    base64(&bytes)
}

/// An address an authorization may use: https, or http on this machine.
fn safe(address: &str) -> Result<Url, String> {
    let url = Url::parse(address).map_err(|e| format!("bad address {address}: {e}"))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match url.scheme() {
        "https" => Ok(url),
        "http" if local => Ok(url),
        _ => Err(format!("{address} must be https")),
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())
}

async fn get_json(http: &reqwest::Client, url: Url) -> Option<Value> {
    let response = http.get(url).send().await.ok()?;
    response.status().is_success().then_some(())?;
    response.json().await.ok()
}

/// `https://host/.well-known/NAME/path`, then without the path.
fn well_known(of: &Url, name: &str) -> Vec<Url> {
    let path = of.path().trim_end_matches('/');
    let mut found = Vec::new();
    for tail in [format!("/.well-known/{name}{path}"), format!("/.well-known/{name}")] {
        let mut url = of.clone();
        url.set_query(None);
        url.set_path(&tail);
        if !found.contains(&url) {
            found.push(url);
        }
    }
    found
}

/// The metadata of the authorization server of `server`.
async fn discover(http: &reqwest::Client, server: &Url) -> Result<Value, String> {
    let mut issuer = None;
    for url in well_known(server, "oauth-protected-resource") {
        if let Some(found) = get_json(http, url).await {
            issuer = found["authorization_servers"][0].as_str().map(str::to_string);
            break;
        }
    }
    // Older servers are their own authorization server.
    let issuer = match issuer {
        Some(address) => safe(&address)?,
        None => server.clone(),
    };
    for name in ["oauth-authorization-server", "openid-configuration"] {
        for url in well_known(&issuer, name) {
            if let Some(found) = get_json(http, url).await.filter(|v| v["token_endpoint"].is_string()) {
                return Ok(found);
            }
        }
    }
    Err("the server does not describe how to sign in (no OAuth metadata)".into())
}

async fn register(http: &reqwest::Client, endpoint: &str, redirect: &str) -> Result<String, String> {
    let answer: Value = http
        .post(safe(endpoint)?)
        .json(&json!({"client_name": "Stabia", "redirect_uris": [redirect], "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"], "token_endpoint_auth_method": "none"}))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| format!("registration: {e}"))?;
    answer["client_id"].as_str().map(str::to_string).ok_or_else(|| format!("registration refused: {answer}"))
}

fn grant(answer: &Value, server: &str, token_endpoint: &str, client_id: &str, old: Option<&str>) -> Result<Grant, String> {
    let access = answer["access_token"].as_str().ok_or_else(|| {
        format!("no token: {}", answer["error_description"].as_str().or_else(|| answer["error"].as_str()).unwrap_or("refused"))
    })?;
    let refresh = answer["refresh_token"].as_str().map(secrets::seal).transpose()?.or_else(|| old.map(str::to_string));
    Ok(Grant {
        server: server.into(),
        token_endpoint: token_endpoint.into(),
        client_id: client_id.into(),
        access: secrets::seal(access)?,
        refresh,
        expires: answer["expires_in"].as_u64().map_or(0, |s| now() + s),
    })
}

async fn exchange(http: &reqwest::Client, endpoint: &str, form: &[(&str, &str)]) -> Result<Value, String> {
    http.post(safe(endpoint)?)
        .header("Accept", "application/json")
        .form(form)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| format!("token answer: {e}"))
}

/// The browser comes back here with the code.
async fn wait_code(listener: tokio::net::TcpListener, state: &str) -> Result<String, String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let mut buffer = vec![0; 8192];
        let read = stream.read(&mut buffer).await.map_err(|e| e.to_string())?;
        let request = String::from_utf8_lossy(&buffer[..read]);
        let target = request.split_whitespace().nth(1).unwrap_or_default();
        let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else { continue };
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        // Only the answer to our own question counts.
        let ours = url.path() == "/callback" && query.get("state").is_some_and(|s| s == state);
        let body = if ours { "You can close this window and go back to Stabia." } else { "Not expected." };
        let status = if ours { "200 OK" } else { "400 Bad Request" };
        let reply = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let _ = stream.write_all(reply.as_bytes()).await;
        if ours {
            return match query.get("code") {
                Some(code) => Ok(code.clone()),
                None => Err(format!("sign-in refused: {}", query.get("error").map_or("no code", String::as_str))),
            };
        }
    }
}

/// Signs in to the server `name` at `address`. `show` receives the address to open in a browser;
/// `client_id` is used when the server does not register clients by itself.
pub async fn login(
    home: &Path,
    name: &str,
    address: &str,
    client_id: Option<&str>,
    show: impl Fn(&str),
) -> Result<(), String> {
    let server = safe(address)?;
    let http = client()?;
    let metadata = discover(&http, &server).await?;
    let text = |key: &str| metadata[key].as_str().ok_or_else(|| format!("the metadata has no {key}"));
    let (authorize, token) = (text("authorization_endpoint")?, text("token_endpoint")?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let client_id = match (client_id, metadata["registration_endpoint"].as_str()) {
        (Some(id), _) => id.to_string(),
        (None, Some(endpoint)) => register(&http, endpoint, &redirect).await?,
        (None, None) => return Err("the server does not register clients: add \"client_id\" to it in mcp.json".into()),
    };
    let (verifier, state) = (random(), random());
    let mut url = safe(authorize)?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client_id)
        .append_pair("redirect_uri", &redirect)
        .append_pair("state", &state)
        .append_pair("code_challenge", &base64(&Sha256::digest(verifier.as_bytes())))
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", server.as_str());
    show(url.as_str());
    let code = tokio::time::timeout(WAIT_FOR_THE_USER, wait_code(listener, &state))
        .await
        .map_err(|_| "no sign-in within five minutes".to_string())??;
    let answer = exchange(
        &http,
        token,
        &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &redirect), ("client_id", &client_id), ("code_verifier", &verifier), ("resource", server.as_str())],
    )
    .await?;
    let granted = grant(&answer, address, token, &client_id, None)?;
    store(home, name, Some(granted))
}

/// The token to send to `address`, renewed when it is about to expire.
pub async fn token(home: &Path, name: &str, address: &str) -> Option<String> {
    let held = load(home).remove(name).filter(|g| g.server == address)?;
    if held.expires != 0 && held.expires < now() + 60 {
        let refresh = secrets::open(held.refresh.as_deref()?).ok()?;
        let http = client().ok()?;
        let form = [("grant_type", "refresh_token"), ("refresh_token", refresh.as_str()), ("client_id", held.client_id.as_str())];
        let answer = exchange(&http, &held.token_endpoint, &form).await.ok()?;
        let renewed = grant(&answer, address, &held.token_endpoint, &held.client_id, held.refresh.as_deref()).ok()?;
        let access = secrets::open(&renewed.access).ok();
        let _ = store(home, name, Some(renewed));
        return access;
    }
    secrets::open(&held.access).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that describes itself, registers, and gives tokens for the right verifier.
    async fn server() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let me = base.clone();
        tokio::spawn(async move {
            let mut challenge = String::new();
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buffer = vec![0; 8192];
                let read = stream.read(&mut buffer).await.unwrap();
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let target = request.split_whitespace().nth(1).unwrap_or_default().to_string();
                let body = request.split("\r\n\r\n").nth(1).unwrap_or_default();
                let answer = if target.starts_with("/.well-known/oauth-authorization-server") {
                    json!({"authorization_endpoint": format!("{me}/authorize"), "token_endpoint": format!("{me}/token"),
                        "registration_endpoint": format!("{me}/register")})
                } else if target == "/register" {
                    json!({"client_id": "abc"})
                } else if target.starts_with("/challenge/") {
                    challenge = target.trim_start_matches("/challenge/").to_string();
                    json!({})
                } else if target == "/token" {
                    let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
                    if form["grant_type"] == "refresh_token" {
                        json!({"access_token": "second", "expires_in": 3600})
                    } else if base64(&Sha256::digest(form["code_verifier"].as_bytes())) == challenge {
                        json!({"access_token": "first", "refresh_token": "again", "expires_in": 1})
                    } else {
                        json!({"error": "invalid_grant"})
                    }
                } else {
                    let reply = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    stream.write_all(reply.as_bytes()).await.unwrap();
                    continue;
                };
                let text = answer.to_string();
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        base
    }

    #[tokio::test]
    async fn signing_in_and_renewing() {
        let base = server().await;
        let home = std::env::temp_dir().join(format!("stabia-oauth-{}", uuid::Uuid::new_v4()));
        let address = format!("{base}/mcp");
        // The "browser": tells the server the challenge, then comes back with a code.
        let browser = |url: &str| {
            let url = Url::parse(url).unwrap();
            let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
            let (challenge, state, back) = (q["code_challenge"].clone(), q["state"].clone(), q["redirect_uri"].clone());
            let base = base.clone();
            tokio::spawn(async move {
                reqwest::get(format!("{base}/challenge/{challenge}")).await.unwrap();
                reqwest::get(format!("{back}?code=nope&state=wrong")).await.unwrap();
                reqwest::get(format!("{back}?code=xyz&state={state}")).await.unwrap();
            });
        };
        login(&home, "demo", &address, None, browser).await.unwrap();
        let written = std::fs::read_to_string(file(&home)).unwrap();
        assert!(!written.contains("\"first\"") && !written.contains("\"again\""), "{written}");
        // It lasts a second: asking again renews it.
        assert_eq!(token(&home, "demo", &address).await.as_deref(), Some("second"));
        assert_eq!(token(&home, "demo", "https://elsewhere.example/mcp").await, None);
        logout(&home, "demo").unwrap();
        assert!(!signed_in(&home, "demo"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
