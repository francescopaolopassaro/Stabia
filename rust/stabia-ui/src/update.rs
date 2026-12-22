//! Stabia keeps itself up to date from the releases on GitHub.
//!
//! A release carries one file per platform, named `stabia-<os>-<arch>`, and `SHA256SUMS`.
//! The sums protect against a damaged download, not against a taken-over GitHub account.

use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};
use stabia_core::free_router::catalog::compare_versions;
use tokio::sync::mpsc;

use crate::app::Msg;

const LATEST: &str = "https://api.github.com/repos/francescopaolopassaro/Stabia/releases/latest";
const SUMS: &str = "SHA256SUMS";

fn asset_name() -> String {
    format!("stabia-{}-{}{}", std::env::consts::OS, std::env::consts::ARCH, std::env::consts::EXE_SUFFIX)
}

#[derive(Debug, PartialEq)]
struct Release {
    version: String,
    binary: String,
    sums: String,
}

/// The release described by GitHub's answer, if it is newer and has a build for this platform.
fn newer(answer: &serde_json::Value, current: &str, asset: &str) -> Option<Release> {
    let version = answer["tag_name"].as_str()?.trim_start_matches('v').to_string();
    if !compare_versions(&version, current).is_gt() {
        return None;
    }
    let url = |name: &str| {
        answer["assets"].as_array()?.iter().find(|a| a["name"] == name)?["browser_download_url"]
            .as_str()
            .filter(|u| u.starts_with("https://github.com/"))
            .map(str::to_string)
    };
    Some(Release { binary: url(asset)?, sums: url(SUMS)?, version })
}

fn expected_sum<'a>(sums: &'a str, asset: &str) -> Option<&'a str> {
    sums.lines().find_map(|l| {
        let (sum, name) = l.split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == asset).then_some(sum)
    })
}

/// Puts `bytes` where the running program is. A running file can be renamed, not overwritten.
fn replace(program: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let fresh = program.with_extension("new");
    std::fs::write(&fresh, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755))?;
    }
    if cfg!(windows) {
        let old = program.with_extension("old");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(program, &old)?;
        if let Err(e) = std::fs::rename(&fresh, program) {
            std::fs::rename(&old, program)?;
            return Err(e);
        }
        return Ok(());
    }
    std::fs::rename(&fresh, program)
}

/// Looks for a newer release and installs it. `Ok(None)` when there is nothing newer.
pub async fn update() -> Result<Option<String>, String> {
    let text = |e: reqwest::Error| e.to_string();
    let client = reqwest::Client::builder()
        .user_agent("stabia")
        .timeout(Duration::from_secs(120))
        .https_only(true)
        .build()
        .map_err(text)?;
    let answer = client.get(LATEST).send().await.map_err(text)?;
    // No release published yet.
    if answer.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let answer: serde_json::Value = answer.error_for_status().map_err(text)?.json().await.map_err(text)?;
    let asset = asset_name();
    let Some(release) = newer(&answer, env!("CARGO_PKG_VERSION"), &asset) else {
        return Ok(None);
    };
    let get = |url: String| {
        let request = client.get(url);
        async move { request.send().await?.error_for_status()?.bytes().await }
    };
    let sums = get(release.sums).await.map_err(text)?;
    let binary = get(release.binary).await.map_err(text)?;
    let sums = String::from_utf8_lossy(&sums);
    let expected = expected_sum(&sums, &asset).ok_or("the release has no checksum for this platform")?;
    if !format!("{:x}", Sha256::digest(&binary)).eq_ignore_ascii_case(expected) {
        return Err("the downloaded file does not match its checksum".into());
    }
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    replace(&program, &binary).map_err(|e| format!("could not replace {}: {e}", program.display()))?;
    Ok(Some(release.version))
}

/// At start, quietly: only a new version, or a failed install, is worth a line.
pub(crate) fn in_background(tx: mpsc::UnboundedSender<Msg>) {
    // A build from the sources is not to be replaced.
    if cfg!(debug_assertions) {
        return;
    }
    if let Ok(program) = std::env::current_exe() {
        let _ = std::fs::remove_file(program.with_extension("old"));
    }
    tokio::spawn(async move {
        match update().await {
            Ok(Some(version)) => {
                let _ = tx.send(Msg::Info(format!("Stabia {version} installed: restart to use it.")));
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("update: {e}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_newer_release_with_this_platform_is_taken() {
        let base = "https://github.com/x/y/releases/download/v0.2.0";
        let answer = serde_json::json!({"tag_name": "v0.2.0", "assets": [
            {"name": "stabia-test", "browser_download_url": format!("{base}/stabia-test")},
            {"name": "SHA256SUMS", "browser_download_url": format!("{base}/SHA256SUMS")},
        ]});
        assert_eq!(newer(&answer, "0.1.0", "stabia-test").unwrap().version, "0.2.0");
        assert!(newer(&answer, "0.2.0", "stabia-test").is_none());
        assert!(newer(&answer, "0.1.0", "stabia-other").is_none());
        assert_eq!(expected_sum("abc  stabia-x\ndef *stabia-test\n", "stabia-test"), Some("def"));
    }

    #[test]
    fn the_program_is_replaced() {
        let path = std::env::temp_dir().join(format!("stabia-update-{}.exe", std::process::id()));
        std::fs::write(&path, "old").unwrap();
        replace(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let _ = std::fs::remove_file(path.with_extension("old"));
        let _ = std::fs::remove_file(path);
    }
}
