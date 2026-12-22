//! `/theme`: the colours of the interface, changed once it is drawn so that every part follows.

use ratatui::buffer::Buffer;
use ratatui::style::Color;

pub(crate) const THEMES: &[&str] = &["default", "light", "mono"];

fn light(color: Color) -> Color {
    match color {
        Color::Rgb(r, g, b) => {
            // Darkened so that it reads on white; pale backgrounds become pale.
            let bright = (u32::from(r) * 3 + u32::from(g) * 6 + u32::from(b)) / 10;
            if bright > 140 {
                Color::Rgb((u16::from(r) * 11 / 20) as u8, (u16::from(g) * 11 / 20) as u8, (u16::from(b) * 11 / 20) as u8)
            } else {
                color
            }
        }
        Color::White => Color::Black,
        other => other,
    }
}

fn mono(color: Color) -> Color {
    match color {
        Color::Rgb(r, g, b) => {
            let grey = ((u32::from(r) * 3 + u32::from(g) * 6 + u32::from(b)) / 10) as u8;
            Color::Rgb(grey, grey, grey)
        }
        other => other,
    }
}

pub(crate) fn apply(theme: &str, buffer: &mut Buffer) {
    for cell in &mut buffer.content {
        match theme {
            "light" => {
                cell.fg = match cell.fg {
                    // What had no colour of its own.
                    Color::Reset => Color::Rgb(30, 34, 42),
                    other => light(other),
                };
                cell.bg = match cell.bg {
                    Color::Reset => Color::Rgb(250, 250, 250),
                    Color::Rgb(r, g, b) if u32::from(r) + u32::from(g) + u32::from(b) < 300 => Color::Rgb(226, 230, 238),
                    other => other,
                };
            }
            "mono" => {
                cell.fg = mono(cell.fg);
                cell.bg = mono(cell.bg);
            }
            _ => return,
        }
    }
}
