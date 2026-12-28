//! What has been used, kept across sessions in `~/.stabia/usage.jsonl`: one line a model reply or
//! a tool call. `/stats` reads it.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use chrono::{DateTime, Duration, Local};
use serde::{Deserialize, Serialize};
use stabia_core::llm::Pace;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Record {
    /// Seconds since 1970.
    pub at: i64,
    pub folder: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub failed: bool,
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(skip_serializing_if = "untimed")]
    pub pace: Pace,
}

fn untimed(pace: &Pace) -> bool {
    pace.per_second().is_none()
}

pub(crate) fn add(file: &Path, mut record: Record) {
    record.at = Local::now().timestamp();
    let Ok(line) = serde_json::to_string(&record) else {
        return;
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(f, "{line}");
    }
}

fn read(file: &Path) -> Vec<Record> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[derive(Default)]
struct Sum {
    replies: u64,
    input: u64,
    output: u64,
    cached: u64,
    cost: f64,
    pace: Pace,
}

impl Sum {
    fn add(&mut self, r: &Record) {
        self.replies += 1;
        self.input += r.input;
        self.output += r.output;
        self.cached += r.cached;
        self.cost += r.cost.unwrap_or(0.0);
        self.pace.add(r.pace);
    }

    fn line(&self) -> String {
        let cost = if self.cost > 0.0 { format!(" · ${:.4}", self.cost) } else { String::new() };
        let speed = self.pace.per_second().map_or_else(String::new, |v| format!(" · {v:.0} tok/s"));
        format!("{} replies · {} in ({} cached) · {} out{speed}{cost}", self.replies, self.input, self.cached, self.output)
    }
}

/// The report of the last `days`, or of everything.
pub(crate) fn report(file: &Path, days: Option<i64>) -> String {
    let now = Local::now();
    let since = days.map(|d| (now - Duration::days(d)).timestamp());
    let records: Vec<Record> = read(file).into_iter().filter(|r| since.is_none_or(|s| r.at >= s)).collect();
    let window = days.map_or("all time".to_string(), |d| format!("last {d} days"));
    if records.is_empty() {
        return format!("No usage recorded ({window}).");
    }
    let mut total = Sum::default();
    let (mut models, mut folders) = (BTreeMap::<String, Sum>::new(), BTreeMap::<String, Sum>::new());
    let mut tools: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut by_day: BTreeMap<String, u64> = BTreeMap::new();
    for r in &records {
        match &r.tool {
            Some(tool) => {
                let count = tools.entry(tool.clone()).or_default();
                count.0 += 1;
                count.1 += u64::from(r.failed);
            }
            None => {
                total.add(r);
                models.entry(r.model.clone()).or_default().add(r);
                folders.entry(r.folder.clone()).or_default().add(r);
                if let Some(day) = DateTime::from_timestamp(r.at, 0) {
                    *by_day.entry(day.with_timezone(&Local).format("%Y-%m-%d").to_string()).or_default() +=
                        r.input + r.output;
                }
            }
        }
    }
    let mut out = format!("Usage, {window}\n  {}\n", total.line());
    // At most thirty columns, one a day.
    let shown = days.unwrap_or(30).clamp(1, 30);
    let values: Vec<u64> = (0..shown)
        .rev()
        .map(|back| by_day.get(&(now - Duration::days(back)).format("%Y-%m-%d").to_string()).copied().unwrap_or(0))
        .collect();
    let top = values.iter().copied().max().unwrap_or(0).max(1);
    let bars: String = values
        .iter()
        .map(|v| if *v == 0 { '·' } else { ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][((v * 7) / top) as usize] })
        .collect();
    out.push_str(&format!("  per day  {bars}\n"));
    for (name, group) in [("Models", &models), ("Projects", &folders)] {
        out.push_str(&format!("\n{name}\n"));
        let mut rows: Vec<_> = group.iter().collect();
        rows.sort_by_key(|(_, s)| std::cmp::Reverse(s.input + s.output));
        for (key, sum) in rows.into_iter().take(8) {
            out.push_str(&format!("  {key}\n    {}\n", sum.line()));
        }
    }
    if !tools.is_empty() {
        out.push_str("\nTools\n");
        let mut rows: Vec<_> = tools.iter().collect();
        rows.sort_by_key(|(_, c)| std::cmp::Reverse(c.0));
        for (tool, (calls, failed)) in rows.into_iter().take(12) {
            out.push_str(&format!("  {tool:<16} {calls} calls, {failed} failed\n"));
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_recorded_is_added_up_in_its_window() {
        let file = std::env::temp_dir().join(format!("stabia-usage-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&file);
        assert!(report(&file, Some(7)).starts_with("No usage"));
        let pace = Pace { tokens: 19, ms: 500 };
        add(&file, Record { model: "m".into(), folder: "f".into(), input: 100, output: 20, pace, ..Default::default() });
        add(&file, Record { tool: Some("file_read".into()), failed: true, ..Default::default() });
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b"{\"at\": 1000, \"model\": \"old\", \"input\": 7}\nnot json\n")
            .unwrap();
        let week = report(&file, Some(7));
        assert!(week.contains("1 replies · 100 in (0 cached) · 20 out · 38 tok/s"), "{week}");
        assert!(week.contains("file_read") && week.contains("1 failed") && !week.contains("old"));
        assert!(report(&file, None).contains("2 replies · 107 in"));
        let _ = std::fs::remove_file(file);
    }
}
