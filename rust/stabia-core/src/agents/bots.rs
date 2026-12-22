//! Bots, after Kodinn CLI's `/bots`: ready-made workers with their own instructions, work folder
//! and memory. One is run, several work on the same task (swarm), or each takes a section of a
//! document (split).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The requests a bot remembers.
const REMEMBERED: usize = 20;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Bot {
    pub handle: String,
    pub name: String,
    pub purpose: String,
    pub instructions: String,
    pub cron: String,
    pub job: String,
    /// The last requests it was given, oldest first.
    pub recent: Vec<String>,
}

pub struct Template {
    pub id: &'static str,
    pub name: &'static str,
    pub purpose: &'static str,
    pub instructions: &'static str,
    pub job: &'static str,
    pub cron: &'static str,
}

pub const TEMPLATES: &[Template] = &[
    Template { id: "blank", name: "Bot", purpose: "A general assistant that gets work done.", instructions: "Carry out what is asked, completely, using the tools. Report briefly what you did and where the files are.", job: "", cron: "" },
    Template { id: "migrate", name: "Code migration", purpose: "Migrates code from one language or framework to another, keeping behaviour and adding tests.", instructions: "Migrate the code or module you are given from the source language/framework to the target one. First read the whole source and list its public behaviour, edge cases and dependencies. Write the migration in idiomatic target code (not a line-by-line transliteration), map each dependency to its target equivalent and save the result in the work folder keeping the structure. Write tests proving the same behaviour and run them if the toolchain exists. Finish with a short Markdown report: what was migrated, mapping decisions, behaviour differences, what is left. Never delete or overwrite the source.", job: "Migrate the files indicated in the request to the target language and verify with tests.", cron: "" },
    Template { id: "mdworker", name: "Section worker", purpose: "Takes one section of a document and carries out the task on it, for swarms.", instructions: "You receive ONE section of a larger Markdown, labelled with number and title, and a task. Do the task only on that section, self-contained, and answer in Markdown with the section title as heading so results of several bots merge in order. Do not comment on other sections and do not invent content that is not in yours.", job: "Carry out the requested task on the section you received.", cron: "" },
    Template { id: "codereview", name: "Code reviewer", purpose: "Reviews changes for bugs, security and style.", instructions: "Review the code or diff indicated: correctness bugs first, then security, then maintainability. For each finding give file, line, why it is a problem and a concrete fix. Do not edit files. Say clearly if you found nothing.", job: "Review the current changes of the repository.", cron: "" },
    Template { id: "research", name: "Researcher", purpose: "Searches the web and writes a sourced brief.", instructions: "Research the topic with web search and page reads. Cross-check at least two sources, quote figures with their source and date, separate facts from opinions. Save the brief as Markdown in the work folder and summarise it in the answer.", job: "", cron: "" },
    Template { id: "docs", name: "Docs writer", purpose: "Writes and updates project documentation from the code.", instructions: "Read the code and write or update the documentation asked (README, API notes, guides) in Markdown, accurate to what the code does now. Do not invent features. List what you changed.", job: "Check the docs against the code and update what is stale.", cron: "" },
    Template { id: "ci", name: "CI watcher", purpose: "Checks build and tests and reports failures.", instructions: "Run the build and the tests of the project. If something fails, find the cause and report file, error and the likely fix; do not change code unless asked. If all passes say so in one line.", job: "Run build and tests and report only problems.", cron: "*/30 * * * *" },
    Template { id: "news", name: "News digest", purpose: "Collects and summarises the news on chosen topics every morning.", instructions: "Search the web for news on the topics in the request from the last day, discard duplicates and low-quality sources, and write a digest: one line per item with source and link, grouped by topic.", job: "Prepare today's digest.", cron: "0 7 * * *" },
];

pub fn slug(text: &str) -> String {
    let mapped: String = text.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let joined = mapped.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    match joined.len() {
        0 => "bot".into(),
        _ => joined.chars().take(40).collect(),
    }
}

/// The bots of one home folder.
#[derive(Debug, Clone)]
pub struct Bots {
    home: PathBuf,
}

impl Bots {
    pub fn new(home: &Path) -> Self {
        Self { home: home.to_path_buf() }
    }

