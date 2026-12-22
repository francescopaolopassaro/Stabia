//! Stored "Always" rules, folder trust and edit modes. Same `permissions.json`
//! layout as Kodinn CLI. Ported from the C# `PermissionRulesStore` and `FolderIdentity`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::paths::real_path;
use super::{EditMode, PermissionKind, TrustState};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Rule {
    pub scope: String,
    pub kind: PermissionKind,
    pub pattern: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StoredFile {
    #[serde(default)]
    rules: Vec<Rule>,
    #[serde(default)]
    trust: BTreeMap<String, TrustState>,
    #[serde(default)]
    edit_modes: BTreeMap<String, EditMode>,
}

#[derive(Default)]
struct State {
    file: StoredFile,
    // What this process changed, so that a merge with the file does not undo it.
    removed: HashSet<Rule>,
    own_trust: HashSet<String>,
    own_modes: HashSet<String>,
    load_failed: bool,
}

pub struct PermissionRulesStore {
    /// `None` keeps everything in memory.
    path: Option<PathBuf>,
    state: Mutex<State>,
}

/// The name a folder's trust and rules are filed under: its real path and creation
/// time, so that a different folder later made at the same path inherits nothing.
pub fn scope_for(folder: &Path) -> String {
    let real = real_path(Path::new("."), folder);
    let path = real.display().to_string();
    match std::fs::metadata(&real).and_then(|m| m.created()) {
        Ok(created) => {
            let created: DateTime<Utc> = created.into();
            format!("{path}#{}", created.format("%Y%m%dT%H%M%S"))
        }
        Err(_) => path,
    }
}

fn read(path: &Path) -> Result<StoredFile, ()> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|_| ()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(StoredFile::default()),
        Err(_) => Err(()),
    }
}

fn matches_pattern(pattern: &str, subject: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        return subject.starts_with(prefix);
    }
    if pattern.ends_with(['/', '\\']) {
        let fold = |s: &str| {
            let s = s.replace('\\', "/");
            if cfg!(any(windows, target_os = "macos")) {
                s.to_lowercase()
            } else {
                s
            }
        };
        return fold(subject).starts_with(&fold(pattern));
    }
    subject == pattern
}

impl PermissionRulesStore {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut state = State::default();
        match read(&path) {
            Ok(file) => state.file = file,
            Err(()) => state.load_failed = true,
        }
        Self {
            path: Some(path),
            state: Mutex::new(state),
        }
    }

    pub fn in_memory() -> Self {
        Self {
            path: None,
            state: Mutex::default(),
        }
    }

    /// Set when the file could not be read and was treated as empty.
    pub fn load_failed(&self) -> bool {
        self.lock().load_failed
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn matches(&self, folder: &Path, kind: PermissionKind, subject: &str) -> bool {
        let scope = scope_for(folder);
        self.lock()
            .file
            .rules
            .iter()
            .any(|r| r.scope == scope && r.kind == kind && matches_pattern(&r.pattern, subject))
    }

    pub fn rules_for(&self, folder: &Path) -> Vec<Rule> {
        let scope = scope_for(folder);
        let state = self.lock();
        state.file.rules.iter().filter(|r| r.scope == scope).cloned().collect()
    }

    pub fn add(&self, folder: &Path, kind: PermissionKind, pattern: &str) -> std::io::Result<()> {
        let rule = Rule {
            scope: scope_for(folder),
            kind,
            pattern: pattern.to_string(),
        };
        let mut state = self.lock();
        state.removed.remove(&rule);
        if !state.file.rules.contains(&rule) {
            state.file.rules.push(rule);
        }
        self.save(&mut state)
    }

    pub fn remove(&self, folder: &Path, kind: PermissionKind, pattern: &str) -> std::io::Result<bool> {
        let rule = Rule {
            scope: scope_for(folder),
            kind,
            pattern: pattern.to_string(),
        };
        let mut state = self.lock();
        let before = state.file.rules.len();
        state.file.rules.retain(|r| r != &rule);
        if state.file.rules.len() == before {
            return Ok(false);
        }
        state.removed.insert(rule);
        self.save(&mut state).map(|()| true)
    }

    pub fn trust(&self, folder: &Path) -> TrustState {
        let scope = scope_for(folder);
        // Without a creation time an existing folder cannot be told from a replacement.
        if !scope.contains('#') && folder.is_dir() {
            return TrustState::Unknown;
        }
        self.lock().file.trust.get(&scope).copied().unwrap_or_default()
    }

    pub fn set_trust(&self, folder: &Path, trust: TrustState) -> std::io::Result<()> {
        let scope = scope_for(folder);
        let mut state = self.lock();
        state.file.trust.insert(scope.clone(), trust);
        state.own_trust.insert(scope);
        self.save(&mut state)
    }

    pub fn edit_mode(&self, folder: &Path) -> Option<EditMode> {
        self.lock().file.edit_modes.get(&scope_for(folder)).copied()
    }

    pub fn set_edit_mode(&self, folder: &Path, mode: EditMode) -> std::io::Result<()> {
        let scope = scope_for(folder);
        let mut state = self.lock();
        state.file.edit_modes.insert(scope.clone(), mode);
        state.own_modes.insert(scope);
        self.save(&mut state)
    }

    /// Merges with what other processes wrote, then replaces the file in one step.
    fn save(&self, state: &mut State) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        if std::mem::take(&mut state.load_failed) && path.exists() {
            let _ = std::fs::copy(path, path.with_extension("json.bad"));
        }
        if let Ok(disk) = read(path) {
            for rule in disk.rules {
                if !state.removed.contains(&rule) && !state.file.rules.contains(&rule) {
                    state.file.rules.push(rule);
                }
            }
            for (scope, trust) in disk.trust {
                if !state.own_trust.contains(&scope) {
                    state.file.trust.insert(scope, trust);
                }
            }
            for (scope, mode) in disk.edit_modes {
                if !state.own_modes.contains(&scope) {
                    state.file.edit_modes.insert(scope, mode);
                }
            }
        }
        let tmp = dir.join(format!(".permissions.{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, serde_json::to_string_pretty(&state.file)?)?;
        std::fs::rename(&tmp, path)
    }
}
