//! `stabia a365 serve`: the address Agent 365 sends messages and notifications to. Every request
//! must carry a token of Microsoft's for this agent; each is answered by a headless run.
//! It listens on this machine only: a tunnel or a reverse proxy brings the requests here.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::Settings;

const BOT_ISSUER: &str = "https://api.botframework.com";
const BOT_KEYS: &str = "https://login.botframework.com/v1/.well-known/keys";
const BOT_SCOPE: &str = "https://api.botframework.com/.default";
/// The scope an agent's own user answers with.
const AGENTIC_SCOPE: &str = "5a807f24-c9de-44ee-a3a7-329e88a00ffc/.default";
const MOST_BODY: usize = 1 << 20;
const MOST_PROMPT: usize = 100_000;

#[derive(Clone)]
pub struct Serve {
    pub folder: PathBuf,
    pub port: u16,
    pub allowed_senders: Vec<String>,
    /// Off unless asked: a message from outside does not get to act without anybody's consent.
    pub skip_permissions: bool,
}

impl Serve {
    pub fn from(get: impl Fn(&str) -> Option<String>) -> Self {
        let read = |name: &str| {
            get(&format!("STABIA_A365_{name}")).or_else(|| get(&format!("KODINNCLI_A365_{name}"))).filter(|v| !v.trim().is_empty())
        };
        Serve {
            folder: read("SERVE_FOLDER").map(PathBuf::from).or_else(|| std::env::current_dir().ok()).unwrap_or_default(),
            port: read("PORT").and_then(|p| p.parse().ok()).filter(|p| *p != 0).unwrap_or(3978),
            allowed_senders: read("ALLOWED_SENDERS")
                .unwrap_or_default()
                .split([',', ';'])
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect(),
            skip_permissions: read("SKIP_PERMISSIONS").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true")),
        }
    }

    fn permits(&self, activity: &Value) -> bool {
        self.allowed_senders.is_empty()
            || ["id", "aadObjectId", "name"]
                .iter()
                .filter_map(|k| activity["from"][k].as_str())
                .any(|v| self.allowed_senders.iter().any(|a| a.eq_ignore_ascii_case(v)))
    }
}

struct State {
    settings: Settings,
    serve: Serve,
    seen: Mutex<(HashSet<String>, VecDeque<String>)>,
    one_at_a_time: tokio::sync::Semaphore,
}

pub async fn run(settings: Settings, serve: Serve) -> Result<(), String> {
    if settings.client_id.is_empty() || settings.tenant_id.is_empty() {
        return Err("set STABIA_A365_CLIENT_ID and STABIA_A365_TENANT_ID: without them no caller can be checked".into());
    }
    if !serve.folder.is_dir() {
        return Err(format!("the folder {} does not exist", serve.folder.display()));
    }
    let listener = TcpListener::bind(("127.0.0.1", serve.port)).await.map_err(|e| format!("port {}: {e}", serve.port))?;
    eprintln!(
        "Stabia: Agent 365 endpoint on http://127.0.0.1:{}/api/messages, working in {}. {}Ctrl+C stops it.",
        serve.port,
        serve.folder.display(),
        if serve.skip_permissions { "Permissions are NOT asked. " } else { "Actions that need a permission are refused. " }
    );
    let state = Arc::new(State { settings, serve, seen: Default::default(), one_at_a_time: tokio::sync::Semaphore::new(1) });
    loop {
        let (socket, _) = tokio::select! {
            accepted = listener.accept() => accepted.map_err(|e| e.to_string())?,
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(30), answer(socket, state)).await;
        });
    }
}

struct Request {
    method: String,
    path: String,
    bearer: String,
    body: Vec<u8>,
}

async fn read(socket: &mut TcpStream) -> Option<Request> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 8192];
    let head = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 || data.len() > 64 * 1024 {
            return None;
        }
        data.extend_from_slice(&chunk[..n]);
    };
    let text = String::from_utf8_lossy(&data[..head]).into_owned();
    let mut lines = text.lines();
    let mut first = lines.next()?.split_whitespace();
    let (method, path) = (first.next()?.to_string(), first.next()?.split('?').next()?.to_string());
    let mut length = 0;
    let mut bearer = String::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().ok()?;
        } else if name.eq_ignore_ascii_case("authorization") {
            bearer = value.trim().strip_prefix("Bearer ").unwrap_or_default().to_string();
        }
    }
    if length > MOST_BODY {
        return None;
    }
    let mut body = data.split_off(head + 4);
    while body.len() < length {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Some(Request { method, path, bearer, body })
}

async fn answer(mut socket: TcpStream, state: Arc<State>) {
    let Some(request) = read(&mut socket).await else { return };
    let status = handle(request, state).await;
    let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = socket.write_all(reply.as_bytes()).await;
}

