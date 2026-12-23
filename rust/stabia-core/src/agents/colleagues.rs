//! Colleagues, after Kodinn CLI's: workers kept across sessions. Each round of work is recorded,
//! then folded by a model into the experience every new session of it starts from.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::llm::{ChatMessage, LlmProvider};
use crate::privacy_guard::shield::Shield;

/// The most experience a colleague carries, in characters (about 3,000 tokens).
const EXPERIENCE_CHARS: usize = 12_000;
/// The most of one round that is kept.
const ROUND_CHARS: usize = 20_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Colleague {
    pub name: String,
    /// Names it had before: they still find it.
    pub former: Vec<String>,
    /// The agent type it was kept from.
    pub kind: String,
    pub frozen: bool,
    pub rounds: u64,
    pub distilled: u64,
    pub folders: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Round {
    pub seq: u64,
    pub folder: String,
    pub task: String,
    pub answer: String,
}

#[derive(Debug, Clone)]
pub struct Colleagues {
    root: PathBuf,
}

fn clip(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

/// Names are folder names: letters, digits and dashes.
pub fn valid_name(name: &str) -> Result<String, String> {
    let name = name.trim().trim_start_matches('@').to_lowercase();
    let fine = !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_');
    if fine {
        Ok(name)
    } else {
        Err("a name is up to 40 letters, digits, dashes".into())
    }
}

impl Colleagues {
    pub fn new(home: &Path) -> Self {
        Self { root: home.join("colleagues") }
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn save(&self, colleague: &Colleague) -> Result<(), String> {
        let folder = self.folder(&colleague.name);
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let text = serde_json::to_string_pretty(colleague).map_err(|e| e.to_string())?;
        std::fs::write(folder.join("record.json"), text).map_err(|e| e.to_string())
    }

    pub fn list(&self) -> Vec<Colleague> {
        let mut found: Vec<Colleague> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| std::fs::read_to_string(e.path().join("record.json")).ok())
            .filter_map(|t| serde_json::from_str(&t).ok())
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        found
    }

    pub fn find(&self, name: &str) -> Result<Colleague, String> {
        let wanted = valid_name(name)?;
        let all = self.list();
        all.iter()
            .find(|c| c.name == wanted)
            .or_else(|| all.iter().find(|c| c.former.contains(&wanted)))
            .cloned()
            .ok_or_else(|| format!("there is no colleague called '{wanted}'"))
    }

    pub fn keep(&self, name: &str, kind: &str) -> Result<Colleague, String> {
        let name = valid_name(name)?;
        if self.find(&name).is_ok() {
            return Err(format!("'{name}' is already a colleague"));
        }
        let colleague = Colleague { name, kind: kind.into(), ..Default::default() };
        self.save(&colleague)?;
        Ok(colleague)
    }

    pub fn experience(&self, name: &str) -> String {
        std::fs::read_to_string(self.folder(name).join("experience.md")).unwrap_or_default()
    }

    pub fn past(&self, name: &str) -> Vec<Round> {
        std::fs::read_to_string(self.folder(name).join("rounds.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    /// Keeps one round of work. What looks like a secret is masked first.
    pub fn record(&self, name: &str, folder: &str, task: &str, answer: &str, shield: &Shield) -> Result<u64, String> {
        use std::io::Write;
        let mut colleague = self.find(name)?;
        colleague.rounds += 1;
        if !colleague.folders.iter().any(|f| f == folder) {
            colleague.folders.push(folder.into());
        }
        let round = Round {
            seq: colleague.rounds,
            folder: folder.into(),
            task: shield.mask(&clip(task, ROUND_CHARS)),
            answer: shield.mask(&clip(answer, ROUND_CHARS)),
        };
        let line = serde_json::to_string(&round).map_err(|e| e.to_string())?;
        let file = self.folder(&colleague.name).join("rounds.jsonl");
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .and_then(|mut f| writeln!(f, "{line}"))
            .map_err(|e| e.to_string())?;
        self.save(&colleague)?;
        Ok(round.seq)
    }

    /// Who it is and what it has learned: the start of every new session of it.
    pub fn briefing(&self, name: &str) -> Result<String, String> {
        let colleague = self.find(name)?;
        let experience = self.experience(&colleague.name);
        let mut text = format!(
            "# Who you are\n\nYou are {}, a colleague of the user's: a worker they chose to keep, who lives across \
             sessions and projects. Below is your experience, distilled from your earlier work. Use it as your own \
             memory, and check it against what you find, since the code may have moved on.\n",
            colleague.name
        );
        if !colleague.folders.is_empty() {
            text.push_str(&format!("\nYou have worked in: {}.\n", colleague.folders.join(", ")));
        }
        text.push_str(if experience.is_empty() { "\nYou have no experience yet." } else { "\n## Experience\n\n" });
        text.push_str(&experience);
        Ok(text)
    }

    /// Folds the rounds not yet learned into the experience. `from` starts again at that round.
    pub async fn distill(&self, name: &str, from: Option<u64>, model: &dyn LlmProvider, shield: &Shield) -> Result<String, String> {
        let mut colleague = self.find(name)?;
        if colleague.frozen {
            return Err(format!("{} is frozen: unfreeze it first", colleague.name));
        }
        // One Stabia at a time folds the rounds in; the system frees it however the process ends.
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.folder(&colleague.name).join("distilling.lock"));
        let _held = match lock {
            Ok(file) if file.try_lock().is_ok() => file,
            _ => return Err(format!("{} is already learning in another window", colleague.name)),
        };
        let after = from.map_or(colleague.distilled, |n| n.saturating_sub(1));
        let fresh: Vec<Round> = self.past(&colleague.name).into_iter().filter(|r| r.seq > after).collect();
        if fresh.is_empty() {
            return Ok(format!("{} has nothing new to learn.", colleague.name));
        }
        let rounds: String = fresh.iter().map(|r| format!("\n### Round {} in {}\nTask: {}\nAnswer: {}\n", r.seq, r.folder, r.task, r.answer)).collect();
        let ask = [
            ChatMessage::system(
                "You keep the experience of a colleague: an AI worker that lives across many sessions and projects. \
                 Fold what it learned in the new rounds into its experience. Write plain, short statements it would \
                 want to know next time: how it works, what it learned the hard way, how each codebase is built and \
                 why. Not a diary; what is true and useful now. Merge what overlaps, drop what no longer holds. Never \
                 write keys, passwords or personal data. Answer with the whole new experience in markdown, nothing \
                 else, under 3000 tokens.",
            ),
            ChatMessage::user(format!(
                "Current experience:\n{}\n\nNew rounds:{}",
                self.experience(&colleague.name),
                clip(&rounds, ROUND_CHARS * 2)
            )),
        ];
        let answer = model.chat(&ask, &[], CancellationToken::new()).await.map_err(|e| e.to_string())?;
        let text = answer.text.trim();
        if text.is_empty() || text.chars().count() > EXPERIENCE_CHARS {
            return Err("the distilled experience was empty or too long: the previous one is kept".into());
        }
        let kept = shield.mask(text);
        std::fs::write(self.folder(&colleague.name).join("experience.md"), kept).map_err(|e| e.to_string())?;
        // It may have been renamed or frozen while the model thought.
        colleague = self.find(&colleague.name)?;
        colleague.distilled = fresh.last().map_or(colleague.distilled, |r| r.seq);
        self.save(&colleague)?;
        Ok(format!("{} learned from {} round(s).", colleague.name, fresh.len()))
    }

    pub fn set_frozen(&self, name: &str, frozen: bool) -> Result<(), String> {
        let mut colleague = self.find(name)?;
        colleague.frozen = frozen;
        // What happened while frozen is not learned afterwards.
        if !frozen {
            colleague.distilled = colleague.rounds;
        }
        self.save(&colleague)
    }

    pub fn rename(&self, name: &str, to: &str) -> Result<String, String> {
        let mut colleague = self.find(name)?;
        let to = valid_name(to)?;
        if self.find(&to).is_ok_and(|other| other.name != colleague.name) {
            return Err(format!("'{to}' is taken"));
        }
        std::fs::rename(self.folder(&colleague.name), self.folder(&to)).map_err(|e| e.to_string())?;
        colleague.former.retain(|f| *f != to);
        colleague.former.push(std::mem::replace(&mut colleague.name, to.clone()));
        self.save(&colleague)?;
        Ok(to)
    }

    pub fn forget(&self, name: &str) -> Result<String, String> {
        let colleague = self.find(name)?;
        std::fs::remove_dir_all(self.folder(&colleague.name)).map_err(|e| e.to_string())?;
        Ok(colleague.name)
    }

    /// The talk so far, for `/colleagues talk`.
    pub fn talk(&self, name: &str) -> String {
        std::fs::read_to_string(self.folder(name).join("talk.md")).unwrap_or_default()
    }

    pub fn set_talk(&self, name: &str, talk: &str) -> Result<(), String> {
        let skip = talk.chars().count().saturating_sub(ROUND_CHARS);
        let tail: String = talk.chars().skip(skip).collect();
        std::fs::write(self.folder(name).join("talk.md"), tail).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{LlmResponse, MockProvider};
    use crate::privacy_guard::shield::PrivacyConfig;

    #[tokio::test]
    async fn a_colleague_learns_is_renamed_and_forgotten() {
        let home = std::env::temp_dir().join(format!("stabia-colleagues-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (all, shield) = (Colleagues::new(&home), Shield::new(PrivacyConfig { enabled: true, ..Default::default() }).unwrap());
        assert!(all.keep("../x", "general").is_err());
        all.keep("Ada", "review").unwrap();
        all.record("ada", "proj", "write to mario.rossi@example.com", "done", &shield).unwrap();
        assert!(!all.past("ada")[0].task.contains("mario.rossi"), "personal data is masked in the past");
        let model = MockProvider::new([LlmResponse { text: "Tests live in tests/.".into(), ..Default::default() }]);
        all.distill("ada", None, &model, &shield).await.unwrap();
        assert!(all.briefing("ada").unwrap().contains("Tests live in tests/."));
        assert!(all.distill("ada", None, &model, &shield).await.unwrap().contains("nothing new"));
        all.set_frozen("ada", true).unwrap();
        assert!(all.distill("ada", Some(1), &model, &shield).await.is_err());
        all.rename("ada", "grace").unwrap();
        assert_eq!(all.find("ada").unwrap().name, "grace");
        all.forget("grace").unwrap();
        assert!(all.list().is_empty());
        let _ = std::fs::remove_dir_all(home);
    }
}
