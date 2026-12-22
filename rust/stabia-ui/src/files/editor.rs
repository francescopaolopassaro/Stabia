//! One open file: its lines, the cursor, what can be undone, and what is on disk.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crossterm::event::{KeyCode, KeyModifiers};

/// A larger file is not opened.
const MOST_BYTES: u64 = 2 << 20;
const MOST_UNDONE: usize = 200;

pub(crate) type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[derive(Clone)]
struct Before {
    lines: Vec<String>,
    row: usize,
    column: usize,
}

pub(crate) struct File {
    pub path: PathBuf,
    pub lines: Vec<String>,
    pub row: usize,
    /// In characters.
    pub column: usize,
    /// The first row and column on screen.
    pub top: usize,
    pub left: usize,
    saved: Vec<String>,
    crlf: bool,
    bom: bool,
    last_newline: bool,
    pub stamp: Stamp,
    undo: Vec<Before>,
    /// Typing in a row is undone together.
    typing: Option<usize>,
}

fn byte_of(line: &str, column: usize) -> usize {
    line.char_indices().nth(column).map_or(line.len(), |c| c.0)
}

impl File {
    pub fn open(path: &Path) -> Result<Self, String> {
        let name = path.display();
        let size = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?.len();
        if size > MOST_BYTES {
            return Err(format!("{name} is larger than 2 MB"));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
        let bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
        let text = std::str::from_utf8(&bytes[if bom { 3 } else { 0 }..])
            .ok()
            .filter(|t| !t.contains('\0'))
            .ok_or_else(|| format!("{name} is not text"))?;
        let crlf = text.contains("\r\n");
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        Ok(Self {
            path: path.to_path_buf(),
            saved: lines.clone(),
            lines: if lines.is_empty() { vec![String::new()] } else { lines },
            row: 0,
            column: 0,
            top: 0,
            left: 0,
            crlf,
            bom,
            last_newline: text.ends_with('\n'),
            stamp: stamp(path),
            undo: Vec::new(),
            typing: None,
        })
    }

    pub fn name(&self) -> String {
        self.path.file_name().map_or_else(|| self.path.display().to_string(), |n| n.to_string_lossy().into_owned())
    }

    fn text_of(&self, lines: &[String]) -> Vec<u8> {
        let end = if self.crlf { "\r\n" } else { "\n" };
        let mut text = lines.join(end);
        if self.last_newline && !text.is_empty() {
            text.push_str(end);
        }
        let mut bytes = if self.bom { vec![0xEF, 0xBB, 0xBF] } else { Vec::new() };
        bytes.extend(text.into_bytes());
        bytes
    }

    pub fn dirty(&self) -> bool {
        // A new empty file has no lines on disk and one here.
        self.lines != self.saved && !(self.saved.is_empty() && self.lines == [""])
    }

    /// Whether someone else wrote the file since it was read or saved.
    pub fn changed_outside(&self) -> bool {
        stamp(&self.path) != self.stamp
    }

    /// Reads it again, keeping the place.
    pub fn reload(&mut self) -> Result<(), String> {
        let mut read = Self::open(&self.path)?;
        (read.row, read.column, read.top, read.left) = (self.row, self.column, self.top, self.left);
        *self = read;
        self.clamp();
        Ok(())
    }

    pub fn save(&mut self) -> Result<(), String> {
        std::fs::write(&self.path, self.text_of(&self.lines)).map_err(|e| format!("{}: {e}", self.path.display()))?;
        self.saved = self.lines.clone();
        self.stamp = stamp(&self.path);
        self.typing = None;
        Ok(())
    }

    fn clamp(&mut self) {
        self.row = self.row.min(self.lines.len() - 1);
        self.column = self.column.min(self.lines[self.row].chars().count());
    }

    fn remember(&mut self, typing: bool) {
        if typing && self.typing == Some(self.row) {
            return;
        }
        self.typing = typing.then_some(self.row);
        self.undo.push(Before { lines: self.lines.clone(), row: self.row, column: self.column });
        if self.undo.len() > MOST_UNDONE {
            self.undo.remove(0);
        }
    }

    pub fn undo(&mut self) {
        if let Some(before) = self.undo.pop() {
            (self.lines, self.row, self.column) = (before.lines, before.row, before.column);
            self.typing = None;
        }
    }

    pub fn insert(&mut self, text: &str) {
        self.remember(text.chars().count() == 1 && text != "\n");
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let at = byte_of(&self.lines[self.row], self.column);
        let rest = self.lines[self.row].split_off(at);
        for (nth, piece) in text.split('\n').enumerate() {
            if nth > 0 {
                self.row += 1;
                self.lines.insert(self.row, String::new());
            }
            self.lines[self.row].push_str(piece);
        }
        self.column = self.lines[self.row].chars().count();
        self.lines[self.row].push_str(&rest);
    }

    pub fn key(&mut self, code: KeyCode, modifiers: KeyModifiers, page: usize) {
        let length = self.lines[self.row].chars().count();
        match code {
            KeyCode::Char('z') if modifiers.contains(KeyModifiers::CONTROL) => return self.undo(),
            KeyCode::Char(c) if !modifiers.contains(KeyModifiers::CONTROL) => return self.insert(&c.to_string()),
            KeyCode::Tab => return self.insert("    "),
            KeyCode::Enter => {
                // The new line starts where this one does.
                let indent: String = self.lines[self.row].chars().take(self.column).take_while(|c| c.is_whitespace()).collect();
                return self.insert(&format!("\n{indent}"));
            }
            KeyCode::Backspace if self.column > 0 => {
                self.remember(false);
                self.column -= 1;
                let at = byte_of(&self.lines[self.row], self.column);
                self.lines[self.row].remove(at);
            }
            KeyCode::Backspace if self.row > 0 => {
                self.remember(false);
                let line = self.lines.remove(self.row);
                self.row -= 1;
                self.column = self.lines[self.row].chars().count();
                self.lines[self.row].push_str(&line);
            }
            KeyCode::Delete if self.column < length => {
                self.remember(false);
                let at = byte_of(&self.lines[self.row], self.column);
                self.lines[self.row].remove(at);
            }
            KeyCode::Delete if self.row + 1 < self.lines.len() => {
                self.remember(false);
                let line = self.lines.remove(self.row + 1);
                self.lines[self.row].push_str(&line);
            }
            KeyCode::Left if self.column > 0 => self.column -= 1,
            KeyCode::Left if self.row > 0 => {
                self.row -= 1;
                self.column = usize::MAX;
            }
            KeyCode::Right if self.column < length => self.column += 1,
            KeyCode::Right if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.column = 0;
            }
            KeyCode::Up => self.row = self.row.saturating_sub(1),
            KeyCode::Down => self.row += 1,
            KeyCode::PageUp => self.row = self.row.saturating_sub(page),
            KeyCode::PageDown => self.row += page,
            KeyCode::Home if modifiers.contains(KeyModifiers::CONTROL) => (self.row, self.column) = (0, 0),
            KeyCode::End if modifiers.contains(KeyModifiers::CONTROL) => (self.row, self.column) = (usize::MAX, usize::MAX),
            KeyCode::Home => self.column = 0,
            KeyCode::End => self.column = usize::MAX,
            _ => {}
        }
        self.typing = None;
        self.clamp();
    }
}
