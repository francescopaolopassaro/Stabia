//! The list of free providers and models. It lives in files outside the program, so that it
//! can be updated at any time: by hand, by the installer or by the automatic download.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const DEFAULT_CATALOG_URL: &str =
    "https://raw.githubusercontent.com/francescopaolopassaro/kodinn-agent/main/catalog/";
const SCHEMA: u32 = 1;
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const FILES: [&str; 3] = ["index.json", "providers.json", "models.json"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalizedText {
    pub it: Option<String>,
    pub en: Option<String>,
}

impl LocalizedText {
    pub fn get(&self, culture: &str) -> &str {
        let (first, second) = if culture.to_lowercase().starts_with("it") {
            (&self.it, &self.en)
        } else {
            (&self.en, &self.it)
        };
        first.as_deref().or(second.as_deref()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SignupGuide {
    pub url: Option<String>,
    pub key_url: Option<String>,
    pub needs_card: Option<bool>,
    pub needs_phone: Option<bool>,
    pub no_signup: bool,
    pub free: Option<LocalizedText>,
    pub steps: Vec<LocalizedText>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderEntry {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub kind: String,
    pub base_url: Option<String>,
    pub requires_key: bool,
    pub chat: bool,
    pub signup_url: Option<String>,
    pub note: Option<String>,
    pub settings: Option<Vec<String>>,
    pub trust: Option<String>,
    pub access: Option<String>,
    pub warning: Option<LocalizedText>,
    pub signup: Option<SignupGuide>,
}

impl Default for ProviderEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            transport: "openai".into(),
            kind: "chat".into(),
            base_url: None,
            requires_key: true,
            chat: true,
            signup_url: None,
            note: None,
            settings: None,
            trust: None,
            access: None,
            warning: None,
            signup: None,
        }
    }
}

impl ProviderEntry {
    pub fn routable(&self) -> bool {
        self.chat
            && self.kind == "chat"
            && self.transport == "openai"
            && self.base_url.as_deref().is_some_and(|u| !u.trim().is_empty())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelLimits {
    pub rpm: Option<u32>,
    pub rpd: Option<u32>,
    pub tpm: Option<u64>,
    pub tpd: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelEntry {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub intelligence_rank: i64,
    pub speed_rank: i64,
    pub limits: ModelLimits,
    pub context_window: Option<u64>,
    pub vision: bool,
    pub tools: bool,
    pub video: bool,
    pub reasoning: bool,
    pub tools_verified: Option<bool>,
    pub source: Option<String>,
}

impl Default for ModelEntry {
    fn default() -> Self {
        Self {
            provider: String::new(),
            id: String::new(),
            name: String::new(),
            intelligence_rank: 999,
            speed_rank: 999,
            limits: ModelLimits::default(),
            context_window: None,
            vision: false,
            tools: false,
            video: false,
            reasoning: false,
            tools_verified: None,
            source: None,
        }
    }
}

impl ModelEntry {
    pub fn class(&self) -> &'static str {
        if self.tools && self.tools_verified != Some(false) {
            "agentic"
        } else if self.video {
            "video"
        } else if self.vision {
            "vision"
        } else {
            "chat"
        }
    }
}

#[derive(Deserialize)]
struct FileInfo {
    #[serde(default)]
    sha256: String,
}

#[derive(Deserialize)]
struct Index {
    schema: u32,
    version: String,
    #[serde(default)]
    files: BTreeMap<String, FileInfo>,
}

#[derive(Deserialize)]
struct ProvidersFile {
    schema: u32,
    providers: Vec<ProviderEntry>,
}

#[derive(Deserialize)]
struct ModelsFile {
    schema: u32,
    models: Vec<ModelEntry>,
}

#[derive(Debug, Default)]
pub struct Snapshot {
    pub version: String,
    pub providers: Vec<ProviderEntry>,
    pub models: Vec<ModelEntry>,
}

/// Keeps one entry per key, the last one winning, in first-seen order.
fn last_wins<T>(items: Vec<T>, key: impl Fn(&T) -> String) -> Vec<T> {
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<T> = Vec::new();
    for item in items {
        match at.entry(key(&item)) {
            std::collections::hash_map::Entry::Occupied(e) => out[*e.get()] = item,
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(out.len());
                out.push(item);
            }
        }
    }
    out
}

impl Snapshot {
    pub fn parse(index: &str, providers: &str, models: &str) -> Result<Self, String> {
        let bad = |e: serde_json::Error| format!("catalog: {e}");
        let index: Index = serde_json::from_str(index).map_err(bad)?;
        let providers: ProvidersFile = serde_json::from_str(providers).map_err(bad)?;
        let models: ModelsFile = serde_json::from_str(models).map_err(bad)?;
        if [index.schema, providers.schema, models.schema] != [SCHEMA; 3] {
            return Err("catalog: unsupported schema".into());
        }
        if index.version.trim().is_empty() {
            return Err("catalog: no version".into());
        }
        let providers = providers.providers.into_iter().filter(|p| !p.id.is_empty()).collect();
        // Entries without an id cannot be asked for; their providers are read live instead.
        let models = models
            .models
            .into_iter()
            .filter(|m| !m.provider.is_empty() && !m.id.is_empty())
            .collect();
        Ok(Self {
            version: index.version,
            providers: last_wins(providers, |p: &ProviderEntry| p.id.clone()),
            models: last_wins(models, |m: &ModelEntry| format!("{}\0{}", m.provider, m.id)),
        })
    }

    fn read(dir: &Path) -> Result<Self, String> {
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name))
                .map_err(|e| format!("catalog: {}: {e}", dir.join(name).display()))
        };
        Self::parse(&read(FILES[0])?, &read(FILES[1])?, &read(FILES[2])?)
    }

    /// The newest valid catalog among the folders; on equal versions the first one.
    pub fn load(dirs: &[PathBuf]) -> Result<Self, String> {
        let mut best: Option<Self> = None;
        let mut problem = "catalog: no folder".to_string();
        for dir in dirs {
            match Self::read(dir) {
                Ok(found) => {
                    if best.as_ref().is_none_or(|b| compare_versions(&found.version, &b.version).is_gt()) {
                        best = Some(found);
                    }
                }
                Err(e) => {
                    if dir.join(FILES[0]).is_file() {
                        tracing::warn!("free router: {e}");
                    }
                    problem = e;
                }
            }
        }
        best.ok_or(problem)
    }

    pub fn provider(&self, id: &str) -> Option<&ProviderEntry> {
        self.providers.iter().find(|p| p.id == id)
    }

    pub fn models_of<'a>(&'a self, provider: &'a str) -> impl Iterator<Item = &'a ModelEntry> {
        self.models.iter().filter(move |m| m.provider == provider)
    }
}

