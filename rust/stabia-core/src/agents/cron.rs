//! Prompts scheduled for later, for the life of the session, and the five-field cron they use.

use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Datelike, Duration, Local, Timelike};
use serde_json::Value;

/// A repeating job is dropped after this long.
const EXPIRY_DAYS: i64 = 7;
const MOST: usize = 30;

struct Entry {
    id: usize,
    schedule: String,
    prompt: String,
    recurring: bool,
    created: DateTime<Local>,
    /// The minute it last fired in, as minutes since the epoch.
    fired: i64,
}

#[derive(Clone, Default)]
pub struct Cron(Arc<Mutex<Vec<Entry>>>);

/// Whether one field (`*`, `5`, `1-4`, `*/10`, `1,3`) holds `value`; `None` when it is not valid.
fn field(text: &str, min: u32, max: u32, value: u32) -> Option<bool> {
    let mut hit = false;
    for part in text.split(',') {
        let (body, step) = match part.split_once('/') {
            Some((body, step)) => (body, Some(step.parse::<u32>().ok().filter(|s| *s > 0)?)),
            None => (part, None),
        };
        let (low, high) = if body == "*" {
            (min, max)
        } else if let Some((a, b)) = body.split_once('-') {
            (a.parse().ok()?, b.parse().ok()?)
        } else {
            let low = body.parse().ok()?;
            (low, if step.is_some() { max } else { low })
        };
        if low < min || high > max || low > high {
            return None;
        }
        hit |= value >= low && value <= high && (value - low) % step.unwrap_or(1) == 0;
    }
    Some(hit)
}

/// `minute hour day-of-month month day-of-week`, in local time; 0 and 7 are Sunday.
pub fn matches(schedule: &str, at: DateTime<Local>) -> Option<bool> {
    let f: Vec<&str> = schedule.split_whitespace().collect();
    let [minute, hour, day, month, week] = f.as_slice() else { return None };
    let sunday = at.weekday().num_days_from_sunday();
    let dom = field(day, 1, 31, at.day())?;
    let dow = field(week, 0, 7, sunday)? | (sunday == 0 && field(week, 0, 7, 7)?);
    // As in cron: when both day fields are restricted, either one is enough.
    let date = match (*day == "*", *week == "*") {
        (true, true) => true,
        (true, false) => dow,
        (false, true) => dom,
        (false, false) => dom || dow,
    };
    Some(field(minute, 0, 59, at.minute())? & field(hour, 0, 23, at.hour())? & field(month, 1, 12, at.month())? & date)
}

impl Cron {
    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn add(&self, schedule: &str, prompt: &str, recurring: bool) -> Result<usize, String> {
        if matches(schedule, Local::now()).is_none() {
            return Err("a schedule has five fields: minute hour day-of-month month day-of-week, e.g. */5 * * * *".into());
        }
        if prompt.trim().is_empty() {
            return Err("give the prompt to send".into());
        }
        let mut all = self.lock();
        if all.len() >= MOST {
            return Err(format!("{MOST} prompts are already scheduled"));
        }
        let id = all.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        all.push(Entry { id, schedule: schedule.into(), prompt: prompt.trim().into(), recurring, created: Local::now(), fired: 0 });
        Ok(id)
    }

    pub fn remove(&self, id: usize) -> bool {
        let mut all = self.lock();
        let before = all.len();
        all.retain(|e| e.id != id);
        all.len() != before
    }

    pub fn list(&self) -> String {
        let all = self.lock();
        if all.is_empty() {
            return "no scheduled prompts".into();
        }
        all.iter()
            .map(|e| format!("{} · {} · {} · {}", e.id, e.schedule, if e.recurring { "repeating" } else { "once" }, e.prompt))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The prompts due at `now`, each at most once a minute.
    pub fn due(&self, now: DateTime<Local>) -> Vec<String> {
        let minute = now.timestamp().div_euclid(60);
        let mut all = self.lock();
        all.retain(|e| !e.recurring || now - e.created < Duration::days(EXPIRY_DAYS));
        let mut due = Vec::new();
        all.retain_mut(|e| {
            if e.fired == minute || matches(&e.schedule, now) != Some(true) {
                return true;
            }
            e.fired = minute;
            due.push(e.prompt.clone());
            e.recurring
        });
        due
    }

    pub(crate) fn call(&self, tool: &str, args: &Value) -> Result<String, String> {
        match tool {
            "cron_create" => {
                let recurring = !matches!(args["recurring"].to_string().trim_matches('"'), "false" | "no" | "0" | "once");
                let text = |k: &str| args[k].as_str().unwrap_or_default();
                self.add(text("schedule"), text("prompt"), recurring).map(|id| format!("scheduled as {id}"))
            }
            "cron_delete" => {
                let id = args["id"].to_string().trim_matches('"').parse().map_err(|_| "give id")?;
                if self.remove(id) { Ok(format!("deleted {id}")) } else { Err(format!("no scheduled prompt {id}")) }
            }
            _ => Ok(self.list()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn schedules_match_and_fire_once_a_minute() {
        // A Tuesday.
        let at = Local.with_ymd_and_hms(2026, 12, 22, 9, 30, 0).unwrap();
        assert_eq!(matches("*/10 9 * * 1-5", at), Some(true));
        assert_eq!(matches("30 9 * * 0", at), Some(false));
        assert_eq!(matches("30 9 22 * 0", at), Some(true));
        assert_eq!(matches("61 * * * *", at), None);
        let cron = Cron::default();
        cron.add("30 9 * * *", "once", false).unwrap();
        cron.add("* * * * *", "again", true).unwrap();
        assert_eq!(cron.due(at), ["once", "again"]);
        assert!(cron.due(at).is_empty());
        assert_eq!(cron.due(at + Duration::minutes(1)), ["again"]);
    }
}
