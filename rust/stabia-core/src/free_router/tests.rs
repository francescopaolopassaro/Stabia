//! End to end against a local server that plays two providers.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use super::limits::{allowance_exhausted, retry_from_body, retry_from_header};
use super::state::RouterState;
use super::*;
use crate::llm::providers::FreeRouterProvider;
use crate::llm::{ChatMessage, LlmProvider};

type Pages = Arc<Mutex<BTreeMap<String, (u16, String)>>>;

/// Answers by path, whatever the method.
async fn server(pages: Pages) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let pages = Arc::clone(&pages);
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let n = socket.read(&mut buffer).await.unwrap_or(0);
                    request.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&request).to_lowercase();
                    let Some(head) = text.find("\r\n\r\n") else {
                        if n == 0 {
                            return;
                        }
                        continue;
                    };
                    let length = text
                        .split("content-length:")
                        .nth(1)
                        .and_then(|v| v.split("\r\n").next()?.trim().parse().ok())
                        .unwrap_or(0usize);
                    if n == 0 || request.len() >= head + 4 + length {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request);
                let path = text.split_whitespace().nth(1).unwrap_or_default();
                let (status, body) = pages.lock().unwrap().get(path).cloned().unwrap_or((404, "{}".into()));
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    address
}

fn answer(text: &str) -> String {
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":7,\"completion_tokens\":3}}}}\n\ndata: [DONE]\n\n"
    )
}

