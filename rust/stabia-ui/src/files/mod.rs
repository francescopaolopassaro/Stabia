//! The files panel: the project's tree, the files open in tabs, and an editor for them.

mod draw;
mod editor;
pub(crate) mod tree;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

pub(crate) use draw::draw;
use editor::File;

/// What a `y` confirms.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Confirm {
    Overwrite,
    CloseFile,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Stay,
    Close,
    /// The path goes into the prompt, to talk about it.
    Mention(String),
}

#[derive(Default)]
pub(crate) struct Files {
    pub shown: bool,
    /// A picture was chosen: it is shown by the window, not edited.
    pub picture: Option<PathBuf>,
    pub root: PathBuf,
    /// The folders open in the tree.
    pub open: BTreeSet<PathBuf>,
    files: Vec<File>,
    active: usize,
    /// The keys go to the tree, not to the file.
    in_tree: bool,
    selected: usize,
    entries: Vec<tree::Entry>,
    said: Option<(String, bool)>,
    confirm: Option<Confirm>,
    /// Where things were drawn, for the mouse.
    tree_at: (Rect, usize),
    text_at: (Rect, usize),
    tabs: Vec<(Rect, usize)>,
}

impl Files {
    /// Shows the panel on the project at `root`, with `file` open when one is named.
    pub fn show(&mut self, root: &Path, file: Option<&Path>) {
        if self.root != root {
            self.root = root.to_path_buf();
            self.open.clear();
            self.selected = 0;
        }
        self.shown = true;
        self.said = None;
        self.confirm = None;
        self.entries = tree::list(&self.root, &self.open);
        self.in_tree = self.files.is_empty();
        if let Some(file) = file {
            self.open_file(&root.join(file));
        }
    }

    pub fn open_file(&mut self, path: &Path) {
        if crate::picture::is_picture(path) {
            self.picture = Some(path.to_path_buf());
            return;
        }
        if let Some(at) = self.files.iter().position(|f| f.path == path) {
            self.active = at;
            self.in_tree = false;
            return;
        }
        match File::open(path) {
            Ok(file) => {
                self.files.push(file);
                self.active = self.files.len() - 1;
                self.in_tree = false;
            }
            Err(e) => {
                self.said = Some((e, true));
                self.in_tree = true;
            }
        }
    }

    pub fn toggle(&mut self, folder: &Path) {
        if !self.open.remove(folder) {
            self.open.insert(folder.to_path_buf());
        }
        self.entries = tree::list(&self.root, &self.open);
    }

    /// Takes in what was written by others: a file untouched here is read again.
    pub fn follow(&mut self) {
        let Some(file) = self.files.get_mut(self.active) else { return };
        if !file.changed_outside() {
            return;
        }
        if !file.path.exists() {
            self.said = Some((format!("{} was deleted on disk: Ctrl+S writes it again.", file.name()), true));
        } else if file.dirty() {
            self.said = Some((format!("{} changed on disk and here: Ctrl+S overwrites, Ctrl+R reads the disk's.", file.name()), true));
        } else if file.reload().is_ok() {
            self.said = Some((format!("{} changed on disk: read again.", file.name()), false));
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let (false, Some(file)) = (self.in_tree, self.files.get_mut(self.active)) {
            file.insert(text);
        }
    }

    fn save(&mut self) {
        let Some(file) = self.files.get_mut(self.active) else { return };
        self.said = Some(match file.save() {
            Ok(()) => (format!("{} saved.", file.name()), false),
            Err(e) => (e, true),
        });
    }

    fn close_file(&mut self) {
        if self.active < self.files.len() {
            self.files.remove(self.active);
            self.active = self.active.min(self.files.len().saturating_sub(1));
            self.in_tree = self.files.is_empty();
        }
    }

    fn choose(&mut self) {
        let Some(entry) = self.entries.get(self.selected).cloned() else { return };
        match entry.folder {
            Some(_) => self.toggle(&entry.path),
            None => self.open_file(&entry.path),
        }
    }

    fn mention(&self) -> Option<String> {
        let path = if self.in_tree {
            &self.entries.get(self.selected)?.path
        } else {
            &self.files.get(self.active)?.path
        };
        let path = path.strip_prefix(&self.root).unwrap_or(path).display().to_string().replace('\\', "/");
        Some(if path.contains(' ') { format!("@\"{path}\" ") } else { format!("@{path} ") })
    }

    pub fn key(&mut self, key: KeyEvent) -> Outcome {
        if let Some(confirm) = self.confirm.take() {
            if key.code == KeyCode::Char('y') {
                match confirm {
                    Confirm::Overwrite => self.save(),
                    Confirm::CloseFile => self.close_file(),
                }
            } else {
                self.said = Some(("Nothing done.".into(), false));
            }
            return Outcome::Stay;
        }
        self.said = None;
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('s') if control => {
                if self.files.get(self.active).is_some_and(|f| f.changed_outside() && f.path.exists()) {
                    self.confirm = Some(Confirm::Overwrite);
                } else {
                    self.save();
                }
            }
            KeyCode::Char('r') if control => {
                if let Some(Err(e)) = self.files.get_mut(self.active).map(File::reload) {
                    self.said = Some((e, true));
                }
            }
            KeyCode::Char('w') if control => {
                if self.files.get(self.active).is_some_and(File::dirty) {
                    self.confirm = Some(Confirm::CloseFile);
                } else {
                    self.close_file();
                }
            }
            KeyCode::Char('e') if control => {
                if let Some(mention) = self.mention() {
                    self.shown = false;
                    return Outcome::Mention(mention);
                }
            }
            KeyCode::Left | KeyCode::Right if alt && !self.files.is_empty() => {
                let by = if key.code == KeyCode::Left { self.files.len() - 1 } else { 1 };
                self.active = (self.active + by) % self.files.len();
                self.in_tree = false;
            }
            KeyCode::Esc if !self.in_tree => self.in_tree = true,
            KeyCode::Esc => {
                // Open files stay as they are until the program ends.
                self.shown = false;
                return Outcome::Close;
            }
            KeyCode::Up if self.in_tree => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down if self.in_tree => self.selected = (self.selected + 1).min(self.entries.len().saturating_sub(1)),
            KeyCode::Enter if self.in_tree => self.choose(),
            KeyCode::Tab if self.in_tree => self.in_tree = self.files.is_empty(),
            code if !self.in_tree => {
                let page = usize::from(self.text_at.0.height.max(2)) - 1;
                if let Some(file) = self.files.get_mut(self.active) {
                    file.key(code, key.modifiers, page);
                }
            }
            _ => {}
        }
        Outcome::Stay
    }

