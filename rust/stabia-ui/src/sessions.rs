//! Saved conversations, encrypted, listed by the folder they were held in.

use std::path::Path;

use stabia_core::llm::{ChatMessage, ChatRole};
use stabia_core::sessions::SessionManager;

pub(crate) struct Saved {
    pub id: String,
    pub title: String,
    pub when: String,
}

/// The saved conversations, and the ones this process holds open.
pub(crate) struct Store(SessionManager, std::path::PathBuf, std::cell::RefCell<std::collections::HashMap<String, std::fs::File>>);

/// The stored title carries the folder on its first line.
fn folder_of(root: &Path) -> String {
    root.display().to_string()
}

impl Store {
    pub fn open(home: &Path) -> Result<Self, String> {
        SessionManager::new(home).map(|manager| Self(manager, home.join("locks"), Default::default())).map_err(|e| e.to_string())
    }

    /// Writes the whole conversation; returns its id, or `None` when there is nothing to keep.
    pub fn save(&mut self, id: Option<&str>, root: &Path, title: &str, messages: &[ChatMessage]) -> Result<Option<String>, String> {
        let spoken: Vec<&ChatMessage> = messages.iter().filter(|m| m.role != ChatRole::System).collect();
        if spoken.is_empty() {
            return Ok(id.map(str::to_string));
        }
        let text = |e: anyhow::Error| e.to_string();
        let title = format!("{}\n{title}", folder_of(root));
        let mut session = match id.and_then(|id| self.0.get_session(id).ok().flatten()) {
            Some(session) => session,
            None => self.0.create_session(title.clone()).map_err(text)?,
        };
        session.title = title;
        session.updated_at = chrono::Utc::now();
        self.0.save_session(&session).map_err(text)?;
        self.keep_history(&session.id, &spoken);
        self.0.clear_messages(&session.id).map_err(text)?;
        for message in spoken {
            self.0.add_message(&session.id, message).map_err(text)?;
        }
        self.claim(&session.id);
        Ok(Some(session.id))
    }

    fn history(&self, id: &str) -> std::path::PathBuf {
        self.1.with_file_name("history").join(format!("{id}.sealed"))
    }

    /// The messages about to be dropped (a compaction, a clear) are kept aside, encrypted.
    fn keep_history(&self, id: &str, next: &[&ChatMessage]) {
        use std::io::Write;
        let Ok(Some(saved)) = self.0.get_session(id) else { return };
        let same = |a: &ChatMessage, b: &ChatMessage| a.role == b.role && a.content == b.content;
        let dropped: Vec<&ChatMessage> = saved.messages.iter().filter(|old| !next.iter().any(|new| same(old, new))).collect();
        if dropped.is_empty() {
            return;
        }
        let path = self.history(id);
        let Some(folder) = path.parent().filter(|f| std::fs::create_dir_all(f).is_ok()) else { return };
        debug_assert!(folder.is_dir());
        let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
        for message in dropped {
            if let Some(line) = serde_json::to_string(message).ok().and_then(|json| stabia_core::secrets::seal(&json).ok()) {
                let _ = writeln!(file, "{line}");
            }
        }
    }

    /// What the conversation no longer holds, oldest first.
    pub fn earlier(&self, id: &str) -> Vec<ChatMessage> {
        std::fs::read_to_string(self.history(id))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| stabia_core::secrets::open(line).ok())
            .filter_map(|json| serde_json::from_str(&json).ok())
            .collect()
    }

    /// Takes the conversation for this process; false when another one has it open. The system
    /// lets it go when the process ends, however it ends.
    pub fn claim(&self, id: &str) -> bool {
        let mut held = self.2.borrow_mut();
        if held.contains_key(id) || std::fs::create_dir_all(&self.1).is_err() {
            return true;
        }
        let name: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        match std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.1.join(name)) {
            Ok(file) => match file.try_lock() {
                Ok(()) => {
                    held.insert(id.to_string(), file);
                    true
                }
                Err(std::fs::TryLockError::WouldBlock) => false,
                // A file system without locks is not a reason to refuse.
                Err(_) => true,
            },
            Err(_) => true,
        }
    }

    /// Every folder's conversations, the latest first.
    pub fn all(&self) -> Result<Vec<(String, Saved)>, String> {
        let sessions = self.0.list_sessions().map_err(|e| e.to_string())?;
        Ok(sessions
            .into_iter()
            .filter_map(|s| {
                let (folder, title) = s.title.split_once('\n')?;
                let when = s.updated_at.with_timezone(&chrono::Local).format("%d/%m %H:%M").to_string();
                Some((folder.to_string(), Saved { id: s.id, title: title.to_string(), when }))
            })
            .collect())
    }

    /// Deletes what was last saved more than `days` ago and is not open anywhere.
    pub fn forget_older(&self, days: u32) {
        let limit = chrono::Utc::now() - chrono::Duration::days(i64::from(days.max(1)));
        for session in self.0.list_sessions().unwrap_or_default() {
            if session.updated_at < limit && self.claim(&session.id) {
                let _ = self.delete(&session.id);
                self.2.borrow_mut().remove(&session.id);
            }
        }
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        let _ = std::fs::remove_file(self.history(id));
        self.0.delete_session(id).map_err(|e| e.to_string())
    }

    /// This folder's conversations, the latest first.
    pub fn list(&self, root: &Path) -> Result<Vec<Saved>, String> {
        let folder = folder_of(root);
        let sessions = self.0.list_sessions().map_err(|e| e.to_string())?;
        Ok(sessions
            .into_iter()
            .filter_map(|s| {
                let (where_, title) = s.title.split_once('\n')?;
                (where_ == folder).then(|| Saved {
                    title: title.to_string(),
                    when: s.updated_at.with_timezone(&chrono::Local).format("%d/%m %H:%M").to_string(),
                    id: s.id,
                })
            })
            .collect())
    }

    pub fn load(&self, id: &str) -> Result<(String, Vec<ChatMessage>), String> {
        let session = self.0.get_session(id).map_err(|e| e.to_string())?.ok_or("no such session")?;
        let title = session.title.split_once('\n').map_or("", |t| t.1).to_string();
        let messages = self.0.restore_messages(id).map_err(|e| e.to_string())?;
        Ok((title, messages))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_is_saved_once_encrypted_and_found_in_its_folder() {
        let home = std::env::temp_dir().join(format!("stabia-sessions-{}", std::process::id()));
        let mut store = Store::open(&home).unwrap();
        let root = Path::new("/project");
        let mut messages = vec![ChatMessage::system("s"), ChatMessage::user("a very private question")];
        let id = store.save(None, root, "private title", &messages).unwrap().unwrap();
        messages.push(ChatMessage::assistant("an answer"));
        assert_eq!(store.save(Some(&id), root, "private title", &messages).unwrap().unwrap(), id);
        assert_eq!(store.list(root).unwrap().len(), 1);
        assert!(store.list(Path::new("/other")).unwrap().is_empty());
        assert_eq!(store.load(&id).unwrap().1.len(), 2);
        assert!(!Store::open(&home).unwrap().claim(&id), "another holder is told");
        let disk = std::fs::read(home.join("sessions.db")).unwrap();
        assert!(!String::from_utf8_lossy(&disk).contains("private"));
        drop(store);
        let _ = std::fs::remove_dir_all(home);
    }
}
