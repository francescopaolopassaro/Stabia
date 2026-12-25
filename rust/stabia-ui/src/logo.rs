//! The bee emblem and the STABIA wordmark, drawn from their pictures with block characters,
//! and the entrance in which glyphs fly in to form the name.

use std::sync::OnceLock;

use image::GrayImage;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

/// White, so that the light theme turns it black.
pub(crate) const INK: Color = Color::White;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Art {
    Mark,
    Word,
}

fn picture(art: Art) -> &'static GrayImage {
    static MARK: OnceLock<GrayImage> = OnceLock::new();
    static WORD: OnceLock<GrayImage> = OnceLock::new();
    let (cell, bytes): (_, &[u8]) = match art {
        Art::Mark => (&MARK, include_bytes!("../assets/mark.png")),
        Art::Word => (&WORD, include_bytes!("../assets/wordmark.png")),
    };
    cell.get_or_init(|| image::load_from_memory(bytes).expect("built in").to_luma8())
}

/// Whether the terminal draws the 2 x 3 blocks; `STABIA_GLYPHS=sextants|blocks` decides by hand.
fn sextants() -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    *KNOWN.get_or_init(|| {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        match var("STABIA_GLYPHS").as_str() {
            "sextants" => true,
            "blocks" => false,
            // The old Windows console, the Linux console and Apple's Terminal lack them.
            _ if cfg!(windows) => !var("WT_SESSION").is_empty() || !var("TERM_PROGRAM").is_empty(),
            _ => var("TERM") != "linux" && var("TERM_PROGRAM") != "Apple_Terminal",
        }
    })
}

/// The character with these pixels lit: bit 0 top left, bit 1 top right, then downwards.
fn sextant(bits: u32) -> char {
    match bits {
        0 => ' ',
        21 => '▌',
        42 => '▐',
        63 => '█',
        n => char::from_u32(0x1FB00 + n - 1 - u32::from(n > 21) - u32::from(n > 42)).unwrap_or('█'),
    }
}

/// The cells of the drawing, as large as `cols` x `rows` allow and centred: column, row, character.
pub(crate) fn cells(art: Art, cols: u16, rows: u16) -> Vec<(u16, u16, char)> {
    cells_as(art, cols, rows, sextants())
}

fn cells_as(art: Art, cols: u16, rows: u16, fine: bool) -> Vec<(u16, u16, char)> {
    let image = picture(art);
    // Pixels of a cell: across and down. A cell is about 10 wide and 21 tall.
    let (across, down) = if fine { (2usize, 3usize) } else { (1, 2) };
    let (width, height) = (usize::from(cols) * across, usize::from(rows) * down);
    let (pixel_w, pixel_h) = (10.0 / across as f32, 21.0 / down as f32);
    let scale = (f32::from(cols) * 10.0 / image.width() as f32).min(f32::from(rows) * 21.0 / image.height() as f32);
    let shown_w = ((image.width() as f32 * scale / pixel_w).round() as usize).min(width);
    let shown_h = ((image.height() as f32 * scale / pixel_h).round() as usize).min(height);
    if shown_w == 0 || shown_h == 0 {
        return Vec::new();
    }
    let (left, top) = ((width - shown_w) / 2, (height - shown_h) / 2);
    let threshold = if fine { 0.36 } else { 0.3 };
    // How much of the picture under a pixel of the screen is drawn.
    let lit = |x: usize, y: usize| {
        let (Some(x), Some(y)) = (x.checked_sub(left), y.checked_sub(top)) else {
            return false;
        };
        if x >= shown_w || y >= shown_h {
            return false;
        }
        let span = |at: usize, shown: usize, size: u32| {
            let from = at as u32 * size / shown as u32;
            from..((at as u32 + 1) * size / shown as u32).max(from + 1).min(size)
        };
        let (xs, ys) = (span(x, shown_w, image.width()), span(y, shown_h, image.height()));
        let count = xs.len() * ys.len();
        let sum: u32 = ys.flat_map(|y| xs.clone().map(move |x| u32::from(image.get_pixel(x, y).0[0]))).sum();
        sum as f32 > threshold * 255.0 * count as f32
    };
    let mut found = Vec::new();
    for row in 0..rows {
        for column in 0..cols {
            let (x, y) = (usize::from(column) * across, usize::from(row) * down);
            let symbol = if fine {
                let bits = (0..6).filter(|i| lit(x + i % 2, y + i / 2)).fold(0, |bits, i| bits | 1 << i);
                sextant(bits)
            } else {
                match (lit(x, y), lit(x, y + 1)) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                }
            };
            if symbol != ' ' {
                found.push((column, row, symbol));
            }
        }
    }
    found
}