/// Where the catalog is looked for. The first folder receives the downloads.
pub fn folders(data_dir: &Path) -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os("STABIA_CATALOG_DIR") {
        return vec![dir.into()];
    }
    let mut dirs = vec![data_dir.join("catalog")];
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("catalog")));
    dirs.extend(beside);
    // Running from the sources.
    if cfg!(debug_assertions) {
        dirs.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../catalog"));
    }
    dirs
}

/// Changes whenever a catalog file is written.
pub(crate) fn stamp(dirs: &[PathBuf]) -> Vec<Option<(SystemTime, u64)>> {
    dirs.iter()
        .flat_map(|dir| FILES.map(|name| std::fs::metadata(dir.join(name)).ok()))
        .map(|m| m.and_then(|m| Some((m.modified().ok()?, m.len()))))
        .collect()
}

pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |v: &str| v.split('.').map(|p| p.parse().unwrap_or(0)).collect::<Vec<u64>>();
    let (mut a, mut b) = (parts(a), parts(b));
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a.cmp(&b)
}

#[derive(Debug, Clone, PartialEq)]
pub enum UpdateStatus {
    UpToDate(String),
    Updated(String),
    Failed(String),
}

fn safe_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https" || matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    })
}

async fn get(client: &reqwest::Client, url: String) -> Result<String, String> {
    let mut response = client
        .get(url)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_FILE_BYTES {
            return Err("catalog file too large".into());
        }
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

/// Downloads a newer catalog into `dir`, checking every file against the index's hashes.
pub(crate) async fn download(
    client: &reqwest::Client,
    base_url: &str,
    dir: &Path,
    current: &str,
) -> Result<Option<Snapshot>, String> {
    let base = format!("{}/", base_url.trim_end_matches('/'));
    if !safe_url(&base) {
        return Err("the catalog address is not secure".into());
    }
    let index_text = get(client, format!("{base}{}", FILES[0])).await?;
    let index: Index = serde_json::from_str(&index_text).map_err(|e| e.to_string())?;
    if !compare_versions(&index.version, current).is_gt() {
        return Ok(None);
    }
    let mut contents = vec![index_text];
    for name in &FILES[1..] {
        let expected = index
            .files
            .get(*name)
            .filter(|f| !f.sha256.is_empty())
            .ok_or_else(|| format!("no hash for {name}"))?;
        let text = get(client, format!("{base}{name}")).await?;
        if !format!("{:x}", Sha256::digest(text.as_bytes())).eq_ignore_ascii_case(&expected.sha256) {
            return Err(format!("wrong hash for {name}"));
        }
        contents.push(text);
    }
    let snapshot = Snapshot::parse(&contents[0], &contents[1], &contents[2])?;
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        for (name, text) in FILES.iter().zip(&contents) {
            std::fs::write(dir.join(format!("{name}.tmp")), text)?;
        }
        for name in FILES {
            std::fs::rename(dir.join(format!("{name}.tmp")), dir.join(name))?;
        }
        Ok(())
    };
    write().map_err(|e| e.to_string())?;
    Ok(Some(snapshot))
}
