//! What a refusal means and what a provider says about its limits.

use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::header::HeaderMap;
use serde_json::Value;

use crate::llm::ProviderError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    Upstream,
    Credential,
    Model,
    Request,
    Network,
}

#[derive(Debug, Clone)]
pub struct Failure {
    pub status: u16,
    pub message: String,
    pub retry_after: Option<Duration>,
    pub rejection: Rejection,
    /// The daily or monthly allowance is used up.
    pub exhausted: bool,
}

impl Failure {
    pub fn from_error(error: &ProviderError) -> Self {
        let mut failure = Self {
            status: error.status().unwrap_or(0),
            message: error.to_string(),
            retry_after: None,
            rejection: Rejection::Upstream,
            exhausted: false,
        };
        match error {
            ProviderError::Api { status, message, retry_after, .. } => {
                failure.rejection = match status {
                    401 | 403 => Rejection::Credential,
                    404 => Rejection::Model,
                    400 | 413 | 422 => Rejection::Request,
                    _ => Rejection::Upstream,
                };
                failure.retry_after = retry_after
                    .and_then(|s| Duration::try_seconds(s.min(86_400) as i64))
                    .or_else(|| retry_from_body(message));
                failure.exhausted = allowance_exhausted(*status, message);
            }
            ProviderError::ContextExceeded(_) => failure.rejection = Rejection::Request,
            ProviderError::Network(_) => failure.rejection = Rejection::Network,
            ProviderError::InvalidResponse(message) => {
                failure.retry_after = retry_from_body(message);
                failure.exhausted = allowance_exhausted(0, message);
            }
            _ => {}
        }
        failure
    }

    /// Worth another try on the same route.
    pub fn is_transient(&self) -> bool {
        !self.exhausted
            && (self.rejection == Rejection::Network
                || (self.rejection == Rejection::Upstream
                    && matches!(self.status, 408 | 425 | 500 | 502 | 503 | 504)))
    }

    pub fn explain(&self) -> String {
        match self.rejection {
            Rejection::Credential => "the provider refused the key (wrong, expired or revoked)".into(),
            Rejection::Model => "the model is no longer offered by the provider".into(),
            Rejection::Request => "the provider rejected the request".into(),
            Rejection::Network => "no answer from the provider (network)".into(),
            _ if self.exhausted && is_monthly(&self.message) => "free allowance used up (monthly quota or credits)".into(),
            _ if self.exhausted => "free allowance used up (daily quota or credits)".into(),
            _ if self.status == 429 => "too many requests: rate limit reached".into(),
            _ if self.status >= 500 => format!("the provider had a server error ({})", self.status),
            _ if self.status > 0 => format!("the provider failed ({})", self.status),
            _ => "the provider failed".into(),
        }
    }
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("a constant pattern")
}

static PROSE: Lazy<Regex> = Lazy::new(|| {
    pattern(r"(?i)(?:try again|retry)\s+(?:in|after)\s+(\d+(?:\.\d+)?\s*[a-z]+(?:\s*\d+(?:\.\d+)?\s*[a-z]+)*)")
});
static PART: Lazy<Regex> = Lazy::new(|| pattern(r"(?i)(\d+(?:\.\d+)?)\s*([a-z]+)"));
static QUOTA: Lazy<Regex> = Lazy::new(|| {
    pattern(r"(?i)per day|daily|per month|monthly|allowance|quota (has been )?(exceeded|exhausted|reached)|exceeded your (current )?quota|insufficient (quota|credits?|balance)|out of credits|credits? (are |have been )?(exhausted|used)")
});
static MONTH: Lazy<Regex> =
    Lazy::new(|| pattern(r"(?i)per month|monthly|this month|month(ly)? (quota|limit|credits?)|credits?.{0,20}month"));

fn millis(ms: f64) -> Option<Duration> {
    (ms.is_finite() && ms >= 0.0).then(|| Duration::milliseconds(ms.min(86_400_000.0) as i64))
}

