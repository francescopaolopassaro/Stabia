//! Layered memory after CoALA (Sumers et al., "Cognitive Architectures for Language Agents"), as
//! Kodinn's `CognitiveMemory`: working (the task in hand), episodic (finished tasks), semantic
//! (facts) and procedural (how something was done that worked). One JSON line an item, in
//! `~/.stabia/cognition/<project>/`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Working,
    Episodic,
    Semantic,
    Procedural,
}

pub const TIERS: [Tier; 4] = [Tier::Working, Tier::Episodic, Tier::Semantic, Tier::Procedural];

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::Working => "working",
            Tier::Episodic => "episodic",
            Tier::Semantic => "semantic",
            Tier::Procedural => "procedural",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub tier: Tier,
    pub text: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub importance: f64,
    /// Seconds since 1970.
    #[serde(default)]
    pub last_used: i64,
    #[serde(default)]
    pub uses: u32,
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub lessons: Vec<String>,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub wins: u32,
    #[serde(default)]
    pub fails: u32,
}

const STOP: &str = "the a an and or of to in on for with is are was it this that be as at by from how what do does \
    il lo la gli le un una di da con su per che come non si del della dei delle al alla";

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| w.chars().count() > 1 && !STOP.split_whitespace().any(|s| s == *w))
        .map(str::to_string)
        .collect()
}

fn normal(text: &str) -> String {
    words(text).join(" ")
}

fn short(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(most.saturating_sub(1)).collect::<String>())
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// "go on", "continua", "ok": the user carries on with the task in hand.
pub fn is_nudge(prompt: &str) -> bool {
    let p = prompt.trim().to_lowercase();
    if p.is_empty() || p.chars().count() > 80 {
        return false;
    }
    ["ok", "yes", "sì", "si"].contains(&p.as_str())
        || ["continu", "prosegu", "procedi", "riprend", "avanti", "resume", "go on", "keep going", "carry on", "proceed"]
            .iter()
            .any(|w| p.contains(w))
}

pub struct Cognition {
    folder: PathBuf,
    items: Mutex<Vec<Item>>,
}

impl Cognition {
    pub fn open(folder: &Path) -> Self {
        let mut items = Vec::new();
        for tier in TIERS {
            let text = std::fs::read_to_string(folder.join(format!("{}.jsonl", tier.name()))).unwrap_or_default();
            // One damaged line never loses the rest.
            items.extend(text.lines().filter_map(|l| serde_json::from_str::<Item>(l).ok()));
        }
        Self { folder: folder.into(), items: Mutex::new(items) }
    }