async fn handle(request: Request, state: Arc<State>) -> &'static str {
    if request.method != "POST" || request.path != "/api/messages" {
        return "404 Not Found";
    }
    let Ok(activity) = serde_json::from_slice::<Value>(&request.body) else { return "400 Bad Request" };
    if let Err(why) = check(&state.settings, &request.bearer, &activity).await {
        eprintln!("Stabia: refused a request: {why}");
        return "401 Unauthorized";
    }
    if !state.serve.permits(&activity) {
        eprintln!("Stabia: a sender that is not on STABIA_A365_ALLOWED_SENDERS was not answered");
        return "202 Accepted";
    }
    if let Some(id) = activity["id"].as_str() {
        let Ok(mut seen) = state.seen.lock() else { return "500 Internal Server Error" };
        if !seen.0.insert(id.to_string()) {
            return "202 Accepted";
        }
        seen.1.push_back(id.to_string());
        if seen.1.len() > 500 {
            if let Some(old) = seen.1.pop_front() {
                seen.0.remove(&old);
            }
        }
    }
    tokio::spawn(async move {
        let Some((kind, prompt)) = prompt_of(&activity) else { return };
        let Ok(_turn) = state.one_at_a_time.acquire().await else { return };
        let text = work(&state.serve, &prompt).await;
        if let Err(e) = reply(&state.settings, &activity, kind, &text).await {
            eprintln!("Stabia: the answer could not be sent: {e}");
        }
    });
    "202 Accepted"
}

/// The keys of an issuer this agent trusts, and nothing for any other.
fn keys_of(issuer: &str, tenant: &str) -> Option<String> {
    if issuer == BOT_ISSUER {
        return Some(BOT_KEYS.into());
    }
    let ours = [format!("https://login.microsoftonline.com/{tenant}/v2.0"), format!("https://sts.windows.net/{tenant}/")];
    ours.iter().any(|i| i == issuer).then(|| format!("https://login.microsoftonline.com/{tenant}/discovery/v2.0/keys"))
}

/// What the token claims before it is verified, only to choose the keys.
fn unverified_issuer(token: &str) -> Option<String> {
    use base64::Engine;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice::<Value>(&bytes).ok()?["iss"].as_str().map(str::to_string)
}

fn verify(settings: &Settings, token: &str, keys: &JwkSet, issuer: &str, activity: &Value) -> Result<(), String> {
    let header = jsonwebtoken::decode_header(token).map_err(|e| e.to_string())?;
    let kid = header.kid.ok_or("the token names no key")?;
    let jwk = keys.find(&kid).ok_or("the token's key is not one of the issuer's")?;
    let key = DecodingKey::from_jwk(jwk).map_err(|e| e.to_string())?;
    let mut validation = Validation::new(Algorithm::RS256);
    let mut audiences = vec![settings.client_id.clone(), format!("api://{}", settings.client_id)];
    if !settings.blueprint_id.is_empty() {
        audiences.push(settings.blueprint_id.clone());
    }
    validation.set_audience(&audiences);
    validation.set_issuer(&[issuer]);
    validation.set_required_spec_claims(&["exp", "aud", "iss"]);
    let claims = jsonwebtoken::decode::<Value>(token, &key, &validation).map_err(|e| e.to_string())?.claims;
    // A Bot Framework token is for one service address: the request must name the same.
    if issuer == BOT_ISSUER && claims["serviceurl"].as_str() != activity["serviceUrl"].as_str() {
        return Err("the token is for another service address".into());
    }
    Ok(())
}

async fn check(settings: &Settings, token: &str, activity: &Value) -> Result<(), String> {
    if token.is_empty() {
        return Err("no token".into());
    }
    let issuer = unverified_issuer(token).ok_or("not a token")?;
    let address = keys_of(&issuer, &settings.tenant_id).ok_or("an issuer that is not trusted")?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
    let keys: JwkSet = client.get(address).send().await.map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    verify(settings, token, &keys, &issuer, activity)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Message,
    Email,
}