    pub fn mouse(&mut self, mouse: MouseEvent) {
        let at = Position::new(mouse.column, mouse.row);
        let (on_tree, on_text) = (self.tree_at.0.contains(at), self.text_at.0.contains(at));
        match mouse.kind {
            MouseEventKind::ScrollUp if on_tree => self.selected = self.selected.saturating_sub(3),
            MouseEventKind::ScrollDown if on_tree => self.selected = (self.selected + 3).min(self.entries.len().saturating_sub(1)),
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if on_text => {
                let code = if mouse.kind == MouseEventKind::ScrollUp { KeyCode::Up } else { KeyCode::Down };
                if let Some(file) = self.files.get_mut(self.active) {
                    (0..3).for_each(|_| file.key(code, KeyModifiers::NONE, 1));
                }
            }
            MouseEventKind::Down(MouseButton::Left) if self.confirm.is_none() => {
                if let Some(tab) = self.tabs.iter().find(|t| t.0.contains(at)).map(|t| t.1) {
                    self.active = tab;
                    self.in_tree = false;
                } else if on_tree {
                    let row = self.tree_at.1 + usize::from(mouse.row - self.tree_at.0.y);
                    if row < self.entries.len() {
                        self.selected = row;
                        self.in_tree = true;
                        self.choose();
                    }
                } else if on_text {
                    let gutter = self.text_at.1;
                    if let Some(file) = self.files.get_mut(self.active) {
                        self.in_tree = false;
                        file.row = (file.top + usize::from(mouse.row - self.text_at.0.y)).min(file.lines.len() - 1);
                        let across = usize::from(mouse.column - self.text_at.0.x).saturating_sub(gutter);
                        file.column = (file.left + across).min(file.lines[file.row].chars().count());
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(files: &mut Files, code: KeyCode, modifiers: KeyModifiers) -> Outcome {
        files.key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn a_file_is_found_edited_saved_and_followed() {
        let root = std::env::temp_dir().join(format!("stabia-files-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.txt"), "one\r\n  two\r\n").unwrap();
        let mut files = Files::default();
        files.show(&root, None);
        press(&mut files, KeyCode::Enter, KeyModifiers::NONE);
        press(&mut files, KeyCode::Down, KeyModifiers::NONE);
        press(&mut files, KeyCode::Enter, KeyModifiers::NONE);
        press(&mut files, KeyCode::Down, KeyModifiers::NONE);
        press(&mut files, KeyCode::End, KeyModifiers::NONE);
        press(&mut files, KeyCode::Enter, KeyModifiers::NONE);
        press(&mut files, KeyCode::Char('3'), KeyModifiers::NONE);
        press(&mut files, KeyCode::Char('s'), KeyModifiers::CONTROL);
        let read = || std::fs::read_to_string(root.join("src/a.txt")).unwrap();
        assert_eq!(read(), "one\r\n  two\r\n  3\r\n", "line endings and indentation are kept");

        // Someone else writes it: an untouched file follows.
        std::fs::write(root.join("src/a.txt"), "other\r\n").unwrap();
        files.follow();
        assert_eq!(files.files[0].lines, ["other"]);

        // Changed on both sides: saving asks first.
        press(&mut files, KeyCode::Char('x'), KeyModifiers::NONE);
        std::fs::write(root.join("src/a.txt"), "theirs, longer\r\n").unwrap();
        press(&mut files, KeyCode::Char('s'), KeyModifiers::CONTROL);
        press(&mut files, KeyCode::Char('n'), KeyModifiers::NONE);
        assert_eq!(read(), "theirs, longer\r\n");
        press(&mut files, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert!(!files.files[0].dirty());
        assert_eq!(press(&mut files, KeyCode::Char('e'), KeyModifiers::CONTROL), Outcome::Mention("@src/a.txt ".into()));
        let _ = std::fs::remove_dir_all(root);
    }
}
