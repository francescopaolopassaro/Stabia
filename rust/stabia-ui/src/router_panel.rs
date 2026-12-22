//! `/freerouter panel`: the connected keys, changed with one key press each.

use crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;
use stabia_core::free_router::{FreeRouter, RouteStrategy};

#[derive(Debug, Default)]
pub(crate) struct RouterPanel {
    pub selected: usize,
    /// The key waiting for a second `d`.
    doomed: Option<String>,
}

/// What the panel asks of the program.
pub(crate) enum Outcome {
    Stay,
    Close,
    /// Close and run this command.
    Run(&'static str),
    Failed(String),
}

impl RouterPanel {
    pub fn key(&mut self, code: KeyCode, router: &FreeRouter) -> Outcome {
        let keys = router.keys();
        self.selected = self.selected.min(keys.len().saturating_sub(1));
        let here = keys.get(self.selected);
        let doomed = self.doomed.take();
        let done = match code {
            KeyCode::Esc | KeyCode::Char('q') => return Outcome::Close,
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                Ok(())
            }
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(keys.len().saturating_sub(1));
                Ok(())
            }
            KeyCode::Char(' ') | KeyCode::Enter => match here {
                Some(key) => router.set_key_enabled(&key.id, !key.enabled),
                None => Ok(()),
            },
            KeyCode::Char('d') | KeyCode::Delete => match here {
                Some(key) if doomed.as_deref() == Some(key.id.as_str()) => router.remove_key(&key.id),
                Some(key) => {
                    self.doomed = Some(key.id.clone());
                    Ok(())
                }
                None => Ok(()),
            },
            KeyCode::Char('o') => router.set_enabled(!router.enabled()),
            KeyCode::Char('s') => router.set_strategy(match router.strategy() {
                RouteStrategy::Intelligence => RouteStrategy::Speed,
                RouteStrategy::Speed => RouteStrategy::Balanced,
                RouteStrategy::Balanced => RouteStrategy::Intelligence,
            }),
            KeyCode::Char('a') => return Outcome::Run("/freerouter wizard"),
            KeyCode::Char('u') => return Outcome::Run("/freerouter update"),
            KeyCode::Char('t') => return Outcome::Run("/freerouter test"),
            _ => Ok(()),
        };
        match done {
            Ok(()) => Outcome::Stay,
            Err(why) => Outcome::Failed(why),
        }
    }

    pub fn draw(&self, frame: &mut Frame, router: &FreeRouter) {
        let area: Rect = frame.area();
        let keys = router.keys();
        let selected = self.selected.min(keys.len().saturating_sub(1));
        let mut lines = vec![
            Line::from(format!(
                "Router {} · strategy {}",
                if router.enabled() { "on" } else { "off" },
                router.strategy().name()
            )),
            Line::default(),
        ];
        if keys.is_empty() {
            lines.push(Line::from("No key yet: a adds a free provider."));
        }
        // The keys themselves are never shown.
        let rows = usize::from(area.height.saturating_sub(5)).max(1);
        let first = selected.saturating_sub(rows - 1);
        for (i, key) in keys.iter().enumerate().skip(first).take(rows) {
            let mark = if key.enabled { "●" } else { "○" };
            let label = if key.label.is_empty() { &key.id } else { &key.label };
            let only = if key.models.is_empty() { String::new() } else { format!(" · {} models only", key.models.len()) };
            let again = if self.doomed.as_deref() == Some(key.id.as_str()) { "   d again removes it" } else { "" };
            let line = Line::from(format!("{mark} {:<16} {label}{only}{again}", key.provider));
            lines.push(if i == selected { line.style(Style::new().add_modifier(Modifier::REVERSED)) } else { line });
        }
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(" Free Router ")
            .title_bottom(" ↑↓ · Space on/off · a add · d remove · s strategy · o router · t test · u update · Esc ");
        frame.render_widget(Clear, area);
        frame.render_widget(Paragraph::new(lines).block(block), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn a_key_is_switched_and_removed_only_on_the_second_press() {
        let dir = std::env::temp_dir().join(format!("stabia-panel-{}", std::process::id()));
        let router = FreeRouter::open(&dir).unwrap();
        router.import_key("groq", "made-up-secret", Default::default(), "mine", true, Vec::new()).unwrap();
        let mut panel = RouterPanel::default();
        panel.key(KeyCode::Char(' '), &router);
        assert!(!router.keys()[0].enabled);
        let mut terminal = Terminal::new(TestBackend::new(90, 12)).unwrap();
        terminal.draw(|frame| panel.draw(frame, &router)).unwrap();
        let shown: String = terminal.backend().buffer().content.iter().map(|c| c.symbol()).collect();
        assert!(shown.contains("groq") && shown.contains("mine") && !shown.contains("made-up-secret"), "{shown}");
        panel.key(KeyCode::Char('d'), &router);
        panel.key(KeyCode::Up, &router);
        panel.key(KeyCode::Char('d'), &router);
        assert_eq!(router.keys().len(), 1, "another key press cancels");
        panel.key(KeyCode::Char('d'), &router);
        assert!(router.keys().is_empty());
        assert!(matches!(panel.key(KeyCode::Esc, &router), Outcome::Close));
        let _ = std::fs::remove_dir_all(dir);
    }
}