    /// The memory of the project at `root`, under `home`.
    pub fn for_project(home: &Path, root: &Path) -> Self {
        let name: String = root.to_string_lossy().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        let skip = name.chars().count().saturating_sub(80);
        Self::open(&home.join("cognition").join(name.chars().skip(skip).collect::<String>()))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Item>> {
        self.items.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, items: &[Item], tier: Tier) {
        let lines: String = items
            .iter()
            .filter(|i| i.tier == tier)
            .filter_map(|i| serde_json::to_string(i).ok())
            .map(|l| l + "\n")
            .collect();
        let file = self.folder.join(format!("{}.jsonl", tier.name()));
        let temporary = file.with_extension("tmp");
        // Memory must never break a turn: a disk that refuses only loses the memory.
        let _ = std::fs::create_dir_all(&self.folder)
            .and_then(|_| std::fs::write(&temporary, lines))
            .and_then(|_| std::fs::rename(&temporary, &file));
    }

    fn item(tier: Tier, text: &str, title: &str, importance: f64) -> Item {
        let id = format!("{}-{}", &tier.name()[..1], &uuid::Uuid::new_v4().simple().to_string()[..10]);
        Item {
            id,
            tier,
            text: text.trim().into(),
            title: title.trim().into(),
            importance: importance.clamp(0.0, 1.0),
            last_used: now(),
            uses: 0,
            success: false,
            lessons: Vec::new(),
            steps: Vec::new(),
            wins: 0,
            fails: 0,
        }
    }

    fn put(&self, item: Item) -> String {
        let mut items = self.lock();
        let (id, tier) = (item.id.clone(), item.tier);
        match items.iter_mut().find(|i| i.id == id) {
            Some(found) => *found = item,
            None => items.push(item),
        }
        self.save(&items, tier);
        id
    }

    /// Working memory has one goal, one plan and one state.
    pub fn set_working(&self, key: &str, text: &str) {
        let mut item = Self::item(Tier::Working, text, key, 1.0);
        item.id = format!("w-{key}");
        self.put(item);
    }

    pub fn working(&self, key: &str) -> Option<String> {
        let id = format!("w-{key}");
        self.lock().iter().find(|i| i.id == id).map(|i| i.text.clone())
    }

    /// A fact. One already known grows in importance instead of being written twice.
    pub fn learn(&self, fact: &str) -> String {
        let wanted = normal(fact);
        let known = self.lock().iter().find(|i| i.tier == Tier::Semantic && normal(&i.text) == wanted).cloned();
        match known {
            Some(mut item) => {
                item.importance = (item.importance + 0.1).min(1.0);
                item.uses += 1;
                item.last_used = now();
                self.put(item)
            }
            None => self.put(Self::item(Tier::Semantic, fact, "", 0.6)),
        }
    }

    pub fn episode(&self, task: &str, success: bool, summary: &str, lessons: Vec<String>, steps: Vec<String>) -> String {
        let mut text = format!("{} → {}: {}", task.trim(), if success { "done" } else { "failed" }, summary.trim());
        if !lessons.is_empty() {
            text.push_str(&format!("\nLearned: {}", lessons.join("; ")));
        }
        let mut item = Self::item(Tier::Episodic, &text, &short(task, 80), if success { 0.5 } else { 0.7 });
        (item.success, item.lessons, item.steps) = (success, lessons, steps);
        self.put(item)
    }

    /// How to do something that worked. The same name is rewritten, keeping its record.
    pub fn procedure(&self, name: &str, when: &str, steps: &[String]) -> String {
        let numbered: Vec<String> = steps.iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)).collect();
        let text = format!("When: {}\n{}", when.trim(), numbered.join("\n"));
        let known = self
            .lock()
            .iter()
            .find(|i| i.tier == Tier::Procedural && i.title.eq_ignore_ascii_case(name.trim()))
            .cloned();
        let item = match known {
            Some(mut item) => {
                item.text = text;
                item.last_used = now();
                item
            }
            None => Self::item(Tier::Procedural, &text, name, 0.6),
        };
        self.put(item)
    }

    /// Says whether a procedure worked when used.
    pub fn reinforce(&self, id: &str, worked: bool) -> Option<f64> {
        let mut item = self.lock().iter().find(|i| i.id == id && i.tier == Tier::Procedural).cloned()?;
        if worked {
            item.wins += 1;
        } else {
            item.fails += 1;
        }
        item.uses += 1;
        item.last_used = now();
        item.importance = (0.4 + 0.5 * f64::from(item.wins) / f64::from((item.wins + item.fails).max(1))).clamp(0.0, 1.0);
        let importance = item.importance;
        self.put(item);
        Some(importance)
    }

    pub fn forget(&self, id: &str) -> bool {
        let mut items = self.lock();
        let Some(tier) = items.iter().find(|i| i.id == id).map(|i| i.tier) else { return false };
        items.retain(|i| i.id != id);
        self.save(&items, tier);
        true
    }

    pub fn all(&self, tier: Tier) -> Vec<Item> {
        self.lock().iter().filter(|i| i.tier == tier).cloned().collect()
    }

    pub fn counts(&self) -> String {
        TIERS.map(|t| format!("{}: {}", t.name(), self.all(t).len())).join(", ")
    }

    /// The most relevant of the long-term memories: rare words weigh more, then importance,
    /// recency and use.
    pub fn recall(&self, query: &str, most: usize) -> Vec<Item> {
        let mut items = self.lock();
        let pool: Vec<HashSet<String>> = items.iter().map(|i| words(&format!("{} {}", i.text, i.title)).into_iter().collect()).collect();
        let mut seen: HashMap<&str, f64> = HashMap::new();
        for document in &pool {
            for word in document {
                *seen.entry(word).or_default() += 1.0;
            }
        }
        let count = items.iter().filter(|i| i.tier != Tier::Working).count() as f64;
        let asked: HashSet<String> = words(query).into_iter().collect();
        let weight = |w: &str| (1.0 + count / seen.get(w).copied().unwrap_or(1.0)).ln();
        let total: f64 = asked.iter().map(|w| weight(w)).sum();
        let mut ranked: Vec<(f64, usize)> = items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.tier != Tier::Working && total > 0.0)
            .filter_map(|(at, item)| {
                let relevance = asked.iter().filter(|w| pool[at].contains(*w)).map(|w| weight(w)).sum::<f64>() / total;
                let age = ((now() - item.last_used).max(0) as f64) / 86_400.0;
                let recency = (-age / if item.tier == Tier::Episodic { 30.0 } else { 180.0 }).exp();
                let useful = (f64::from(item.uses) / 10.0).min(1.0);
                let boost = if item.tier == Tier::Procedural { 1.1 } else { 1.0 };
                let score = relevance * (0.55 + 0.2 * item.importance + 0.15 * recency + 0.1 * useful) * boost;
                (score > 0.05).then_some((score, at))
            })
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        ranked.truncate(most);
        let mut found = Vec::with_capacity(ranked.len());
        for (_, at) in ranked {
            items[at].uses += 1;
            items[at].last_used = now();
            found.push(items[at].clone());
        }
        for tier in [Tier::Episodic, Tier::Semantic, Tier::Procedural] {
            if found.iter().any(|i| i.tier == tier) {
                self.save(&items, tier);
            }
        }
        found
    }

    /// What goes before a prompt: procedures, facts and similar past tasks, within `tokens`.
    pub fn context(&self, query: &str, tokens: usize) -> String {
        let found = self.recall(query, 12);
        let mut out = String::new();
        let budget = tokens * 4;
        let sections = [
            ("Procedures that worked before:", Tier::Procedural, 2),
            ("What you know:", Tier::Semantic, 5),
            ("Similar past tasks:", Tier::Episodic, 3),
        ];
        for (title, tier, most) in sections {
            let mut first = true;
            for item in found.iter().filter(|i| i.tier == tier).take(most) {
                let text = if tier == Tier::Procedural {
                    format!("{} [id {}]\n  {}", item.title, item.id, short(&item.text, 500).replace('\n', "\n  "))
                } else {
                    short(&item.text, 300)
                };
                let line = format!("{}- {text}\n", if first { format!("{title}\n") } else { String::new() });
                if out.len() + line.len() > budget {
                    break;
                }
                out.push_str(&line);
                first = false;
            }
        }
        out.trim_end().to_string()
    }

    /// Lessons seen twice become facts, steps shared by repeated successes become a procedure,
    /// old unused episodes are forgotten. Returns (facts, procedures, forgotten).
    pub fn consolidate(&self) -> (usize, usize, usize) {
        let episodes = self.all(Tier::Episodic);
        let mut lessons: HashMap<String, (usize, &str)> = HashMap::new();
        for lesson in episodes.iter().flat_map(|e| &e.lessons) {
            lessons.entry(normal(lesson)).or_insert((0, lesson)).0 += 1;
        }
        let mut facts = 0;
        for (_, (_, lesson)) in lessons.iter().filter(|(_, (n, _))| *n >= 2) {
            let before = self.all(Tier::Semantic).len();
            self.learn(lesson);
            facts += usize::from(self.all(Tier::Semantic).len() > before);
        }
        let mut alike: HashMap<String, Vec<&Item>> = HashMap::new();
        for episode in episodes.iter().filter(|e| e.success && !e.steps.is_empty()) {
            let key = words(&episode.title).into_iter().filter(|w| w.len() > 3).take(2).collect::<Vec<_>>().join(" ");
            if !key.is_empty() {
                alike.entry(key).or_default().push(episode);
            }
        }
        let mut procedures = 0;
        for (key, group) in alike.into_iter().filter(|(_, g)| g.len() >= 2) {
            let shared: Vec<String> = group[0]
                .steps
                .iter()
                .filter(|s| group.iter().all(|e| e.steps.iter().any(|other| normal(other) == normal(s))))
                .cloned()
                .collect();
            if shared.len() >= 2 {
                let before = self.all(Tier::Procedural).len();
                self.procedure(&short(&group[0].title, 60), &format!("tasks like: {key}"), &shared);
                procedures += usize::from(self.all(Tier::Procedural).len() > before);
            }
        }
        let cutoff = now() - 120 * 86_400;
        let mut items = self.lock();
        let before = items.len();
        items.retain(|i| i.tier != Tier::Episodic || i.last_used >= cutoff || i.importance > 0.5 || i.uses > 0);
        let forgotten = before - items.len();
        if forgotten > 0 {
            self.save(&items, Tier::Episodic);
        }
        (facts, procedures, forgotten)
    }
}