/// `30s`, `1m30s`, `2 minutes`.
fn spoken_duration(text: &str) -> Option<Duration> {
    let mut total = None;
    for part in PART.captures_iter(text) {
        let unit = match part[2].to_lowercase().as_str() {
            "ms" => 1.0,
            "s" | "sec" | "secs" | "second" | "seconds" => 1000.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60_000.0,
            "h" | "hour" | "hours" => 3_600_000.0,
            _ => break,
        };
        *total.get_or_insert(0.0) += part[1].parse::<f64>().unwrap_or(0.0) * unit;
    }
    total.and_then(millis)
}

/// A `Retry-After` or reset header: seconds, a date, or a spoken duration.
pub fn retry_from_header(value: &str) -> Option<Duration> {
    let value = value.trim();
    if !value.is_empty() && value.chars().all(|c| c.is_ascii_digit()) {
        return millis(value.parse::<f64>().ok()? * 1000.0);
    }
    let date = DateTime::parse_from_rfc2822(value).or_else(|_| DateTime::parse_from_rfc3339(value));
    match date {
        Ok(when) => millis((when.with_timezone(&Utc) - Utc::now()).num_milliseconds().max(0) as f64),
        Err(_) => spoken_duration(value),
    }
}

fn walk(node: &Value, depth: u8) -> Option<Duration> {
    if depth > 6 {
        return None;
    }
    match node {
        Value::Array(items) => items.iter().find_map(|i| walk(i, depth + 1)),
        Value::Object(map) => map.iter().find_map(|(key, value)| {
            let key = key.replace(['_', '-'], "").to_lowercase();
            if matches!(key.as_str(), "retrydelay" | "retryafter" | "retryafterseconds") {
                let seconds = value.as_f64().or_else(|| value.as_str()?.trim().trim_end_matches('s').parse().ok());
                if let Some(s) = seconds {
                    return millis(s * 1000.0);
                }
            }
            walk(value, depth + 1)
        }),
        _ => None,
    }
}

pub fn retry_from_body(body: &str) -> Option<Duration> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| walk(&v, 0))
        .or_else(|| spoken_duration(&PROSE.captures(body)?[1]))
}

pub fn allowance_exhausted(status: u16, body: &str) -> bool {
    status == 402 || QUOTA.is_match(body)
}

pub fn is_monthly(body: &str) -> bool {
    MONTH.is_match(body)
}

/// When an exhausted allowance comes back: as stated, else next midnight or month (UTC).
pub fn allowance_reset(now: DateTime<Utc>, stated: Option<Duration>, body: &str) -> DateTime<Utc> {
    if let Some(d) = stated.filter(|d| *d > Duration::zero()) {
        return now + d;
    }
    let today = now.date_naive();
    let next = if is_monthly(body) {
        let (year, month) = match today.month() {
            12 => (today.year() + 1, 1),
            m => (today.year(), m + 1),
        };
        NaiveDate::from_ymd_opt(year, month, 1)
    } else {
        today.succ_opt()
    };
    next.and_then(|d| d.and_hms_opt(0, 0, 0))
        .map_or(now + Duration::days(1), |d| d.and_utc())
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LimitSnapshot {
    pub remaining_requests: Option<u64>,
    pub remaining_tokens: Option<u64>,
    pub reset_requests: Option<Duration>,
    pub reset_tokens: Option<Duration>,
}

impl LimitSnapshot {
    pub fn from_headers(headers: &HeaderMap) -> Option<Self> {
        let get = |names: &[&str]| names.iter().find_map(|n| headers.get(*n)?.to_str().ok());
        let snapshot = Self {
            remaining_requests: get(&["x-ratelimit-remaining-requests", "ratelimit-remaining", "x-ratelimit-remaining"])
                .and_then(|v| v.trim().parse().ok()),
            remaining_tokens: get(&["x-ratelimit-remaining-tokens", "x-ratelimit-remaining-tokens-minute"])
                .and_then(|v| v.trim().parse().ok()),
            reset_requests: get(&["x-ratelimit-reset-requests", "ratelimit-reset", "x-ratelimit-reset"])
                .and_then(retry_from_header),
            reset_tokens: get(&["x-ratelimit-reset-tokens"]).and_then(retry_from_header),
        };
        (snapshot.remaining_requests.is_some() || snapshot.remaining_tokens.is_some()).then_some(snapshot)
    }
}