fn strip_html(html: &str) -> String {
    static BLOCKS: once_cell::sync::Lazy<[regex::Regex; 3]> = once_cell::sync::Lazy::new(|| {
        [r"(?is)<script[^>]*>.*?</script>|<style[^>]*>.*?</style>", r"(?i)<br\s*/?>|</p>|</div>", r"<[^>]+>"]
            .map(|p| regex::Regex::new(p).expect("a fixed pattern"))
    });
    let text = BLOCKS[0].replace_all(html, " ");
    let text = BLOCKS[1].replace_all(&text, "\n");
    let text = BLOCKS[2].replace_all(&text, " ");
    let text = text.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&");
    text.split('\n').map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// What to ask the agent, and how to answer.
fn prompt_of(activity: &Value) -> Option<(Kind, String)> {
    let entity = |name: &str| {
        activity["entities"].as_array()?.iter().find(|e| e["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(name)))
    };
    let text = activity["text"].as_str().unwrap_or_default().trim();
    let (kind, prompt) = if let Some(email) = entity("emailNotification") {
        let body = strip_html(email["htmlBody"].as_str().unwrap_or(text));
        (Kind::Email, format!("An e-mail came to you. Reply with the answer to send back, as plain text.\n\n{body}"))
    } else if let Some(comment) = entity("wpxComment") {
        let document = comment["documentId"].as_str().unwrap_or("unknown");
        (Kind::Message, format!("You were mentioned in a comment of the document {document}. Reply with the answer to post.\n\n{text}"))
    } else {
        if activity["type"] != "message" || text.is_empty() {
            return None;
        }
        (Kind::Message, text.to_string())
    };
    Some((kind, prompt.chars().take(MOST_PROMPT).collect()))
}

/// One headless run of this same program.
async fn work(serve: &Serve, prompt: &str) -> String {
    let Ok(program) = std::env::current_exe() else { return "The agent failed.".into() };
    let mut command = tokio::process::Command::new(program);
    command.args(["-p", "", "--output-format", "json"]);
    if serve.skip_permissions {
        command.args(["--trust", "--dangerously-skip-permissions"]);
    }
    let settings = super::settings();
    for (name, secret) in [("STABIA_A365_CLIENT_SECRET", &settings.client_secret), ("STABIA_A365_CLIENT_CERT_PASSWORD", &settings.certificate_password)] {
        if !secret.is_empty() {
            command.env(name, secret);
        }
    }
    command
        .current_dir(&serve.folder)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let Ok(mut child) = command.spawn() else { return "The agent could not be started.".into() };
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(prompt.as_bytes()).await;
    }
    match tokio::time::timeout(Duration::from_secs(15 * 60), child.wait_with_output()).await {
        Ok(Ok(out)) => said(&String::from_utf8_lossy(&out.stdout), out.status.code()),
        Ok(Err(e)) => format!("The agent failed: {e}"),
        Err(_) => "The agent did not finish within 15 minutes and was stopped.".into(),
    }
}

fn said(output: &str, code: Option<i32>) -> String {
    let result = output.lines().rev().filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok()).find_map(|v| v["result"].as_str().map(str::to_string));
    match result {
        Some(text) if !text.trim().is_empty() => text.trim().to_string(),
        Some(_) => "(no answer)".into(),
        None => format!("The agent stopped with exit code {}.", code.unwrap_or(-1)),
    }
}

/// The token goes only to Microsoft's own services, whatever the request says.
fn replies_to(activity: &Value) -> Result<url::Url, String> {
    let address = activity["serviceUrl"].as_str().ok_or("no service address")?;
    let mut url = url::Url::parse(address).map_err(|e| e.to_string())?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let trusted = url.scheme() == "https"
        && (host == "smba.trafficmanager.net"
            || [".botframework.com", ".microsoft.com", ".cloud.microsoft", ".teams.microsoft.us"].iter().any(|d| host.ends_with(d)));
    if !trusted {
        return Err(format!("{address} is not a Microsoft service"));
    }
    let conversation = activity["conversation"]["id"].as_str().ok_or("no conversation")?;
    let id = activity["id"].as_str().ok_or("no activity id")?;
    url.path_segments_mut().map_err(|_| "bad address")?.pop_if_empty().extend(["v3", "conversations", conversation, "activities", id]);
    Ok(url)
}

fn reply_body(activity: &Value, kind: Kind, text: &str) -> Value {
    let mut body = json!({
        "type": "message",
        "channelId": activity["channelId"].as_str().unwrap_or_default().split(':').next().unwrap_or_default(),
        "serviceUrl": activity["serviceUrl"],
        "from": activity["recipient"],
        "recipient": activity["from"],
        "conversation": activity["conversation"],
        "replyToId": activity["id"],
        "text": text,
    });
    if kind == Kind::Email {
        let html = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\n', "<br>");
        body["text"] = "".into();
        body["entities"] = json!([{"type": "emailResponse", "htmlBody": html}, {"type": "ProductInfo", "id": "email"}]);
    }
    body
}

async fn reply(settings: &Settings, activity: &Value, kind: Kind, text: &str) -> Result<(), String> {
    let url = replies_to(activity)?;
    let me = &activity["recipient"];
    let text_of = |key: &str| me[key].as_str().unwrap_or_default();
    // The tenant is the configured one: the request does not get to choose it.
    let token = match text_of("role") {
        "agenticUser" => {
            super::auth::agent_user_token(settings, &settings.tenant_id, text_of("agenticAppId"), text_of("agenticUserId"), AGENTIC_SCOPE).await?
        }
        "agenticAppInstance" => {
            let instance = Settings { agent_id: text_of("agenticAppId").to_string(), blueprint_id: settings.client_id.clone(), ..settings.clone() };
            super::auth::token(&instance, AGENTIC_SCOPE).await?
        }
        _ => super::auth::token(settings, BOT_SCOPE).await?,
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let answer = client.post(url).bearer_auth(token).json(&reply_body(activity, kind, text)).send().await.map_err(|e| e.to_string())?;
    if answer.status().is_success() { Ok(()) } else { Err(format!("the service answered {}", answer.status())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed(claims: Value, key: &jsonwebtoken::EncodingKey) -> String {
        let mut header = jsonwebtoken::Header::new(Algorithm::RS256);
        header.kid = Some("k1".into());
        jsonwebtoken::encode(&header, &claims, key).unwrap()
    }

    #[test]
    fn only_a_token_of_a_trusted_issuer_for_this_agent_passes() {
        use base64::Engine;
        use rsa::pkcs8::EncodePrivateKey;
        use rsa::traits::PublicKeyParts;
        let private = rsa::RsaPrivateKey::new(&mut rand::thread_rng(), 2048).unwrap();
        let pem = private.to_pkcs8_pem(Default::default()).unwrap();
        let key = jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap();
        let encode = |n: &rsa::BigUint| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(n.to_bytes_be());
        let keys: JwkSet = serde_json::from_value(json!({"keys": [
            {"kty": "RSA", "use": "sig", "alg": "RS256", "kid": "k1", "n": encode(private.n()), "e": encode(private.e())}
        ]}))
        .unwrap();
        let settings = Settings { client_id: "me".into(), tenant_id: "t".into(), ..Default::default() };
        let activity = json!({"serviceUrl": "https://smba.trafficmanager.net/x"});
        let exp = chrono::Utc::now().timestamp() + 600;
        let claims = |aud: &str, url: &str, exp: i64| json!({"iss": BOT_ISSUER, "aud": aud, "exp": exp, "serviceurl": url});
        let good = signed(claims("me", "https://smba.trafficmanager.net/x", exp), &key);
        assert_eq!(verify(&settings, &good, &keys, BOT_ISSUER, &activity), Ok(()));
        assert!(verify(&settings, &signed(claims("other", "https://smba.trafficmanager.net/x", exp), &key), &keys, BOT_ISSUER, &activity).is_err());
        assert!(verify(&settings, &signed(claims("me", "https://evil.example/", exp), &key), &keys, BOT_ISSUER, &activity).is_err());
        assert!(verify(&settings, &signed(claims("me", "https://smba.trafficmanager.net/x", exp - 1200), &key), &keys, BOT_ISSUER, &activity).is_err());
        let tampered = format!("{}AAAA", &good[..good.len() - 4]);
        assert!(verify(&settings, &tampered, &keys, BOT_ISSUER, &activity).is_err());
        assert!(keys_of("https://login.microsoftonline.com/other/v2.0", "t").is_none());
        assert!(keys_of("https://login.microsoftonline.com/t/v2.0", "t").is_some());
    }

    #[test]
    fn messages_and_mail_become_prompts_and_answers_go_back_to_microsoft_only() {
        let mail = json!({"type": "message", "id": "1", "channelId": "agents:email", "serviceUrl": "https://smba.trafficmanager.net/emea/",
            "conversation": {"id": "c/../x"}, "from": {"id": "u"}, "recipient": {"id": "a"},
            "entities": [{"type": "emailNotification", "htmlBody": "<style>x{}</style><p>Hi &amp; bye</p>"}]});
        let (kind, prompt) = prompt_of(&mail).unwrap();
        assert!(kind == Kind::Email && prompt.ends_with("Hi & bye"));
        let url = replies_to(&mail).unwrap();
        assert_eq!(url.as_str(), "https://smba.trafficmanager.net/emea/v3/conversations/c%2F..%2Fx/activities/1");
        let body = reply_body(&mail, kind, "a<b");
        assert_eq!((body["channelId"].as_str(), body["entities"][0]["htmlBody"].as_str()), (Some("agents"), Some("a&lt;b")));
        for bad in ["http://smba.trafficmanager.net/", "https://evil.trafficmanager.net/", "https://microsoft.com.evil.example/"] {
            let mut other = mail.clone();
            other["serviceUrl"] = bad.into();
            assert!(replies_to(&other).is_err(), "{bad}");
        }
        let serve = Serve::from(|n| (n == "STABIA_A365_ALLOWED_SENDERS").then(|| "boss".to_string()));
        assert!(!serve.permits(&mail) && !serve.skip_permissions);
        assert_eq!(said("log\n{\"type\":\"result\",\"result\":\"done\"}\n", Some(0)), "done");
    }
}
