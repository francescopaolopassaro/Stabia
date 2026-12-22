//! The skill market, after Kodinn CLI's: GitHub repositories holding `<folder>/SKILL.md`.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

pub const DEFAULT_REPO: &str = "anthropics/skills";
const MAX_FILES: usize = 200;
const MAX_FILE_BYTES: u64 = 2_000_000;
const MAX_TOTAL_BYTES: u64 = 20_000_000;

#[derive(Debug, Clone)]
pub struct Remote {
    pub name: String,
    pub repo: String,
    /// The folder in the repository, without a trailing slash.
    pub folder: String,
    /// Each file relative to the folder, with its size.
    pub files: Vec<(String, u64)>,
}

/// `owner/repo` from it or from a GitHub URL.
pub fn normalize(input: &str) -> Option<String> {
    let text = input.trim().trim_end_matches('/');
    let text = text.strip_prefix("https://github.com/").unwrap_or(text);
    let mut parts = text.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?.trim_end_matches(".git"));
    let fine = |p: &str| {
        !p.is_empty() && p != ".." && p != "." && p.len() <= 100 && p.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
    };
    (fine(owner) && fine(repo)).then(|| format!("{owner}/{repo}"))
}

/// The repositories the market reads: the default one and the user's.
pub fn repos(home: &Path) -> Vec<String> {
    let mut list = vec![DEFAULT_REPO.to_string()];
    let added = std::fs::read_to_string(home.join("skill-repos.txt")).unwrap_or_default();
    for repo in added.lines().filter_map(normalize) {
        if !list.contains(&repo) {
            list.push(repo);
        }
    }
    list
}

pub fn set_repos(home: &Path, list: &[String]) -> Result<(), String> {
    let added: Vec<&str> = list.iter().map(String::as_str).filter(|r| *r != DEFAULT_REPO).collect();
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    std::fs::write(home.join("skill-repos.txt"), added.join("\n")).map_err(|e| e.to_string())
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("stabia")
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())
}

/// A path that stays inside the folder it is joined to.
fn safe(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.is_empty()
        && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
}

fn skills_in(repo: &str, tree: &Value) -> Vec<Remote> {
    let files: Vec<(&str, u64)> = tree["tree"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["type"] == "blob")
        .filter_map(|e| Some((e["path"].as_str()?, e["size"].as_u64().unwrap_or(0))))
        .collect();
    files
        .iter()
        .filter_map(|(path, _)| path.strip_suffix("/SKILL.md"))
        .filter(|folder| safe(folder))
        .map(|folder| {
            let prefix = format!("{folder}/");
            Remote {
                name: folder.rsplit('/').next().unwrap_or(folder).to_string(),
                repo: repo.to_string(),
                folder: folder.to_string(),
                files: files.iter().filter_map(|(p, s)| Some((p.strip_prefix(&prefix)?.to_string(), *s))).collect(),
            }
        })
        .collect()
}

/// The skills of these repositories, and what could not be read.
pub async fn search(repos: &[String], wanted: &str) -> (Vec<Remote>, Vec<String>) {
    let (mut found, mut problems) = (Vec::new(), Vec::new());
    let client = match client() {
        Ok(client) => client,
        Err(e) => return (found, vec![e]),
    };
    let wanted = wanted.to_lowercase();
    for repo in repos {
        let mut request = client
            .get(format!("https://api.github.com/repos/{repo}/git/trees/HEAD?recursive=1"))
            .header("accept", "application/vnd.github+json");
        if let Ok(token) = std::env::var("GITHUB_TOKEN") {
            request = request.bearer_auth(token);
        }
        let tree = async {
            let response = request.send().await.map_err(|e| e.to_string())?;
            match response.status().as_u16() {
                200 => response.json::<Value>().await.map_err(|e| e.to_string()),
                403 => Err("GitHub rate limit reached; set GITHUB_TOKEN or retry later".into()),
                404 => Err("repository not found".into()),
                code => Err(format!("GitHub answered {code}")),
            }
        };
        match tree.await {
            Ok(tree) => found.extend(skills_in(repo, &tree).into_iter().filter(|s| s.folder.to_lowercase().contains(&wanted))),
            Err(e) => problems.push(format!("{repo}: {e}")),
        }
    }
    (found, problems)
}

/// Downloads a skill into `folder/<name>`, never over one that is there.
pub async fn install(skill: &Remote, folder: &Path) -> Result<PathBuf, String> {
    let target = folder.join(&skill.name);
    if target.exists() {
        return Err(format!("{} is already there: remove it first", target.display()));
    }
    let total: u64 = skill.files.iter().map(|f| f.1).sum();
    if skill.files.len() > MAX_FILES || total > MAX_TOTAL_BYTES || skill.files.iter().any(|f| f.1 > MAX_FILE_BYTES) {
        return Err("the skill is too large to install".into());
    }
    if !safe(&skill.name) || !skill.files.iter().all(|f| safe(&f.0)) {
        return Err("the skill holds a file name that would leave its folder".into());
    }
    let client = client()?;
    let mut fetched = Vec::new();
    for (file, _) in &skill.files {
        let mut url = reqwest::Url::parse("https://raw.githubusercontent.com/").map_err(|e| e.to_string())?;
        url.path_segments_mut()
            .map_err(|()| "bad address")?
            .extend(skill.repo.split('/').chain(["HEAD"]).chain(skill.folder.split('/')).chain(file.split('/')));
        let response = client.get(url).send().await.and_then(reqwest::Response::error_for_status).map_err(|e| e.to_string())?;
        let bytes = response.bytes().await.map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(format!("{file} is too large"));
        }
        fetched.push((file, bytes));
    }
    // All or nothing: nothing is written until everything has arrived.
    for (file, bytes) in fetched {
        let path = target.join(file);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_repository_is_read_as_skills_and_bad_names_are_refused() {
        assert_eq!(normalize("https://github.com/a/b.git").as_deref(), Some("a/b"));
        assert_eq!(normalize("../.."), None);
        assert!(safe("a/b.md") && !safe("../x") && !safe("/x") && !safe("c:x") && !safe("a\\b"));
        let blob = |p: &str| json!({"path": p, "type": "blob", "size": 3});
        let tree = json!({"tree": [blob("skills/pdf/SKILL.md"), blob("skills/pdf/run.py"), blob("skills/readme.md")]});
        let found = skills_in("a/b", &tree);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].name.as_str(), found[0].files.len()), ("pdf", 2));
    }
}
