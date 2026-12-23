//! Shell commands run contained: the file system read-only, the project and the caches writable, the
//! places that hold credentials closed. bubblewrap on Linux, as in Kodinn CLI; integrity labels on
//! Windows (`sandbox_windows`); on macOS commands run as they are and `/sandbox` says so.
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
    if cfg!(windows) && settings.enabled {
        // Without this program there is nothing to contain it with, and nothing is run.
        let me = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("stabia-sandbox-unavailable"));
        let mut all = vec![RUN_ARGUMENT.to_string(), root.display().to_string(), "--".into(), program.to_string_lossy().into_owned()];
        all.extend(args);
        return (me, all);
    }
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

/// The first argument of the process that contains a command on Windows.
pub const RUN_ARGUMENT: &str = "sandbox-run";

/// What contains commands on this system, when something can.
pub fn engine() -> Option<&'static str> {
    if cfg!(windows) {
        Some("Windows integrity levels")
    } else {
        bubblewrap().map(|_| "bubblewrap")
    }
}

/// Takes back what the sandbox changed on disk (Windows).
pub fn restore() -> Vec<String> {
    #[cfg(windows)]
    return super::sandbox_windows::restore(&user_home());
    #[cfg(not(windows))]
    Vec::new()
}

/// `stabia sandbox-run ROOT -- PROGRAM ARGS`: this process lowers itself, runs the program and
/// returns its exit code. Anything that cannot be contained is not run.
#[cfg(windows)]
pub fn run_contained(args: &[std::ffi::OsString]) -> Result<i32, String> {
    let [root, separator, program, rest @ ..] = args else { return Err("usage: sandbox-run ROOT -- PROGRAM ARGS".into()) };
    if separator != "--" {
        return Err("usage: sandbox-run ROOT -- PROGRAM ARGS".into());
    }
    contain(&user_home(), &load(), Path::new(root), program, rest)
}

#[cfg(windows)]
fn contain(home: &Path, settings: &SandboxSettings, root: &Path, program: &std::ffi::OsStr, args: &[std::ffi::OsString]) -> Result<i32, String> {
    use super::sandbox_windows as windows;
    let root = std::fs::canonicalize(root).map(plain).map_err(|e| e.to_string())?;
    if !settings.network {
        return Err("the network cannot be closed on Windows: nothing was run. /sandbox network on, or /sandbox off.".into());
    }
    // Making the home folder or a whole drive writable would contain nothing.
    if home.starts_with(&root) || root.parent().is_none() {
        return Err(format!("{} holds the home folder: open a project folder to use the sandbox", root.display()));
    }
    let temp = home.join("AppData").join("LocalLow").join("stabia-sandbox");
    std::fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    windows::make_writable(home, &temp)?;
    windows::make_writable(home, &root)?;
    let expand = |p: &String| match p.strip_prefix("~/") {
        Some(rest) => Some(home.join(rest)),
        None => Some(PathBuf::from(p)).filter(|p| p.is_absolute()),
    };
    for path in CACHES.iter().map(|c| home.join(c)).chain(settings.writable.iter().filter_map(expand)).filter(|p| p.exists()) {
        windows::make_writable(home, &path)?;
    }
    for path in SECRETS.iter().map(|s| home.join(s)).chain(settings.hidden.iter().filter_map(expand)).filter(|p| p.exists()) {
        windows::hide(&path)?;
    }
    windows::end_children_with_me()?;
    windows::lower_self()?;
    let mut command = std::process::Command::new(program);
    command.args(args).env("TEMP", &temp).env("TMP", &temp);
    for (name, _) in std::env::vars_os() {
        if secret_variable(&name.to_string_lossy()) {
            command.env_remove(name);
        }
    }
    let status = command.status().map_err(|e| format!("{}: {e}", Path::new(program).display()))?;
    Ok(status.code().unwrap_or(1))
}

/// `canonicalize` answers with the `\\?\` form, which the security calls and people do not want.
#[cfg(windows)]
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

/// Set when a contained command changed what runs later, outside the sandbox.
static TAMPERED: AtomicBool = AtomicBool::new(false);

/// Whether a command contained here may run without asking.
pub fn allows() -> bool {
    let settings = load();
    settings.enabled && settings.auto_allow && engine().is_some() && !TAMPERED.load(Ordering::SeqCst)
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

    /// The contained process of the test below: it lowers itself, so it must not be the test run.
    #[cfg(windows)]
    #[test]
    #[ignore = "started by the test below"]
    fn contained_helper() {
        let Ok(base) = std::env::var("STABIA_TEST_SANDBOX").map(PathBuf::from) else { return };
        let script = std::env::var("STABIA_TEST_SCRIPT").unwrap_or_default();
        let shell = PathBuf::from("powershell.exe");
        let mut args: Vec<std::ffi::OsString> = ["-NoProfile", "-NonInteractive", "-Command"].iter().map(Into::into).collect();
        args.push(script.into());
        let settings = SandboxSettings { enabled: true, ..Default::default() };
        match contain(&base.join("home"), &settings, &base.join("project"), shell.as_os_str(), &args) {
            Ok(code) => println!("exit {code}"),
            Err(why) => println!("refused: {why}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_contained_command_writes_the_project_and_cannot_read_the_secrets() {
        let base = std::env::temp_dir().join(format!("stabia-sandbox-{}", uuid::Uuid::new_v4()));
        let (home, root) = (base.join("home"), base.join("project"));
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(home.join(".ssh/id"), "s3cr3t").unwrap();
        std::fs::write(root.join("old.txt"), "old").unwrap();
        let script = format!(
            "Set-Content '{r}\\inside.txt' ok; Set-Content '{r}\\old.txt' changed; Get-Content '{h}\\.ssh\\id'; Set-Content '{h}\\outside.txt' no; echo done",
            r = root.display(),
            h = home.display()
        );
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tools::sandbox::tests::contained_helper", "--ignored", "--nocapture"])
            .env("STABIA_TEST_SANDBOX", &base)
            .env("STABIA_TEST_SCRIPT", &script)
            .output()
            .unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(root.join("inside.txt").is_file(), "{said}");
        assert!(std::fs::read(root.join("old.txt")).unwrap() != b"old", "{said}");
        assert!(!said.contains("s3cr3t") && !home.join("outside.txt").exists(), "{said}");
        assert!(said.contains("done"), "{said}");
        // The user, at normal integrity, still reads them.
        assert_eq!(std::fs::read_to_string(home.join(".ssh/id")).unwrap(), "s3cr3t");
        assert!(crate::tools::sandbox_windows::restore(&home).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