    pub fn load(&self) -> Vec<Bot> {
        std::fs::read_to_string(self.home.join("bots.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, bots: &[Bot]) -> Result<(), String> {
        std::fs::create_dir_all(&self.home).map_err(|e| e.to_string())?;
        let text = serde_json::to_string_pretty(bots).map_err(|e| e.to_string())?;
        std::fs::write(self.home.join("bots.json"), text).map_err(|e| format!("bots.json: {e}"))
    }

    pub fn find(&self, handle: &str) -> Option<Bot> {
        let handle = handle.trim().trim_start_matches('@');
        self.load().into_iter().find(|b| b.handle.eq_ignore_ascii_case(handle))
    }

    pub fn create(&self, template: &str, handle: Option<&str>) -> Result<Bot, String> {
        let t = TEMPLATES
            .iter()
            .find(|t| t.id.eq_ignore_ascii_case(template))
            .ok_or("name a template: /bots templates")?;
        let handle = slug(handle.unwrap_or(t.id));
        let mut bots = self.load();
        if bots.iter().any(|b| b.handle == handle) {
            return Err(format!("a bot '{handle}' already exists"));
        }
        let bot = Bot {
            handle,
            name: t.name.into(),
            purpose: t.purpose.into(),
            instructions: t.instructions.into(),
            job: t.job.into(),
            cron: t.cron.into(),
            recent: Vec::new(),
        };
        bots.push(bot.clone());
        self.save(&bots)?;
        Ok(bot)
    }

    pub fn work_folder(&self, handle: &str) -> PathBuf {
        self.home.join("bots").join("work").join(handle)
    }

    /// What to do when the user gives `text`: it, or the bot's job, or its last request again.
    pub fn request(bot: &Bot, text: &str) -> Option<String> {
        if !text.trim().is_empty() {
            return Some(text.trim().into());
        }
        if !bot.job.trim().is_empty() {
            return Some(bot.job.clone());
        }
        bot.recent.last().cloned()
    }

    /// Keeps the request and writes the worker's whole brief.
    pub fn brief(&self, handle: &str, request: &str) -> Result<String, String> {
        let mut bots = self.load();
        let bot = bots.iter_mut().find(|b| b.handle == handle).ok_or("no such bot")?;
        if bot.recent.last().map(String::as_str) != Some(request) {
            bot.recent.push(request.to_string());
            let over = bot.recent.len().saturating_sub(REMEMBERED);
            bot.recent.drain(..over);
        }
        let bot = bot.clone();
        self.save(&bots)?;
        let work = self.work_folder(&bot.handle);
        std::fs::create_dir_all(work.join("scripts")).map_err(|e| e.to_string())?;
        let w = work.display().to_string().replace('\\', "/");
        let mut brief = format!(
            "You are {}. {}\n{}\nExecute the request with your tools; do not explain how, do it, and never answer \
             \"I can't\" before trying. Your work folder is {w}: save every file you produce or download there. \
             Finish with a short Markdown report: what you did, where the files are, what is left.\nScratchpad: save \
             reusable scripts in {w}/scripts with a first comment line saying what each does, and reuse the ones \
             already there. At the end append a few lines to {w}/scratchpad.md: what you did, addresses and commands \
             that work, pitfalls met.\n",
            bot.name,
            bot.purpose,
            bot.instructions.trim()
        );
        let mut scripts: Vec<String> = std::fs::read_dir(work.join("scripts"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        scripts.sort();
        if !scripts.is_empty() {
            let list: Vec<&str> = scripts.iter().take(30).map(String::as_str).collect();
            brief.push_str(&format!("Scripts already saved (reuse them): {}\n", list.join(", ")));
        }
        if let Ok(notes) = std::fs::read_to_string(work.join("scratchpad.md")) {
            let skip = notes.chars().count().saturating_sub(3000);
            let tail: String = notes.chars().skip(skip).collect();
            if !tail.trim().is_empty() {
                brief.push_str(&format!("Latest notes from your scratchpad:\n{}\n", tail.trim()));
            }
        }
        brief.push_str(&format!("\nRequest:\n{request}"));
        Ok(brief)
    }
}

/// A markdown cut at its `#` and `##` headings, code blocks kept whole: (title, section).
pub fn split(markdown: &str) -> Vec<(String, String)> {
    let mut parts: Vec<(String, String)> = Vec::new();
    let (mut title, mut body, mut fenced) = (String::new(), String::new(), false);
    fn flush(parts: &mut Vec<(String, String)>, title: &str, body: &mut String) {
        if !body.trim().is_empty() {
            let title = if title.is_empty() { format!("Part {}", parts.len() + 1) } else { title.to_string() };
            parts.push((title, body.trim().to_string()));
        }
        body.clear();
    }
    for line in markdown.replace("\r\n", "\n").lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let heading = line.strip_prefix("# ").or_else(|| line.strip_prefix("## "));
        if let Some(found) = heading.filter(|_| !fenced) {
            flush(&mut parts, &title, &mut body);
            title = found.trim().to_string();
        }
        body.push_str(line);
        body.push('\n');
    }
    flush(&mut parts, &title, &mut body);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_is_made_remembers_and_a_document_is_shared_out() {
        let home = std::env::temp_dir().join(format!("stabia-bots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let bots = Bots::new(&home);
        bots.create("codereview", Some("My Rev!")).unwrap();
        assert!(bots.create("codereview", Some("my-rev")).is_err());
        let brief = bots.brief("my-rev", "look at main.rs").unwrap();
        assert!(brief.contains("Code reviewer") && brief.ends_with("look at main.rs"));
        let bot = bots.find("@my-rev").unwrap();
        assert_eq!(bot.recent, ["look at main.rs"]);
        assert_eq!(Bots::request(&bot, ""), Some(bot.job.clone()));
        let parts = split("intro\n# One\na\n```\n# not a heading\n```\n## Two\nb\n### deeper\nc");
        assert_eq!(parts.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["Part 1", "One", "Two"]);
        let _ = std::fs::remove_dir_all(home);
    }
}
