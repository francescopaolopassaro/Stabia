//! An image on the clipboard, kept as a file the prompt can name.

use std::path::{Path, PathBuf};

/// Writes the clipboard's image as a PNG under `folder`.
pub(crate) fn save_image(folder: &Path) -> Result<PathBuf, String> {
    let image = arboard::Clipboard::new()
        .and_then(|mut c| c.get_image())
        .map_err(|_| "there is no image on the clipboard".to_string())?;
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let file = folder.join(format!("pasted-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S%.3f")));
    let out = std::io::BufWriter::new(std::fs::File::create(&file).map_err(|e| e.to_string())?);
    let size = |n: usize| u32::try_from(n).map_err(|_| "the image is too large".to_string());
    let mut encoder = png::Encoder::new(out, size(image.width)?, size(image.height)?);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&image.bytes).map_err(|e| e.to_string())?;
    Ok(file)
}
