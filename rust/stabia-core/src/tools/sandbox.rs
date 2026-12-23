//! Shell commands run contained with bubblewrap, after Kodinn CLI: the file system read-only, the
//! project and the caches writable, the places that hold credentials seen empty. Linux only, as
//! there; elsewhere commands run as they are and `/sandbox` says so.
//!
//! The settings are the user's own (`~/.stabia/sandbox.json`): nothing a project brings can widen
//! them.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxSettings {
    pub enabled: bool,
    pub network: bool,
    /// Writable besides the project and the caches; `~/` is the home folder.
    pub writable: Vec<String>,
    /// Seen empty besides the built-in list.
    pub hidden: Vec<String>,
    /// Contained commands run without asking.
    pub auto_allow: bool,
}

impl Default for SandboxSettings {
    fn default() -> Self {
        Self { enabled: false, network: true, writable: Vec::new(), hidden: Vec::new(), auto_allow: false }
    }
}

const CACHES: &[&str] = &[".cache", ".nuget/packages", ".npm", ".cargo/registry", ".cargo/git", "go/pkg/mod", ".m2/repository", ".gradle/caches", ".local/share/pnpm", ".yarn"];

const SECRETS: &[&str] = &[
    ".stabia", ".ssh", ".aws", ".gnupg", ".azure", ".kube", ".docker/config.json", ".netrc", ".git-credentials",
    ".config/gh", ".config/hub", ".config/gcloud", ".npmrc", ".pypirc", ".pgpass", ".my.cnf", ".vault-token",
    ".password-store", ".cargo/credentials", ".cargo/credentials.toml", ".claude/.credentials.json", ".codex/auth.json",
    ".nuget/NuGet/NuGet.Config", ".config/NuGet/NuGet.Config",
];

fn file(home: &Path) -> PathBuf {
    home.join(".stabia").join("sandbox.json")
}

fn user_home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

pub fn load() -> SandboxSettings {
    std::fs::read_to_string(file(&user_home())).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save(settings: &SandboxSettings) -> Result<(), String> {
    let path = file(&user_home());
    std::fs::create_dir_all(path.parent().ok_or("no home folder")?).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// bubblewrap, when this system can use it.
pub fn bubblewrap() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("bwrap")).find(|p| p.is_file())
}

/// The bubblewrap arguments, up to and including `--`. Later mounts win, so: everything read-only,
/// then what may be written, then the secrets hidden over it.
fn arguments(settings: &SandboxSettings, home: &Path, root: &Path, folder: &Path) -> Vec<OsString> {
    let expand = |p: &String| match p.strip_prefix("~/") {
        Some(rest) => Some(home.join(rest)),
        None => Some(PathBuf::from(p)).filter(|p| p.is_absolute()),
    };
    let mut args: Vec<OsString> = ["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"].map(Into::into).into();
    let writable = [root.to_path_buf(), PathBuf::from("/tmp")]
        .into_iter()
        .chain(CACHES.iter().map(|c| home.join(c)))
        .chain(settings.writable.iter().filter_map(expand));
    for path in writable.filter(|p| p.exists()) {
        args.extend(["--bind".into(), path.clone().into(), path.into()]);
    }
    let hidden = SECRETS.iter().map(|s| home.join(s)).chain(settings.hidden.iter().filter_map(expand));
    for path in hidden {
        if path.is_dir() {
            args.extend(["--tmpfs".into(), path.into()]);
        } else if path.is_file() {
            args.extend(["--ro-bind".into(), "/dev/null".into(), path.into()]);
        }
    }
    args.extend(["--unshare-pid".into(), "--new-session".into()]);
    if !settings.network {
        args.push("--unshare-net".into());
    }
    args.extend(["--chdir".into(), folder.into(), "--".into()]);
    args
}

