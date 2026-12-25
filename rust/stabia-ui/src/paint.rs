//! The colours of the screen: a dark backdrop and accents that run from yellow to blue.
//! Applied once everything is drawn, so that every part follows; the logo stays white.

use ratatui::buffer::Buffer;
use ratatui::style::Color;

use crate::view::{ACCENT, CHIP, LINE, SAID};

type Rgb = [u8; 3];

const NIGHT: Rgb = [9, 11, 18];
/// Yellow, through sky, to blue.
const STOPS: [Rgb; 3] = [[255, 205, 40], [110, 205, 235], [70, 120, 255]];

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t.clamp(0.0, 1.0)) as u8)
}

/// The colour at `t` of the way from yellow to blue.
fn run(t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0) * 2.0;
    if t < 1.0 {
        mix(STOPS[0], STOPS[1], t)
    } else {
        mix(STOPS[1], STOPS[2], t - 1.0)
    }
}

fn rgb(c: Rgb) -> Color {
    Color::Rgb(c[0], c[1], c[2])
}

/// `band`: the rows of the header, whose backdrop is stronger.
pub(crate) fn apply(buffer: &mut Buffer, band: u16) {
    let area = buffer.area;
    let (width, height) = (f32::from(area.width.max(2) - 1), f32::from(area.height.max(2) - 1));
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let across = f32::from(x - area.x) / width;
            let down = f32::from(y - area.y) / height;
            let accent = run(across);
            let backdrop = if y - area.y < band {
                // Brighter at the top of the header, fading towards its rule.
                mix(accent, NIGHT, 0.70 + 0.16 * f32::from(y - area.y) / f32::from(band))
            } else {
                // A glow that rises from the bottom, warm on the left and blue on the right.
                mix(NIGHT, accent, 0.03 + 0.13 * down * down)
            };
            let cell = &mut buffer[(x, y)];
            if cell.fg == ACCENT {
                cell.fg = rgb(accent);
            } else if cell.fg == LINE {
                cell.fg = rgb(mix(accent, NIGHT, 0.2));
            }
            cell.bg = match cell.bg {
                Color::Reset => rgb(backdrop),
                c if c == ACCENT => rgb(accent),
                c if c == CHIP => rgb(mix(accent, NIGHT, 0.62)),
                c if c == SAID => rgb(mix(accent, NIGHT, 0.74)),
                other => other,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    #[test]
    fn accents_run_from_yellow_to_blue_and_white_stays() {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 20, 4));
        for x in [0, 19] {
            buffer[(x, 2)].fg = ACCENT;
        }
        buffer[(5, 2)].fg = Color::White;
        apply(&mut buffer, 1);
        assert_eq!((buffer[(0, 2)].fg, buffer[(19, 2)].fg), (rgb(STOPS[0]), rgb(STOPS[2])));
        assert_eq!(buffer[(5, 2)].fg, Color::White);
        assert!(buffer.content.iter().all(|c| c.bg != Color::Reset));
    }
}
