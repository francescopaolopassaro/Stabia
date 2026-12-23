//! Spans of a run, sent as OTLP/HTTP JSON: `invoke_agent`, `chat`, `execute_tool`.
//! Content is left out unless asked for. A failure to send never stops the work.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use once_cell::sync::OnceCell;
use serde_json::{json, Value};

use super::{Settings, Target};

const NOT_RECORDED: &str = "(content not recorded)";
/// The service refuses bodies over 1 MB.
const MOST_BODY: usize = 900_000;
const MOST_VALUE: usize = 32_000;

type Mask = Arc<dyn Fn(&str) -> String + Send + Sync>;

struct Exporter {
    settings: Settings,
    folder: PathBuf,
    mask: Mutex<Option<Mask>>,
    last_error: Mutex<Option<String>>,
    pending: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

static EXPORTER: OnceCell<Exporter> = OnceCell::new();

/// Turns the telemetry on when the environment asks for it and nothing is missing.
pub fn start(settings: Settings, home: &std::path::Path) -> Option<String> {
    if !settings.enabled {
        return None;
    }
    let missing = settings.problems();
    if !missing.is_empty() {
        return Some(format!("Agent 365 is on but not set up: missing {}. Nothing is sent.", missing.join(", ")));
    }
    let _ = EXPORTER.set(Exporter {
        settings,
        folder: home.join("logs"),
        mask: Mutex::new(None),
        last_error: Mutex::new(None),
        pending: Mutex::new(Vec::new()),
    });
    None
}

/// What recorded content goes through before it leaves (the privacy rules).
pub fn mask_with(mask: Mask) {
    if let Some(Ok(mut slot)) = EXPORTER.get().map(|e| e.mask.lock()) {
        *slot = Some(mask);
    }
}

pub fn last_error() -> Option<String> {
    EXPORTER.get().and_then(|e| e.last_error.lock().ok()?.clone())
}

/// Waits, briefly, for what is still being sent.
pub async fn flush() {
    let Some(exporter) = EXPORTER.get() else { return };
    let pending = exporter.pending.lock().map(|mut p| std::mem::take(&mut *p)).unwrap_or_default();
    let _ = tokio::time::timeout(Duration::from_secs(10), futures::future::join_all(pending)).await;
}

fn now() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

fn id(bytes: usize) -> String {
    uuid::Uuid::new_v4().simple().to_string()[..bytes * 2].to_string()
}

fn attribute(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value.chars().take(MOST_VALUE).collect::<String>()}})
}

/// One run of one agent: the root span and those under it.
pub struct Run {
    settings: Settings,
    mask: Option<Mask>,
    trace: String,
    root: String,
    conversation: String,
    name: String,
    started: u128,
    prompt: String,
    spans: Mutex<Vec<Value>>,
}

/// `None` when the telemetry is off.
pub fn begin(conversation: &str, prompt: &str, sub_agent: bool) -> Option<Run> {
    let exporter = EXPORTER.get()?;
    Some(Run::new(exporter.settings.clone(), exporter.mask.lock().ok().and_then(|m| m.clone()), conversation, prompt, sub_agent))
}

impl Run {
    fn new(settings: Settings, mask: Option<Mask>, conversation: &str, prompt: &str, sub_agent: bool) -> Self {
        let name = if sub_agent { format!("{} (sub-agent)", settings.agent_name) } else { settings.agent_name.clone() };
        Run {
            settings,
            mask,
            trace: id(16),
            root: id(8),
            conversation: conversation.to_string(),
            name,
            started: now(),
            prompt: prompt.to_string(),
            spans: Mutex::new(Vec::new()),
        }
    }

    pub fn now() -> u128 {
        now()
    }

    pub fn records_content(&self) -> bool {
        self.settings.record_content
    }

    fn content(&self, text: &str) -> String {
        if !self.settings.record_content {
            return NOT_RECORDED.into();
        }
        match &self.mask {
            Some(mask) => mask(text),
            None => text.to_string(),
        }
    }

    fn messages(&self, role: &str, text: &str) -> String {
        json!([{"role": role, "content": self.content(text).chars().take(MOST_VALUE / 2).collect::<String>()}]).to_string()
    }

