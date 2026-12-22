//! `/remote on`: lets another program on this machine send work to the open interface.
//!
//! It listens on 127.0.0.1 only, and every request carries a token kept in `~/.stabia/remote.json`.
//! It can send prompts and a few harmless commands; approvals stay with whoever sits at the screen.

use std::path::Path;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::app::Msg;

/// The slash commands a remote program may run: none that runs a program, changes what is
/// allowed, or touches keys.
pub(crate) const ALLOWED: &[&str] = &[
    "/status", "/context", "/stats", "/tasks", "/swarm", "/watchdog", "/tpm", "/files", "/diff", "/permissions",
    "/clear", "/compact", "/sessions", "/resume", "/dock", "/rename", "/tag", "/color", "/help",
];
const LINE_LIMIT: u64 = 100_000;

pub(crate) struct Listening {
    pub port: u16,
    task: JoinHandle<()>,
    file: std::path::PathBuf,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.file);
    }
}

fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_file(file);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(file)?, text.as_bytes())
}

pub(crate) fn listen(home: &Path, tx: mpsc::UnboundedSender<Msg>) -> Result<Listening, String> {
    let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    socket.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = socket.local_addr().map_err(|e| e.to_string())?.port();
    let listener = TcpListener::from_std(socket).map_err(|e| e.to_string())?;
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let file = home.join("remote.json");
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    write_private(&file, &json!({"port": port, "token": token}).to_string()).map_err(|e| e.to_string())?;
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream, token.clone(), tx.clone()));
        }
    });
    Ok(Listening { port, task, file })
}

/// One request a connection.
async fn serve(stream: TcpStream, token: String, tx: mpsc::UnboundedSender<Msg>) {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    let mut reader = BufReader::new(read.take(LINE_LIMIT));
    let asked = tokio::time::timeout(std::time::Duration::from_secs(10), reader.read_line(&mut line)).await;
    if !matches!(asked, Ok(Ok(n)) if n > 0) {
        return;
    }
    let request: Value = serde_json::from_str(&line).unwrap_or_default();
    let answer = if request["token"].as_str() != Some(token.as_str()) {
        json!({"ok": false, "message": "wrong token"})
    } else {
        let (reply, answered) = oneshot::channel();
        let text = request["text"].as_str().unwrap_or_default().to_string();
        match tx.send(Msg::Remote(text, reply)) {
            Ok(()) => match answered.await {
                Ok(Ok(message)) => json!({"ok": true, "message": message}),
                Ok(Err(message)) => json!({"ok": false, "message": message}),
                Err(_) => json!({"ok": false, "message": "Stabia is closing"}),
            },
            Err(_) => json!({"ok": false, "message": "Stabia is closing"}),
        }
    };
    let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
}

/// What `stabia send` does: hands `text` to the interface that is listening.
pub async fn send(home: &Path, text: &str) -> Result<String, String> {
    let found = std::fs::read_to_string(home.join("remote.json"))
        .map_err(|_| "no Stabia is listening: type /remote on in it first")?;
    let found: Value = serde_json::from_str(&found).map_err(|e| e.to_string())?;
    let port = found["port"].as_u64().and_then(|p| u16::try_from(p).ok()).ok_or("remote.json is damaged")?;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.map_err(|_| "no Stabia is listening any more")?;
    let request = json!({"token": found["token"], "text": text});
    stream.write_all(format!("{request}\n").as_bytes()).await.map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).await.map_err(|e| e.to_string())?;
    let answer: Value = serde_json::from_str(&line).map_err(|_| "no answer")?;
    let message = answer["message"].as_str().unwrap_or_default().to_string();
    if answer["ok"] == true {
        Ok(message)
    } else {
        Err(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_who_has_the_token_gets_through() {
        let home = std::env::temp_dir().join(format!("stabia-remote-{}", std::process::id()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let listening = listen(&home, tx).unwrap();
        tokio::spawn(async move {
            while let Some(Msg::Remote(text, reply)) = rx.recv().await {
                let _ = reply.send(Ok(format!("got {text}")));
            }
        });
        assert_eq!(send(&home, "hello").await.unwrap(), "got hello");
        let mut stream = TcpStream::connect(("127.0.0.1", listening.port)).await.unwrap();
        stream.write_all(b"{\"token\": \"guess\", \"text\": \"x\"}\n").await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        assert!(answer.contains("wrong token"), "{answer}");
        drop(listening);
        assert!(send(&home, "again").await.is_err());
        let _ = std::fs::remove_dir_all(home);
    }
}
