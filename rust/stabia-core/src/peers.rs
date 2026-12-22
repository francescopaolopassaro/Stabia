//! The other Stabia sessions of this machine, after Kodinn's `PeerBus`: each announces itself in
//! `~/.stabia/peers` and reads the messages left in its own folder.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

pub const MESSAGE_CHARS: usize = 8000;
/// Messages taken from the inbox in one minute.
pub const PER_MINUTE: usize = 20;
/// A session that has not been heard of for this long is gone.
const STALE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub folder: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Message {
    pub from: String,
    pub text: String,
}

pub struct Peers {
    root: PathBuf,
    pub me: Peer,
    received: Vec<SystemTime>,
}

fn fresh(path: &Path) -> bool {
    path.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() < STALE)
}

impl Peers {
    pub fn join(home: &Path, name: &str, folder: &str) -> Result<Self, String> {
        let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let peers = Self {
            root: home.join("peers"),
            me: Peer { id, name: name.into(), folder: folder.into() },
            received: Vec::new(),
        };
        std::fs::create_dir_all(peers.root.join(&peers.me.id)).map_err(|e| e.to_string())?;
        peers.announce()?;
        Ok(peers)
    }

    /// Says this session is still here.
    pub fn announce(&self) -> Result<(), String> {
        let text = serde_json::to_string(&self.me).map_err(|e| e.to_string())?;
        std::fs::write(self.root.join(format!("{}.json", self.me.id)), text).map_err(|e| e.to_string())
    }

    pub fn others(&self) -> Vec<Peer> {
        std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json") && fresh(p))
            .filter_map(|p| serde_json::from_str::<Peer>(&std::fs::read_to_string(p).ok()?).ok())
            .filter(|p| p.id != self.me.id)
            .collect()
    }

    /// Leaves a message for the session with that id or name.
    pub fn send(&self, to: &str, text: &str) -> Result<String, String> {
        if text.trim().is_empty() || text.chars().count() > MESSAGE_CHARS {
            return Err(format!("a message is 1 to {MESSAGE_CHARS} characters"));
        }
        let peer = self
            .others()
            .into_iter()
            .find(|p| p.id == to || p.name.eq_ignore_ascii_case(to))
            .ok_or_else(|| format!("no session '{to}': /peers lists them"))?;
        let message = serde_json::to_string(&Message { from: self.me.name.clone(), text: text.into() }).map_err(|e| e.to_string())?;
        let name = format!("{}.msg", uuid::Uuid::new_v4().simple());
        std::fs::write(self.root.join(&peer.id).join(name), message).map_err(|e| e.to_string())?;
        Ok(peer.name)
    }

    /// Takes what has arrived, no more than the limit allows.
    pub fn receive(&mut self) -> Vec<Message> {
        self.received.retain(|t| t.elapsed().unwrap_or_default() < Duration::from_secs(60));
        let mut messages = Vec::new();
        for path in std::fs::read_dir(self.root.join(&self.me.id)).into_iter().flatten().flatten().map(|e| e.path()) {
            if self.received.len() >= PER_MINUTE {
                break;
            }
            if path.extension().is_none_or(|e| e != "msg") || path.metadata().is_ok_and(|m| m.len() > 64_000) {
                continue;
            }
            let read = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Message>(&t).ok());
            let _ = std::fs::remove_file(&path);
            if let Some(mut message) = read {
                message.text = message.text.chars().take(MESSAGE_CHARS).collect();
                self.received.push(SystemTime::now());
                messages.push(message);
            }
        }
        messages
    }
}

impl Drop for Peers {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.root.join(format!("{}.json", self.me.id)));
        let _ = std::fs::remove_dir_all(self.root.join(&self.me.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_sessions_find_each_other_and_write() {
        let home = std::env::temp_dir().join(format!("stabia-peers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let a = Peers::join(&home, "a", "one").unwrap();
        let mut b = Peers::join(&home, "b", "two").unwrap();
        assert_eq!(a.others().len(), 1);
        for i in 0..PER_MINUTE + 3 {
            a.send("b", &format!("hello {i}")).unwrap();
        }
        assert_eq!(b.receive().len(), PER_MINUTE);
        assert!(b.receive().is_empty(), "the rest waits for the next minute");
        drop(b);
        assert!(a.others().is_empty() && a.send("b", "x").is_err());
        let _ = std::fs::remove_dir_all(home);
    }
}