fn put(buffer: &mut Buffer, x: u16, y: u16, symbol: char, color: Color) {
    if let Some(cell) = buffer.cell_mut((x, y)) {
        cell.set_char(symbol).set_style(Style::new().fg(color));
    }
}

/// Draws the logo in `area`.
pub(crate) fn render(buffer: &mut Buffer, art: Art, area: Rect, color: Color) {
    for (column, row, symbol) in cells(art, area.width, area.height) {
        put(buffer, area.x + column, area.y + row, symbol, color);
    }
}

/// The same number for the same two, scattered enough to place a glyph.
fn scatter(n: usize, salt: u32) -> u32 {
    let mut x = (n as u32).wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^ (x >> 13)
}

/// The drawing being formed, `seconds` after it began: each cell is a glyph that flies from somewhere
/// on the screen to its place, left to right, and settles there.
pub(crate) fn assemble(buffer: &mut Buffer, art: Art, area: Rect, seconds: f32, accent: Color) {
    const GLYPHS: &[u8] = b"01{}[]<>/\\=+*#$%&;:?!";
    const FLIGHT: f32 = 0.8;
    let screen = buffer.area;
    for (n, (column, row, symbol)) in cells(art, area.width, area.height).into_iter().enumerate() {
        let wait = f32::from(column) / f32::from(area.width.max(1)) * 0.6 + (scatter(n, 1) % 100) as f32 / 400.0;
        let t = (seconds - wait) / FLIGHT;
        if t <= 0.0 {
            continue;
        }
        let (x, y) = (area.x + column, area.y + row);
        if t >= 1.0 {
            // A flash of the accent on arrival.
            put(buffer, x, y, symbol, if t < 1.3 { accent } else { INK });
            continue;
        }
        let ease = 1.0 - (1.0 - t).powi(3);
        let way = |from: u16, to: u16| (f32::from(from) + (f32::from(to) - f32::from(from)) * ease).round() as u16;
        let from_x = screen.x + (scatter(n, 2) % u32::from(screen.width.max(1))) as u16;
        let from_y = screen.y + (scatter(n, 3) % u32::from(screen.height.max(1))) as u16;
        // The glyph changes while it flies.
        let glyph = GLYPHS[scatter(n, 4 + (seconds * 14.0) as u32) as usize % GLYPHS.len()];
        let color = if t > 0.6 { accent } else { Color::Rgb(112, 120, 134) };
        put(buffer, way(from_x, x), way(from_y, y), char::from(glyph), color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logo_shows_at_its_sizes() {
        for fine in [true, false] {
            for (art, cols, rows) in [(Art::Mark, 13, 5), (Art::Mark, 30, 10), (Art::Word, 52, 3)] {
                let found = cells_as(art, cols, rows, fine);
                assert!(found.len() > 20, "{art:?} {cols}x{rows}");
                assert!(found.iter().all(|c| c.0 < cols && c.1 < rows));
            }
        }
        assert!(cells_as(Art::Mark, 0, 0, true).is_empty());
    }

    #[test]
    fn every_pattern_has_its_character() {
        let all: std::collections::BTreeSet<char> = (0..64).map(sextant).collect();
        assert_eq!(all.len(), 64);
        assert_eq!((sextant(1), sextant(22), sextant(62)), ('\u{1FB00}', '\u{1FB14}', '\u{1FB3B}'));
    }

    #[test]
    fn the_glyphs_end_up_as_the_drawing() {
        let area = Rect::new(4, 2, 52, 3);
        let screen = Rect::new(0, 0, 60, 8);
        let (mut formed, mut drawn) = (Buffer::empty(screen), Buffer::empty(screen));
        assemble(&mut formed, Art::Word, area, 3.0, Color::Yellow);
        render(&mut drawn, Art::Word, area, INK);
        assert_eq!(formed, drawn);
    }
}
