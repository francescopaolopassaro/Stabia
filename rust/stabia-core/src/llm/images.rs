//! Images a prompt names, as `@shot.png` or `@"a folder/shot.png"`.

use std::path::Path;

use super::ImageData;

/// What is sent: providers refuse larger, and scale down longer sides themselves.
const MOST_BYTES: usize = 5 * 1024 * 1024 / 4 * 3;
const MOST_EDGE: u32 = 1568;
const MOST_FILE: u64 = 50 * 1024 * 1024;
const MOST_IMAGES: usize = 8;

fn media_type(path: &str) -> Option<&'static str> {
    let extension = Path::new(path).extension()?.to_str()?.to_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

/// The paths written after an `@` that names the start of a word.
fn mentions(prompt: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut before = ' ';
    for (at, c) in prompt.char_indices() {
        if c == '@' && (before.is_whitespace() || before == '(') {
            let rest = &prompt[at + 1..];
            let path = match rest.strip_prefix('"') {
                Some(quoted) => quoted.split('"').next().unwrap_or_default(),
                None => rest.split_whitespace().next().unwrap_or_default(),
            };
            let path = path.trim_end_matches([',', '.', ')', ':', ';', '?', '!']);
            if !path.is_empty() {
                found.push(path.to_string());
            }
        }
        before = c;
    }
    found
}

/// The images the prompt names that exist, and why a named one was left out.
/// The picture files the prompt names that exist.
pub fn paths_named_in(prompt: &str, root: &Path) -> Vec<std::path::PathBuf> {
    mentions(prompt).into_iter().filter(|p| media_type(p).is_some()).map(|p| root.join(p)).filter(|p| p.is_file()).take(MOST_IMAGES).collect()
}

/// The bytes to send: the file's own when they are small enough, else scaled down.
fn fitted(data: Vec<u8>, media_type: &'static str) -> Result<ImageData, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let size = image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok());
    let small = data.len() <= MOST_BYTES && size.is_none_or(|(w, h)| w.max(h) <= MOST_EDGE);
    if small {
        return Ok(ImageData { media_type: media_type.into(), data });
    }
    let mut picture = reader.decode().map_err(|e| e.to_string())?;
    let mut edge = MOST_EDGE;
    loop {
        if picture.width().max(picture.height()) > edge {
            picture = picture.resize(edge, edge, image::imageops::FilterType::Triangle);
        }
        let mut out = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        if out.get_ref().len() <= MOST_BYTES {
            return Ok(ImageData { media_type: "image/png".into(), data: out.into_inner() });
        }
        if edge <= 256 {
            return Err("it cannot be made small enough".into());
        }
        edge = edge * 3 / 4;
    }
}

pub fn named_in(prompt: &str, root: &Path) -> (Vec<ImageData>, Vec<String>) {
    let mut images = Vec::new();
    let mut problems = Vec::new();
    for path in mentions(prompt) {
        let Some(media_type) = media_type(&path) else { continue };
        let file = root.join(&path);
        let Ok(meta) = std::fs::metadata(&file) else { continue };
        if meta.len() > MOST_FILE {
            problems.push(format!("{path}: larger than 50 MB, not attached"));
        } else if images.len() == MOST_IMAGES {
            problems.push(format!("{path}: only {MOST_IMAGES} images go with a message"));
        } else {
            match std::fs::read(&file).map_err(|e| e.to_string()).and_then(|data| fitted(data, media_type)) {
                Ok(image) => images.push(image),
                Err(e) => problems.push(format!("{path}: {e}")),
            }
        }
    }
    (images, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_named_in_a_prompt_are_attached_and_nothing_else() {
        let root = std::env::temp_dir().join(format!("stabia-img-{}", std::process::id()));
        std::fs::create_dir_all(root.join("my shots")).unwrap();
        std::fs::write(root.join("a.png"), [1, 2]).unwrap();
        std::fs::write(root.join("my shots/b.JPG"), [3]).unwrap();
        std::fs::write(root.join("secret.txt"), "x").unwrap();
        let (images, problems) = named_in("look at @a.png, @\"my shots/b.JPG\" and @secret.txt me@a.png @missing.png", &root);
        assert_eq!(images.iter().map(|i| i.media_type.as_str()).collect::<Vec<_>>(), ["image/png", "image/jpeg"]);
        assert!(problems.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}
