//! Pauses, quotas and what was last used. Times are passed in, so that rules can be tested.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};

use super::catalog::{ModelEntry, ModelLimits};
use super::limits::LimitSnapshot;

/// Share of a daily allowance that is used before the route is left alone.
const DAILY_HEADROOM: f64 = 0.9;
const LADDER_SECS: [i64; 5] = [30, 120, 600, 1800, 3600];
const STICKY_MINUTES: i64 = 10;

pub fn key_pause(key_id: &str) -> String {
    format!("k:{key_id}")
}

pub fn model_pause(key_id: &str, model: &str) -> String {
    format!("m:{key_id}:{model}")
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Used {
    pub rpm: u32,
    pub rpd: u32,
    pub tpm: u64,
    pub tpd: u64,
}

struct Declared {
    requests: Option<u64>,
    tokens: Option<u64>,
    requests_until: DateTime<Utc>,
    tokens_until: DateTime<Utc>,
}

#[derive(Default)]
pub struct RouterState {
    cool: HashMap<String, DateTime<Utc>>,
    fails: HashMap<String, usize>,
    usage: HashMap<(String, String), Vec<(DateTime<Utc>, u64)>>,
    declared: HashMap<(String, String), Declared>,
    anonymous: HashSet<String>,
    problems: HashMap<String, (String, DateTime<Utc>)>,
    network_failures: Vec<DateTime<Utc>>,
    served: Option<(String, String, DateTime<Utc>)>,
    allowance: HashMap<String, Vec<(DateTime<Utc>, String)>>,
}

fn cap(limit: u64) -> u64 {
    ((limit as f64 * DAILY_HEADROOM) as u64).max(1)
}

fn count(entries: &[(DateTime<Utc>, u64)], at: DateTime<Utc>) -> Used {
    let mut used = Used::default();
    for &(time, tokens) in entries {
        let age = at - time;
        if age < Duration::zero() || age > Duration::days(1) {
            continue;
        }
        used.rpd += 1;
        used.tpd += tokens;
        if age <= Duration::minutes(1) {
            used.rpm += 1;
            used.tpm += tokens;
        }
    }
    used
}

fn fits(used: Used, limits: ModelLimits, estimated: u64) -> bool {
    limits.rpm.is_none_or(|l| used.rpm < l)
        && limits.rpd.is_none_or(|l| u64::from(used.rpd) < cap(l.into()))
        && limits.tpm.is_none_or(|l| used.tpm + estimated <= l)
        && limits.tpd.is_none_or(|l| used.tpd + estimated <= cap(l))
}

impl RouterState {
    pub fn cooling_until(&self, id: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.cool.get(id).copied().filter(|u| *u > now)
    }

    /// The later of the key's pause and the model's.
    pub fn route_cooling_until(&self, key_id: &str, model: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.cooling_until(&key_pause(key_id), now)
            .max(self.cooling_until(&model_pause(key_id, model), now))
    }

    pub fn set_cool(&mut self, id: String, until: DateTime<Utc>) {
        self.cool.insert(id, until);
    }

    /// A pause read from another session: only ever lengthens.
    pub fn import_cool(&mut self, id: String, until: DateTime<Utc>) {
        let entry = self.cool.entry(id).or_insert(until);
        *entry = (*entry).max(until);
    }

    /// Pauses for the stated time, else longer at every failure in a row.
    pub fn pause(&mut self, id: String, stated: Option<Duration>, now: DateTime<Utc>) -> DateTime<Utc> {
        let fails = self.fails.entry(id.clone()).or_default();
        let step = Duration::seconds(LADDER_SECS[(*fails).min(LADDER_SECS.len() - 1)]);
        *fails += 1;
        let until = now + stated.unwrap_or(step);
        self.cool.insert(id, until);
        until
    }

    pub fn record_usage(&mut self, key_id: &str, model: &str, tokens: u64, at: DateTime<Utc>) {
        let entries = self.usage.entry((key_id.into(), model.into())).or_default();
        entries.push((at, tokens));
        entries.retain(|&(time, _)| at - time <= Duration::days(1));
    }

    /// Clears the route's pauses; returns the ids that were paused.
    pub fn success(&mut self, key_id: &str, model: &str, tokens: u64, now: DateTime<Utc>) -> Vec<String> {
        self.problems.remove(key_id);
        self.record_usage(key_id, model, tokens, now);
        [key_pause(key_id), model_pause(key_id, model)]
            .into_iter()
            .filter(|id| {
                self.fails.remove(id);
                self.cool.remove(id).is_some()
            })
            .collect()
    }

    /// Forgets everything held against a key; returns the pauses that were removed.
    pub fn reset(&mut self, key_id: &str) -> Vec<String> {
        let (whole, prefix) = (key_pause(key_id), format!("m:{key_id}:"));
        let mine = |id: &String| *id == whole || id.starts_with(&prefix);
        let cleared: Vec<String> = self.cool.keys().filter(|id| mine(id)).cloned().collect();
        self.cool.retain(|id, _| !mine(id));
        self.fails.retain(|id, _| !mine(id));
        self.anonymous.remove(key_id);
        cleared
    }

    pub fn use_anonymous(&mut self, key_id: &str) {
        self.anonymous.insert(key_id.into());
    }

    pub fn is_anonymous(&self, key_id: &str) -> bool {
        self.anonymous.contains(key_id)
    }

    pub fn note_problem(&mut self, key_id: &str, text: String, now: DateTime<Utc>) {
        self.problems.insert(key_id.into(), (text, now));
    }

    pub fn last_problem(&self, key_id: &str) -> Option<&(String, DateTime<Utc>)> {
        self.problems.get(key_id)
    }

    pub fn used(&self, key_id: &str, model: &str, now: DateTime<Utc>) -> Used {
        self.usage
            .get(&(key_id.into(), model.into()))
            .map(|e| count(e, now))
            .unwrap_or_default()
    }

    /// Requests and tokens of the last 24 hours.
    pub fn today(&self, key_id: &str, now: DateTime<Utc>) -> (u32, u64) {
        self.usage
            .iter()
            .filter(|((k, _), _)| k == key_id)
            .map(|(_, e)| count(e, now))
            .fold((0, 0), |(r, t), u| (r + u.rpd, t + u.tpd))
    }

    pub fn daily_fraction(&self, key_id: &str, model: &ModelEntry, now: DateTime<Utc>) -> f64 {
        let used = self.used(key_id, &model.id, now);
        let part = |used: u64, limit: Option<u64>| {
            limit.filter(|l| *l > 0).map_or(0.0, |l| used as f64 / l as f64)
        };
        part(used.rpd.into(), model.limits.rpd.map(u64::from)).max(part(used.tpd, model.limits.tpd))
    }

    pub fn observe(&mut self, key_id: &str, model: &str, limits: LimitSnapshot, now: DateTime<Utc>) {
        self.declared.insert(
            (key_id.into(), model.into()),
            Declared {
                requests: limits.remaining_requests,
                tokens: limits.remaining_tokens,
                requests_until: now + limits.reset_requests.unwrap_or(Duration::minutes(1)),
                tokens_until: now + limits.reset_tokens.unwrap_or(Duration::minutes(1)),
            },
        );
    }

    /// How long the provider's own headers say there is no room.
    pub fn declared_block(&self, key_id: &str, model: &str, estimated: u64, now: DateTime<Utc>) -> Option<Duration> {
        let d = self.declared.get(&(key_id.into(), model.into()))?;
        let requests = (d.requests == Some(0) && d.requests_until > now).then(|| d.requests_until - now);
        let tokens = (d.tokens.is_some_and(|t| t < estimated) && d.tokens_until > now)
            .then(|| d.tokens_until - now);
        requests.max(tokens)
    }

    pub fn has_room(&self, key_id: &str, model: &ModelEntry, estimated: u64, now: DateTime<Utc>) -> bool {
        self.declared_block(key_id, &model.id, estimated, now).is_none()
            && fits(self.used(key_id, &model.id, now), model.limits, estimated)
    }

    /// When the route will have room again; `None` if it has it now or never will.
    pub fn wait_for_room(&self, key_id: &str, model: &ModelEntry, estimated: u64, now: DateTime<Utc>) -> Option<Duration> {
        let declared = self.declared_block(key_id, &model.id, estimated, now);
        let Some(entries) = self.usage.get(&(key_id.into(), model.id.clone())) else {
            return declared;
        };
        if fits(count(entries, now), model.limits, estimated) {
            return declared;
        }
        let mut instants: Vec<DateTime<Utc>> = entries
            .iter()
            .flat_map(|&(t, _)| [t + Duration::minutes(1), t + Duration::days(1)])
            .filter(|t| *t > now)
            .collect();
        instants.sort();
        instants
            .into_iter()
            // Just past the instant, when the entry has left the window.
            .map(|t| t + Duration::milliseconds(1))
            .find(|&t| fits(count(entries, t), model.limits, estimated))
            .map(|t| (t - now).max(declared.unwrap_or_else(Duration::zero)))
    }

    pub fn note_network_failure(&mut self, now: DateTime<Utc>) {
        self.network_failures.push(now);
    }

    pub fn recent_network_failures(&mut self, now: DateTime<Utc>) -> usize {
        self.network_failures.retain(|t| now - *t <= Duration::seconds(30));
        self.network_failures.len()
    }

    pub fn clear_network_failures(&mut self) {
        self.network_failures.clear();
    }

    pub fn served(&mut self, key_id: &str, provider: &str, now: DateTime<Utc>) {
        self.served = Some((key_id.into(), provider.into(), now));
    }

    pub fn recently_served(&self, now: DateTime<Utc>) -> (Option<&str>, Option<&str>) {
        match &self.served {
            Some((k, p, at)) if now - *at <= Duration::minutes(STICKY_MINUTES) => (Some(k), Some(p)),
            _ => (None, None),
        }
    }

    /// Counts the distinct models of a key that ran out of allowance in the last ten minutes.
    pub fn note_allowance(&mut self, key_id: &str, model: &str, now: DateTime<Utc>) -> usize {
        let list = self.allowance.entry(key_id.into()).or_default();
        list.retain(|(at, _)| now - *at <= Duration::minutes(10));
        if !list.iter().any(|(_, m)| m == model) {
            list.push((now, model.into()));
        }
        list.len()
    }
}
