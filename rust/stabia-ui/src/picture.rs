//! A picture shown in the terminal: two pixels to a cell, as upper half blocks.

use std::path::Path;
use std::sync::Arc;

use image::imageops::FilterType;
use image::RgbaImage;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::parity::Viewer;

const BIGGEST: u64 = 20 * 1024 * 1024;

pub(crate) fn is_picture(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["png", "jpg", "jpeg", "gif", "webp", "bmp"].contains(&e.to_ascii_lowercase().as_str()))
}

/// The viewer of a picture file; `None` when it cannot be read as one.
pub(crate) fn view(path: &Path) -> Option<Viewer> {
    if !is_picture(path) || std::fs::metadata(path).ok()?.len() > BIGGEST {
        return None;
    }
    let mut reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    // A small file can claim a huge picture.
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let picture = reader.decode().ok()?.to_rgba8();
    let title = format!("{} · {}×{}", path.display(), picture.width(), picture.height());
    Some(Viewer { title, lines: Vec::new(), scroll: 0, picture: Some(Arc::new(picture)) })
}

/// Draws the picture in `area`, as large as it fits, never larger than it is.
pub(crate) fn draw(buffer: &mut Buffer, area: Rect, picture: &RgbaImage) {
    let (wide, tall) = (u32::from(area.width), u32::from(area.height) * 2);
    if wide == 0 || tall == 0 || picture.width() == 0 || picture.height() == 0 {
        return;
    }
    let scale = (f64::from(wide) / f64::from(picture.width())).min(f64::from(tall) / f64::from(picture.height())).min(1.0);
    let size = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    let small = image::imageops::resize(picture, size(picture.width()), size(picture.height()), FilterType::Triangle);
    let left = area.x + ((wide - small.width().min(wide)) / 2) as u16;
    let colour = |x: u32, y: u32| {
        (y < small.height()).then(|| small.get_pixel(x, y).0).filter(|p| p[3] > 32).map(|p| Color::Rgb(p[0], p[1], p[2]))
    };
    for row in 0..small.height().div_ceil(2).min(u32::from(area.height)) {
        for column in 0..small.width().min(wide) {
            let cell = &mut buffer[(left + column as u16, area.y + row as u16)];
            match (colour(column, row * 2), colour(column, row * 2 + 1)) {
                (Some(up), Some(down)) => cell.set_symbol("▀").set_fg(up).set_bg(down),
                (Some(up), None) => cell.set_symbol("▀").set_fg(up),
                (None, Some(down)) => cell.set_symbol("▄").set_fg(down),
                (None, None) => cell.set_symbol(" "),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_drawn_two_pixels_to_a_cell() {
        let path = std::env::temp_dir().join(format!("stabia-picture-{}.png", std::process::id()));
        let mut picture = RgbaImage::from_pixel(4, 2, image::Rgba([255, 0, 0, 255]));
        (0..4).for_each(|x| picture.put_pixel(x, 1, image::Rgba([0, 0, 255, 255])));
        picture.save(&path).unwrap();
        let viewer = view(&path).unwrap();
        let mut buffer = Buffer::empty(Rect::new(0, 0, 4, 1));
        draw(&mut buffer, Rect::new(0, 0, 4, 1), viewer.picture.as_deref().unwrap());
        assert_eq!((buffer[(0, 0)].symbol(), buffer[(0, 0)].fg, buffer[(0, 0)].bg), ("▀", Color::Rgb(255, 0, 0), Color::Rgb(0, 0, 255)));
        std::fs::remove_file(&path).unwrap();
        assert!(view(Path::new("a.txt")).is_none());
    }
}