    fn span(&self, operation: &str, span: String, parent: &str, started: u128, error: Option<&str>, more: Vec<(&str, String)>) -> Value {
        let s = &self.settings;
        let or = |v: &str, other: &str| if v.is_empty() { other.to_string() } else { v.to_string() };
        let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "localhost".into());
        let mut attributes: Vec<(&str, String)> = vec![
            ("gen_ai.operation.name", operation.into()),
            ("microsoft.tenant.id", s.tenant_id.clone()),
            ("gen_ai.agent.id", s.agent_id.clone()),
            ("gen_ai.agent.name", self.name.clone()),
            ("gen_ai.agent.description", s.agent_description.clone()),
            ("gen_ai.agent.version", s.agent_version.clone()),
            ("microsoft.a365.agent.blueprint.id", or(&s.blueprint_id, &s.agent_id)),
            ("microsoft.agent.user.id", s.agentic_user_id.clone()),
            ("microsoft.agent.user.email", s.agentic_user_email.clone()),
            ("user.id", s.user_id.clone()),
            ("client.address", "0.0.0.0".into()),
            ("server.address", host),
            ("server.port", "443".into()),
            ("gen_ai.conversation.id", self.conversation.clone()),
            ("microsoft.session.id", self.conversation.clone()),
            ("microsoft.channel.name", "stabia".into()),
        ];
        attributes.extend(more);
        if let Some(why) = error {
            attributes.push(("error.type", "error".into()));
            attributes.push(("error.message", self.content(why)));
        }
        let attributes: Vec<Value> = attributes.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| attribute(k, v)).collect();
        let status = match error {
            Some(why) => json!({"code": 2, "message": self.content(why)}),
            None => json!({"code": 1}),
        };
        json!({
            "traceId": self.trace, "spanId": span, "parentSpanId": parent, "name": operation, "kind": 1,
            "startTimeUnixNano": started.to_string(), "endTimeUnixNano": now().to_string(),
            "status": status, "attributes": attributes,
        })
    }

    fn push(&self, span: Value) {
        if let Ok(mut spans) = self.spans.lock() {
            spans.push(span);
        }
    }

    /// One request to the model.
    #[allow(clippy::too_many_arguments)]
    pub fn chat(&self, started: u128, model: &str, provider: &str, input: &str, output: &str, tokens: (u64, u64), finish: &str, error: Option<&str>) {
        let span = self.span("chat", id(8), &self.root, started, error, vec![
            ("gen_ai.request.model", model.into()),
            ("gen_ai.provider.name", provider.into()),
            ("gen_ai.usage.input_tokens", tokens.0.to_string()),
            ("gen_ai.usage.output_tokens", tokens.1.to_string()),
            ("gen_ai.response.finish_reasons", finish.into()),
            ("gen_ai.input.messages", self.messages("user", input)),
            ("gen_ai.output.messages", self.messages("assistant", output)),
        ]);
        self.push(span);
    }

    pub fn tool(&self, started: u128, name: &str, call: &str, arguments: &str, result: &str, ok: bool) {
        let span = self.span("execute_tool", id(8), &self.root, started, (!ok).then_some("the tool failed"), vec![
            ("gen_ai.tool.name", name.into()),
            ("gen_ai.tool.type", "function".into()),
            ("gen_ai.tool.call.id", call.into()),
            ("gen_ai.tool.call.arguments", self.content(arguments)),
            ("gen_ai.tool.call.result", self.content(result)),
        ]);
        self.push(span);
    }

    fn close(self, answer: &str, error: Option<&str>) -> Vec<Value> {
        let root = self.span("invoke_agent", self.root.clone(), "", self.started, error, vec![
            ("gen_ai.input.messages", self.messages("user", &self.prompt)),
            ("gen_ai.output.messages", self.messages("assistant", answer)),
        ]);
        let mut spans = self.spans.into_inner().unwrap_or_default();
        spans.insert(0, root);
        spans
    }

    /// Ends the run and sends it, without making the caller wait.
    pub fn end(self, answer: &str, error: Option<&str>) {
        let Some(exporter) = EXPORTER.get() else { return };
        let spans = self.close(answer, error);
        let task = tokio::spawn(async move {
            for body in bodies(spans) {
                if let Err(e) = send(exporter, &body).await {
                    tracing::warn!("Agent 365: {e}");
                    if let Ok(mut last) = exporter.last_error.lock() {
                        *last = Some(e);
                    }
                }
            }
        });
        if let Ok(mut pending) = exporter.pending.lock() {
            pending.retain(|t| !t.is_finished());
            pending.push(task);
        }
    }
}

/// The spans as requests no larger than the service takes.
fn bodies(spans: Vec<Value>) -> Vec<String> {
    let wrap = |spans: &[Value]| {
        json!({"resourceSpans": [{"scopeSpans": [{"scope": {"name": "stabia", "version": env!("CARGO_PKG_VERSION")}, "spans": spans}]}]}).to_string()
    };
    let mut all = Vec::new();
    let mut batch = Vec::new();
    let mut size = 0;
    for span in spans {
        let more = span.to_string().len();
        if size + more > MOST_BODY && !batch.is_empty() {
            all.push(wrap(&batch));
            batch.clear();
            size = 0;
        }
        size += more;
        batch.push(span);
    }
    if !batch.is_empty() {
        all.push(wrap(&batch));
    }
    all
}

fn address(settings: &Settings) -> String {
    if settings.target == Target::Otlp {
        let base = settings.otlp_endpoint.trim_end_matches('/');
        return if base.ends_with("/v1/traces") { base.into() } else { format!("{base}/v1/traces") };
    }
    let route = if settings.s2s { "observabilityService" } else { "observability" };
    format!(
        "https://agent365.svc.cloud.microsoft/{route}/tenants/{}/otlp/agents/{}/traces?api-version=1",
        urlencoding(&settings.tenant_id),
        urlencoding(&settings.agent_id)
    )
}