/// The program and arguments that run `program args` in `folder` under the user's sandbox, or as
/// they are when it is off or unavailable.
pub fn wrap(program: PathBuf, args: Vec<String>, root: &Path, folder: &Path) -> (PathBuf, Vec<String>) {
    let settings = load();
    let Some(bwrap) = bubblewrap().filter(|_| settings.enabled) else {
        return (program, args);
    };
    let mut all: Vec<String> = arguments(&settings, &user_home(), root, folder).iter().map(|a| a.to_string_lossy().into_owned()).collect();
    // A contained command is not handed the user's secrets, in its environment either.
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy().into_owned();
        if secret_variable(&name) {
            all.extend(["--unsetenv".to_string(), name]);
        }
    }
    all.push(program.to_string_lossy().into_owned());
    all.extend(args);
    (bwrap, all)
}

/// A variable that carries a secret, or a way to the user's own session.
fn secret_variable(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    ["_API_KEY", "_APIKEY", "_KEY", "_TOKEN", "_PWD", "_CREDENTIALS"].iter().any(|end| upper.ends_with(end))
        || ["SECRET", "PASSWORD"].iter().any(|word| upper.contains(word))
        || upper.starts_with("AWS_")
        || ["DATABASE_URL", "DBUS_SESSION_BUS_ADDRESS", "SSH_AUTH_SOCK", "TMUX", "TMUX_PANE", "DISPLAY", "WAYLAND_DISPLAY"].contains(&upper.as_str())
}

/// Set when a contained command changed what runs later, outside the sandbox.
static TAMPERED: AtomicBool = AtomicBool::new(false);

/// Whether a command contained here may run without asking.
pub fn allows() -> bool {
    let settings = load();
    settings.enabled && settings.auto_allow && bubblewrap().is_some() && !TAMPERED.load(Ordering::SeqCst)
}

/// `/sandbox review`: the user has looked, contained commands may run without asking again.
pub fn reviewed() {
    TAMPERED.store(false, Ordering::SeqCst);
}

/// What in the project runs later by itself: git's configuration and hooks, and Stabia's own.
pub fn watched(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<PathBuf> = [".git", ".git/config", ".git/commondir", ".git/gitdir", ".gitmodules", ".stabia/hooks.json", ".stabia/mcp.json"].iter().map(|f| root.join(f)).collect();
    for folder in [".git/hooks", ".stabia/commands", ".stabia/agents", ".stabia/skills"] {
        files.extend(std::fs::read_dir(root.join(folder)).into_iter().flatten().flatten().map(|e| e.path()));
    }
    files.sort();
    files.into_iter().filter_map(|f| std::fs::read(&f).ok().map(|bytes| (f, bytes))).collect()
}

/// Compares with what was there before the command; a difference ends the running without asking.
pub fn check_after(root: &Path, before: &[(PathBuf, Vec<u8>)]) -> bool {
    let changed = watched(root) != before;
    if changed {
        TAMPERED.store(true, Ordering::SeqCst);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Linux with bubblewrap: `cargo test -p stabia-core --lib contained -- --ignored`.
    #[test]
    #[ignore = "needs bubblewrap"]
    fn a_contained_command_writes_the_project_and_not_the_home_secrets() {
        let base = PathBuf::from("/var/tmp").join(format!("stabia-sandbox-{}", uuid::Uuid::new_v4()));
        let (home, root) = (base.join("home"), base.join("project"));
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(home.join(".ssh/id"), "secret").unwrap();
        let script = format!(
            "echo ok > {r}/inside; ls {h}/.ssh; echo no > {h}/outside && echo WROTE",
            r = root.display(),
            h = home.display()
        );
        let settings = SandboxSettings { enabled: true, ..Default::default() };
        let out = std::process::Command::new(bubblewrap().expect("bwrap"))
            .args(arguments(&settings, &home, &root, &root))
            .args(["/bin/sh", "-c", &script])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(root.join("inside").is_file(), "{said} {}", String::from_utf8_lossy(&out.stderr));
        assert!(!said.contains("id") && !said.contains("WROTE") && !home.join("outside").exists(), "{said}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