/// The three catalog files for providers `a` and `b` served at `base`.
fn catalog_files(base: &str, version: &str) -> [String; 3] {
    let provider = |id: &str, extra: &str| {
        format!(r#"{{"id":"{id}","name":"{}","baseUrl":"{base}/{id}/v1"{extra}}}"#, id.to_uppercase())
    };
    let providers = format!(
        r#"{{"schema":1,"providers":[{},{},{}]}}"#,
        provider("a", ""),
        provider("b", ""),
        provider("open", r#","access":"public-list""#)
    );
    let model = |p: &str, rank: u32| {
        format!(r#"{{"provider":"{p}","id":"{p}-model","intelligenceRank":{rank},"tools":true}}"#)
    };
    let models = format!(
        r#"{{"schema":1,"models":[{},{},{{"provider":"open","intelligenceRank":3}}]}}"#,
        model("a", 1),
        model("b", 2)
    );
    let hash = |t: &str| format!("{:x}", Sha256::digest(t.as_bytes()));
    let index = format!(
        r#"{{"schema":1,"version":"{version}","files":{{"providers.json":{{"sha256":"{}"}},"models.json":{{"sha256":"{}"}}}}}}"#,
        hash(&providers),
        hash(&models)
    );
    [index, providers, models]
}

fn folder() -> PathBuf {
    std::env::temp_dir().join(format!("stabia-router-{}", uuid::Uuid::new_v4()))
}

/// A router whose downloaded catalog points at the local server.
async fn fixture() -> (Arc<FreeRouter>, Pages, PathBuf, String) {
    let pages = Pages::default();
    let base = server(Arc::clone(&pages)).await;
    let dir = folder();
    std::fs::create_dir_all(dir.join("catalog")).unwrap();
    for (name, text) in ["index.json", "providers.json", "models.json"].iter().zip(catalog_files(&base, "9999.1")) {
        std::fs::write(dir.join("catalog").join(name), text).unwrap();
    }
    for id in ["a", "b"] {
        pages.lock().unwrap().insert(format!("/{id}/v1/models"), (200, format!(r#"{{"data":[{{"id":"{id}-model"}}]}}"#)));
    }
    (Arc::new(FreeRouter::open(&dir).unwrap()), pages, dir, base)
}

fn set(pages: &Pages, path: &str, status: u16, body: String) {
    pages.lock().unwrap().insert(path.into(), (status, body));
}

fn provider(router: &Arc<FreeRouter>) -> FreeRouterProvider {
    FreeRouterProvider::new("free-router", "Free Router", "auto", Arc::clone(router)).with_backup()
}

async fn ask(router: &Arc<FreeRouter>) -> Result<String, crate::llm::ProviderError> {
    let chat = provider(router).chat(&[ChatMessage::user("hi")], &[], CancellationToken::new()).await;
    chat.map(|r| r.text)
}

#[test]
fn the_shipped_catalog_loads_and_skips_entries_without_id() {
    let shipped = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../catalog");
    let snapshot = Snapshot::load(&[shipped]).unwrap();
    assert!(snapshot.providers.len() > 50 && snapshot.models.len() > 50);
    assert!(snapshot.models.iter().all(|m| !m.id.is_empty()));
}

#[tokio::test]
async fn keys_are_verified_and_a_failing_route_falls_back() {
    let (router, pages, dir, _) = fixture().await;
    set(&pages, "/a/v1/models", 401, r#"{"error":{"message":"bad key"}}"#.into());
    assert!(router.add_key("a", "wrong", Default::default(), None).await.unwrap_err().contains("bad key"));
    assert!(router.keys().is_empty());

    set(&pages, "/a/v1/models", 200, r#"{"data":[{"id":"a-model"}]}"#.into());
    router.add_key("a", "k1", Default::default(), None).await.unwrap();
    router.add_key("b", "k2", Default::default(), None).await.unwrap();

    let on_disk = std::fs::read(dir.join(DB_FILE)).unwrap();
    assert!(!String::from_utf8_lossy(&on_disk).contains("\"api_key\":\"k2\""), "keys are encrypted");

    set(&pages, "/a/v1/chat/completions", 200, answer("from a"));
    assert_eq!(ask(&router).await.unwrap(), "from a");

    set(&pages, "/a/v1/chat/completions", 429, r#"{"error":{"message":"daily quota exceeded"}}"#.into());
    set(&pages, "/b/v1/chat/completions", 200, answer("from b"));
    assert_eq!(ask(&router).await.unwrap(), "from b");
    let needs = Needs { tools: true, tokens: 10, ..Default::default() };
    let left: Vec<String> = router.plan(needs, &RouteOptions::default()).iter().map(Route::name).collect();
    assert_eq!(left, ["b/b-model"]);

    // Another session sees the same pause and usage.
    let other = FreeRouter::open(&dir).unwrap();
    assert_eq!(other.plan(needs, &RouteOptions::default()).len(), 1);
    assert!(other.status_text().contains("1 requests, 10 tokens"), "{}", other.status_text());
}

#[tokio::test]
async fn when_nothing_can_answer_the_call_fails() {
    let (router, pages, _, _) = fixture().await;
    assert!(ask(&router).await.unwrap_err().to_string().contains("add a key"));
    router.add_key("a", "k", Default::default(), None).await.unwrap();
    set(&pages, "/a/v1/chat/completions", 401, "{}".into());
    assert!(ask(&router).await.unwrap_err().to_string().contains("resting"));
}

#[tokio::test]
async fn public_lists_give_real_ids_without_a_key() {
    let (router, pages, _, _) = fixture().await;
    assert!(router.models_of("open").is_empty());
    let list = r#"{"data":[{"id":"x/free-one:free","supports_tools":true},{"id":"x/paid","pricing":{"prompt":"1","completion":"1"}}]}"#;
    set(&pages, "/open/v1/models", 200, list.into());
    assert_eq!(router.refresh_models(Some("open"), true).await, 1);
    let ids: Vec<String> = router.models_of("open").into_iter().map(|m| m.id).collect();
    assert_eq!(ids, ["x/free-one:free"]);
}

#[tokio::test]
async fn a_newer_catalog_is_downloaded_only_with_the_right_hashes() {
    let pages = Pages::default();
    let base = server(Arc::clone(&pages)).await;
    let files = catalog_files(&base, "9999.2");
    for (name, text) in ["index.json", "providers.json", "models.json"].iter().zip(&files) {
        set(&pages, &format!("/{name}"), 200, text.clone());
    }
    let dir = folder();
    let client = reqwest::Client::new();
    set(&pages, "/models.json", 200, format!("{} ", files[2]));
    let tampered = catalog::download(&client, &base, &dir, "1").await;
    assert!(tampered.unwrap_err().contains("wrong hash"));
    set(&pages, "/models.json", 200, files[2].clone());
    assert_eq!(catalog::download(&client, &base, &dir, "1").await.unwrap().unwrap().version, "9999.2");
    assert_eq!(Snapshot::load(&[dir.clone()]).unwrap().version, "9999.2");
    assert!(catalog::download(&client, &base, &dir, "9999.2").await.unwrap().is_none());
}

/// `cargo test -- --ignored published_catalog`
#[tokio::test]
#[ignore = "goes to GitHub"]
async fn the_published_catalog_downloads() {
    let dir = folder();
    let client = crate::llm::http::client();
    let found = catalog::download(&client, catalog::DEFAULT_CATALOG_URL, &dir, "0").await.unwrap().unwrap();
    assert!(!found.providers.is_empty() && !found.models.is_empty());
    assert_eq!(Snapshot::load(&[dir]).unwrap().version, found.version);
}

#[tokio::test]
async fn the_command_changes_the_settings() {
    let (router, ..) = fixture().await;
    router.add_key("a", "k", Default::default(), Some("mine")).await.unwrap();
    router.command("strategy fast").await.unwrap();
    router.command("off").await.unwrap();
    assert!(router.command("status").await.unwrap().contains("off · strategy Speed"));
    assert!(ask(&router).await.unwrap_err().to_string().contains("is off"));
    assert!(router.command("remove 2").await.is_err());
    assert_eq!(router.command("remove 1").await.unwrap(), "Removed mine.");
}

#[tokio::test]
async fn an_edited_catalog_is_read_again_without_restarting() {
    let (router, _, dir, _) = fixture().await;
    let models = dir.join("catalog").join("models.json");
    let edited = std::fs::read_to_string(&models).unwrap().replace("a-model", "a-newer-model");
    std::fs::write(&models, edited).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    router.plan(Needs::default(), &RouteOptions::default());
    assert_eq!(router.models_of("a")[0].id, "a-newer-model");

    // A half-written file does not empty the router.
    std::fs::write(&models, "{").unwrap();
    router.reload_catalog().unwrap();
    assert!(!router.catalog().providers.is_empty());
}

#[test]
fn quotas_leave_room_and_say_when_it_returns() {
    let now = Utc::now();
    let mut model = ModelEntry { id: "m".into(), ..Default::default() };
    model.limits.rpm = Some(2);
    let mut state = RouterState::default();
    state.record_usage("k", "m", 1, now);
    assert!(state.has_room("k", &model, 1, now));
    state.record_usage("k", "m", 1, now);
    assert!(!state.has_room("k", &model, 1, now));
    let wait = state.wait_for_room("k", &model, 1, now).unwrap();
    assert!(wait >= Duration::seconds(60) && wait < Duration::seconds(61));
    // Pauses grow with repeated failures.
    let first = state.pause("x".into(), None, now);
    assert!(state.pause("x".into(), None, now) > first);
}

#[test]
fn what_providers_say_about_retrying_is_understood() {
    assert_eq!(retry_from_header("30"), Some(Duration::seconds(30)));
    assert_eq!(retry_from_header("1m30s"), Some(Duration::seconds(90)));
    assert_eq!(retry_from_body("Please try again in 2 minutes."), Some(Duration::minutes(2)));
    assert_eq!(retry_from_body(r#"{"error":{"details":[{"retryDelay":"7s"}]}}"#), Some(Duration::seconds(7)));
    assert!(allowance_exhausted(429, "You exceeded your current quota"));
    assert!(!allowance_exhausted(429, "slow down"));
}