/// The `cognition` tool.
pub(crate) fn call(memory: &Cognition, args: &serde_json::Value) -> Result<String, String> {
    let text = |key: &str| args[key].as_str().unwrap_or_default().trim().to_string();
    let list = |key: &str| -> Vec<String> {
        text(key).split([';', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
    };
    let flag = |key: &str| args[key].as_bool().unwrap_or(args[key].as_str() != Some("false"));
    let need = |key: &str| Some(text(key)).filter(|t| !t.is_empty()).ok_or_else(|| format!("{key} is required"));
    Ok(match text("action").as_str() {
        "recall" => {
            let found = memory.recall(&need("query")?, 8);
            if found.is_empty() {
                "nothing about that".into()
            } else {
                found.iter().map(|i| format!("[{} {}] {}", i.tier.name(), i.id, i.text)).collect::<Vec<_>>().join("\n")
            }
        }
        "remember" => memory.learn(&need("text")?),
        "episode" => memory.episode(&need("task")?, flag("success"), &text("text"), list("lessons"), list("steps")),
        "procedure" => {
            let (name, steps) = (need("name")?, list("steps"));
            if steps.is_empty() {
                return Err("steps is required".into());
            }
            memory.procedure(&name, &text("when"), &steps)
        }
        "reinforce" => {
            let importance = memory.reinforce(&text("id"), flag("worked")).ok_or("no procedure with that id")?;
            format!("importance {importance:.2}")
        }
        "goal" => {
            memory.set_working("goal", &need("text")?);
            "ok".into()
        }
        "plan" => {
            memory.set_working("plan", &list("steps").join("\n"));
            "ok".into()
        }
        "consolidate" => {
            let (facts, procedures, forgotten) = memory.consolidate();
            format!("{facts} facts, {procedures} procedures, {forgotten} old episodes forgotten")
        }
        "forget" if memory.forget(&text("id")) => "ok".into(),
        "forget" => return Err("no memory with that id".into()),
        "status" => memory.counts(),
        _ => return Err("unknown action".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_learned_is_recalled_consolidated_and_kept() {
        let folder = std::env::temp_dir().join(format!("stabia-cognition-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let memory = Cognition::open(&folder);
        let id = memory.learn("The integration tests need Postgres on port 5433");
        assert_eq!(memory.learn("the integration tests need postgres on port 5433!"), id, "the same fact once");
        let steps = vec!["start postgres".to_string(), "run migrations".to_string()];
        for _ in 0..2 {
            memory.episode("release the backend service", true, "shipped", vec!["tag after tests".into()], steps.clone());
        }
        let (facts, procedures, _) = memory.consolidate();
        assert_eq!((facts, procedures), (1, 1));
        let procedure = memory.all(Tier::Procedural)[0].id.clone();
        assert!(memory.reinforce(&procedure, true).unwrap() > 0.8);
        let again = Cognition::open(&folder);
        assert!(again.context("how do I run the integration tests?", 500).contains("5433"));
        assert!(again.context("bake a chocolate cake", 500).is_empty());
        assert!(again.forget(&id) && !again.context("integration tests postgres", 500).contains("5433"));
        assert!(is_nudge("procedi con tutto") && !is_nudge("add a login page"));
        let _ = std::fs::remove_dir_all(folder);
    }
}
