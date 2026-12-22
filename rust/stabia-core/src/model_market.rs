//! The model market, after Kodinn's `LocalMarket`: GGUF models and decision models from Hugging
//! Face, downloaded into `~/.stabia/models` and checked against their published SHA-256.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Small instruct models worth starting with: name, repository, file.
pub const SUGGESTED: [(&str, &str, &str); 4] = [
    ("qwen2.5-0.5b", "Qwen/Qwen2.5-0.5B-Instruct-GGUF", "qwen2.5-0.5b-instruct-q4_k_m.gguf"),
    ("qwen2.5-1.5b", "Qwen/Qwen2.5-1.5B-Instruct-GGUF", "qwen2.5-1.5b-instruct-q4_k_m.gguf"),
    ("qwen2.5-3b", "Qwen/Qwen2.5-3B-Instruct-GGUF", "qwen2.5-3b-instruct-q4_k_m.gguf"),
    ("qwen2.5-7b", "Qwen/Qwen2.5-7B-Instruct-GGUF", "qwen2.5-7b-instruct-q4_k_m-00001-of-00002.gguf"),
];

#[derive(Debug, Clone)]
pub struct RemoteFile {
    pub path: String,
    pub size: u64,
    pub sha256: Option<String>,
}

pub fn models_folder(home: &Path) -> PathBuf {
    home.join("models")
}

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .user_agent("stabia")
        .build()
        .map_err(|e| e.to_string())
}

/// `owner/name`, nothing that could change the address.
fn valid_repository(repository: &str) -> Result<(), String> {
    let part = |p: &str| !p.is_empty() && p != ".." && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    match repository.split_once('/') {
        Some((owner, name)) if part(owner) && part(name) => Ok(()),
        _ => Err(format!("'{repository}' is not a repository (owner/name)")),
    }
}

async fn json(url: reqwest::Url) -> Result<Value, String> {
    http()?
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())
}

/// GGUF repositories matching `query`, most downloaded first: (repository, downloads).
pub async fn search(query: &str) -> Result<Vec<(String, u64)>, String> {
    let url = reqwest::Url::parse_with_params(
        "https://huggingface.co/api/models",
        [("search", query), ("filter", "gguf"), ("sort", "downloads"), ("limit", "15")],
    )
    .map_err(|e| e.to_string())?;
    let found = json(url).await?;
    Ok(found
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m["id"].as_str()?.to_string(), m["downloads"].as_u64().unwrap_or(0))))
        .collect())
}

/// The files under `folder` of a repository.
pub async fn files(repository: &str, folder: &str) -> Result<Vec<RemoteFile>, String> {
    valid_repository(repository)?;
    let mut address = format!("https://huggingface.co/api/models/{repository}/tree/main");
    if !folder.is_empty() {
        address.push('/');
        address.push_str(folder);
    }
    let url = reqwest::Url::parse_with_params(&address, [("recursive", "true")]).map_err(|e| e.to_string())?;
    let found = json(url).await?;
    Ok(found
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["type"] == "file")
        .filter_map(|f| {
            Some(RemoteFile {
                path: f["path"].as_str()?.to_string(),
                size: f["lfs"]["size"].as_u64().or_else(|| f["size"].as_u64()).unwrap_or(0),
                sha256: f["lfs"]["oid"].as_str().map(str::to_string),
            })
        })
        .collect())
}

/// Fetches one file to `target`, resuming nothing: it is written aside, checked, then renamed.
pub async fn fetch(
    repository: &str,
    path: &str,
    sha256: Option<&str>,
    target: &Path,
    progress: &(dyn Fn(String) + Send + Sync),
) -> Result<(), String> {
    valid_repository(repository)?;
    if target.is_file() {
        return Ok(());
    }
    let parent = target.parent().ok_or("bad path")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let url = format!("https://huggingface.co/{repository}/resolve/main/{path}");
    let mut response = http()?.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.to_string())?;
    let total = response.content_length().unwrap_or(0) / 1_000_000;
    let part = target.with_extension("part");
    let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut digest = Sha256::new();
    let (mut got, mut told) = (0u64, 0u64);
    progress(format!("downloading {path} ({total} MB)"));
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        out.write_all(&chunk).map_err(|e| e.to_string())?;
        digest.update(&chunk);
        got += chunk.len() as u64;
        if got / 100_000_000 > told {
            told = got / 100_000_000;
            progress(format!("{path}: {} of {total} MB", got / 1_000_000));
        }
    }
    let found: String = digest.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if sha256.is_some_and(|wanted| !wanted.eq_ignore_ascii_case(&found)) {
        let _ = std::fs::remove_file(&part);
        return Err(format!("{path}: the download does not match its published checksum"));
    }
    std::fs::rename(&part, target).map_err(|e| e.to_string())
}

/// Downloads a GGUF file (all its parts when split); returns the path of the first.
pub async fn install(home: &Path, repository: &str, file: &str, progress: &(dyn Fn(String) + Send + Sync)) -> Result<PathBuf, String> {
    if !file.to_lowercase().ends_with(".gguf") {
        return Err("only .gguf files are models".into());
    }
    let all = files(repository, "").await?;
    // name-00001-of-00003.gguf has brothers with the same stem.
    let stem = file.split("-00001-of-").next().unwrap_or(file).to_string();
    let wanted: Vec<&RemoteFile> =
        all.iter().filter(|f| f.path == file || (file.contains("-00001-of-") && f.path.starts_with(&stem))).collect();
    if wanted.is_empty() {
        return Err(format!("{repository} has no file '{file}'"));
    }
    let folder = models_folder(home);
    let mut first = None;
    for remote in wanted {
        let name = Path::new(&remote.path).file_name().ok_or("bad file name")?;
        let target = folder.join(name);
        fetch(repository, &remote.path, remote.sha256.as_deref(), &target, progress).await?;
        first.get_or_insert(target);
    }
    first.ok_or_else(|| "nothing downloaded".into())
}

/// The GGUF files on disk: (name, bytes).
pub fn installed(home: &Path) -> Vec<(String, u64)> {
    let mut found: Vec<(String, u64)> = std::fs::read_dir(models_folder(home))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.ends_with(".gguf").then(|| (name, e.metadata().map_or(0, |m| m.len())))
        })
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_repository_name_cannot_change_the_address() {
        assert!(super::valid_repository("Qwen/Qwen2.5-0.5B-Instruct-GGUF").is_ok());
        for bad in ["x", "a/b/c", "../b", "a/..", "a/b?x=1", "a@evil.com/b"] {
            assert!(super::valid_repository(bad).is_err(), "{bad}");
        }
    }
}
