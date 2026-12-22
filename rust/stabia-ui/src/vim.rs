//! The prompt line's vim mode: Esc leaves insert mode; h j k l, w b, 0 $, x, D, dd move and cut;
//! i a I A o go back to typing.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Default)]
pub(crate) struct Vim {
    pub on: bool,
    pub normal: bool,
    /// The `d` of `dd` or `dw`, waiting for its second key.
    cut: bool,
}

/// The start of the line the cursor is on, and its end.
fn line(text: &str, cursor: usize) -> (usize, usize) {
    let start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
    let end = text[cursor..].find('\n').map_or(text.len(), |i| cursor + i);
    (start, end)
}

fn next(text: &str, cursor: usize) -> usize {
    text[cursor..].chars().next().map_or(cursor, |c| cursor + c.len_utf8())
}

fn previous(text: &str, cursor: usize) -> usize {
    text[..cursor].char_indices().next_back().map_or(0, |(i, _)| i)
}

/// The start of the next word.
fn word(text: &str, cursor: usize) -> usize {
    let mut seen_space = false;
    for (i, c) in text[cursor..].char_indices() {
        if c.is_whitespace() {
            seen_space = true;
        } else if seen_space {
            return cursor + i;
        }
    }
    text.len()
}

/// The last character of the word the cursor is in, or of the next one.
fn word_end(text: &str, cursor: usize) -> usize {
    let (mut last, mut seen) = (cursor, false);
    for (i, c) in text[cursor..].char_indices().skip(1) {
        if !c.is_whitespace() {
            (last, seen) = (cursor + i, true);
        } else if seen {
            break;
        }
    }
    last
}

fn word_back(text: &str, cursor: usize) -> usize {
    let before = text[..cursor].trim_end();
    before.rfind(char::is_whitespace).map_or(0, |i| next(before, i))
}

impl Vim {
    /// Handles a key of the prompt line; `false` leaves it to the usual editing.
    pub fn key(&mut self, key: KeyEvent, text: &mut String, cursor: &mut usize) -> bool {
        if !self.on || key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return false;
        }
        if !self.normal {
            if key.code == KeyCode::Esc {
                self.normal = true;
                *cursor = previous(text, *cursor).max(line(text, *cursor).0);
                return true;
            }
            return false;
        }
        let KeyCode::Char(c) = key.code else {
            return false;
        };
        let (start, end) = line(text, *cursor);
        if std::mem::take(&mut self.cut) {
            match c {
                'd' => {
                    let through = next(text, end);
                    text.replace_range(start..through, "");
                    *cursor = start.min(text.len());
                }
                '$' => {
                    text.replace_range(*cursor..end, "");
                }
                'w' => {
                    let to = word(text, *cursor);
                    text.replace_range(*cursor..to, "");
                }
                _ => {}
            }
            return true;
        }
        match c {
            'h' => *cursor = previous(text, *cursor).max(start),
            'l' => *cursor = next(text, *cursor).min(end),
            '0' => *cursor = start,
            '^' => *cursor = start + text[start..end].len() - text[start..end].trim_start().len(),
            'e' => *cursor = word_end(text, *cursor),
            'X' if *cursor > start => {
                *cursor = previous(text, *cursor);
                text.remove(*cursor);
            }
            'C' => {
                text.replace_range(*cursor..end, "");
                self.normal = false;
            }
            'S' => {
                text.replace_range(start..end, "");
                *cursor = start;
                self.normal = false;
            }
            '$' => *cursor = end,
            'w' => *cursor = word(text, *cursor),
            'b' => *cursor = word_back(text, *cursor),
            'x' if *cursor < end => {
                text.remove(*cursor);
            }
            'D' => text.replace_range(*cursor..end, ""),
            'd' => self.cut = true,
            'i' => self.normal = false,
            'a' => {
                *cursor = next(text, *cursor).min(end);
                self.normal = false;
            }
            'I' => {
                *cursor = start;
                self.normal = false;
            }
            'A' => {
                *cursor = end;
                self.normal = false;
            }
            'o' => {
                text.insert(end, '\n');
                *cursor = end + 1;
                self.normal = false;
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_edited_in_normal_mode() {
        let mut vim = Vim { on: true, ..Default::default() };
        let (mut text, mut cursor) = ("one two".to_string(), 7);
        let press = |vim: &mut Vim, code, text: &mut String, cursor: &mut usize| {
            vim.key(KeyEvent::new(code, KeyModifiers::NONE), text, cursor)
        };
        assert!(press(&mut vim, KeyCode::Esc, &mut text, &mut cursor) && vim.normal);
        for c in "0dwA".chars() {
            press(&mut vim, KeyCode::Char(c), &mut text, &mut cursor);
        }
        assert_eq!((text.as_str(), cursor, vim.normal), ("two", 3, false));
        let normal = |text: &str, cursor: usize, keys: &str| {
            let (mut text, mut cursor) = (text.to_string(), cursor);
            let mut vim = Vim { on: true, normal: true, ..Default::default() };
            for c in keys.chars() {
                press(&mut vim, KeyCode::Char(c), &mut text, &mut cursor);
            }
            (text, cursor, vim.normal)
        };
        assert_eq!(normal("  ab cd", 0, "^e"), ("  ab cd".into(), 3, true));
        assert_eq!(normal("ab cd", 3, "X"), ("abcd".into(), 2, true));
        assert_eq!(normal("ab cd", 2, "d$"), ("ab".into(), 2, true));
        assert_eq!(normal("ab cd", 2, "C"), ("ab".into(), 2, false));
        assert_eq!(normal("ab cd", 2, "S"), (String::new(), 0, false));
        // Typing is the usual editing again.
        assert!(!press(&mut vim, KeyCode::Char('x'), &mut text, &mut cursor));
    }
}