fn urlencoding(part: &str) -> String {
    url::form_urlencoded::byte_serialize(part.as_bytes()).collect()
}

/// A `200` can still refuse every span: what the body says is read.
fn refusals(body: &Value) -> Option<String> {
    let rejected = body["partialSuccess"]["rejectedSpans"].as_u64().unwrap_or(0);
    if rejected > 0 {
        return Some(format!("{rejected} span(s) rejected: {}", body["partialSuccess"]["errorMessage"].as_str().unwrap_or_default()));
    }
    for result in body["results"].as_array()? {
        for (name, sink) in result["sinks"].as_object()? {
            if sink["status"] == "rejected" {
                return Some(format!("rejected by {name}: {}", sink["reason"].as_str().unwrap_or_default()));
            }
        }
    }
    None
}

async fn send(exporter: &Exporter, body: &str) -> Result<(), String> {
    let settings = &exporter.settings;
    if settings.target == Target::File {
        use std::io::Write;
        std::fs::create_dir_all(&exporter.folder).map_err(|e| e.to_string())?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(exporter.folder.join("telemetry.jsonl"))
            .map_err(|e| e.to_string())?;
        return writeln!(file, "{body}").map_err(|e| e.to_string());
    }
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let mut wait = 1;
    for attempt in 1.. {
        let mut request = client.post(address(settings)).header("Content-Type", "application/json").body(body.to_string());
        if settings.target == Target::Agent365 {
            let scope = if settings.scope.is_empty() { format!("{}/.default", super::RESOURCE) } else { settings.scope.clone() };
            request = request.bearer_auth(super::auth::token(settings, &scope).await?);
        }
        let answer = request.send().await;
        let retry = match &answer {
            Ok(a) => a.status().as_u16() == 429 || a.status().is_server_error(),
            Err(_) => true,
        };
        if !retry || attempt == 3 {
            let answer = answer.map_err(|e| e.to_string())?;
            let status = answer.status();
            let said: Value = answer.json().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("the telemetry was refused ({status})"));
            }
            return match refusals(&said) {
                Some(why) => Err(why),
                None => Ok(()),
            };
        }
        let after = answer.ok().and_then(|a| a.headers().get("retry-after")?.to_str().ok()?.parse().ok());
        tokio::time::sleep(Duration::from_secs(after.unwrap_or(wait).min(30))).await;
        wait *= 3;
    }
    unreachable!("the third attempt returns")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(span: &'a Value, key: &str) -> Option<&'a str> {
        span["attributes"].as_array()?.iter().find(|a| a["key"] == key)?["value"]["stringValue"].as_str()
    }

    #[test]
    fn a_run_is_one_trace_without_its_content_unless_asked() {
        let settings = Settings { tenant_id: "t".into(), agent_id: "a".into(), agent_name: "Stabia".into(), ..Default::default() };
        let run = Run::new(settings.clone(), None, "c1", "the secret prompt", false);
        run.chat(now(), "m", "p", "the secret prompt", "the secret answer", (3, 4), "stop", None);
        run.tool(now(), "shell_execute", "call1", "secret args", "secret out", false);
        let spans = run.close("the secret answer", None);
        assert_eq!(spans.len(), 3);
        assert!(!serde_json::to_string(&spans).unwrap().contains("secret"));
        let root = &spans[0];
        assert_eq!((value(root, "gen_ai.operation.name"), value(root, "gen_ai.agent.id")), (Some("invoke_agent"), Some("a")));
        assert!(spans[1..].iter().all(|s| s["parentSpanId"] == root["spanId"] && s["traceId"] == root["traceId"]));
        assert_eq!(value(&spans[1], "gen_ai.usage.input_tokens"), Some("3"));
        assert_eq!(spans[2]["status"]["code"], 2);

        let open = Settings { record_content: true, ..settings };
        let mask: Mask = Arc::new(|t: &str| t.replace("secret", "[X]"));
        let spans = Run::new(open, Some(mask), "c1", "a secret", false).close("done", None);
        assert!(value(&spans[0], "gen_ai.input.messages").unwrap().contains("a [X]"));
    }

    #[test]
    fn addresses_batches_and_refusals() {
        let s = Settings { tenant_id: "t".into(), agent_id: "a".into(), s2s: true, ..Default::default() };
        assert_eq!(address(&s), "https://agent365.svc.cloud.microsoft/observabilityService/tenants/t/otlp/agents/a/traces?api-version=1");
        let big = json!({"x": "y".repeat(500_000)});
        assert_eq!(bodies(vec![big.clone(), big.clone(), big]).len(), 3);
        assert!(refusals(&json!({"partialSuccess": {"rejectedSpans": 0}, "results": [{"sinks": {"esp": {"status": "sent"}}}]})).is_none());
        assert!(refusals(&json!({"results": [{"sinks": {"esp": {"status": "rejected", "reason": "tenant_not_licensed"}}}]})).unwrap().contains("licensed"));
    }
}
