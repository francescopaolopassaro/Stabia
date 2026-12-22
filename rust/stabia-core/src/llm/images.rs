//! Images a prompt names, as `@shot.png` or `@"a folder/shot.png"`.

use std::path::Path;

use super::ImageData;

const MOST_BYTES: u64 = 5 * 1024 * 1024;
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
pub fn named_in(prompt: &str, root: &Path) -> (Vec<ImageData>, Vec<String>) {
    let mut images = Vec::new();
    let mut problems = Vec::new();
    for path in mentions(prompt) {
        let Some(media_type) = media_type(&path) else { continue };
        let file = root.join(&path);
        let Ok(meta) = std::fs::metadata(&file) else { continue };
        if meta.len() > MOST_BYTES {
            problems.push(format!("{path}: larger than 5 MB, not attached"));
        } else if images.len() == MOST_IMAGES {
            problems.push(format!("{path}: only {MOST_IMAGES} images go with a message"));
        } else {
            match std::fs::read(&file) {
                Ok(data) => images.push(ImageData { media_type: media_type.into(), data }),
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
