//! What a tool call is asking for, and whether it may go ahead without a prompt.
//! Ported from the C# `PermissionPolicy`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde_json::Value;

use super::command::{self, Subjects};
use super::paths::{contains, is_filesystem_root, real_path};
use super::{EditMode, PermissionKind, PermissionRulesStore, TrustState};

/// Folders whose files run code by themselves: a write there is never silent.
const EXECUTABLE_CONFIG: &[&str] = &[
    ".git", ".vscode", ".claude", ".idea", ".github", ".husky", ".envrc", ".devcontainer",
    ".KodinnCli", ".stabia",
];

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub kind: PermissionKind,
    /// What the user is shown; for files, the real path.
    pub display: String,
    /// What "Always" would store. `None`: this request cannot be remembered.
    pub always_rule: Option<String>,
    /// The command of a shell request.
    pub subject: Option<String>,
    pub removes_source: bool,
    /// A background command: nobody watches it.
    pub unattended: bool,
    pub custom_env: bool,
    pub run_folder: Option<PathBuf>,
    /// For a write: the lines it changes, as `tools::preview` draws them.
    pub preview: Vec<String>,
}

impl PermissionRequest {
    pub fn new(kind: PermissionKind, display: impl Into<String>, always_rule: Option<String>) -> Self {
        Self {
            kind,
            display: display.into(),
            always_rule,
            subject: None,
            removes_source: false,
            unattended: false,
            custom_env: false,
            run_folder: None,
            preview: Vec::new(),
        }
    }

    pub fn what(&self) -> &str {
        self.subject.as_deref().unwrap_or(&self.display)
    }
}

pub struct PermissionPolicy {
    root: PathBuf,
    boundary: PathBuf,
    rules: Arc<PermissionRulesStore>,
    /// Shared with the policies derived from this one: changing the mode reaches them.
    edits: Arc<RwLock<EditMode>>,
    trust_override: bool,
    /// False when the shell's syntax is not the one analysed here.
    posix_shell: bool,
    /// Folders besides the project that may be read without asking.
    read_folders: Vec<PathBuf>,
}

impl PermissionPolicy {
    pub fn new(root: impl Into<PathBuf>, rules: Arc<PermissionRulesStore>, edits: EditMode) -> Self {
        let root = root.into();
        Self {
            boundary: real_path(Path::new("."), &std::path::absolute(&root).unwrap_or(root.clone())),
            root,
            rules,
            edits: Arc::new(RwLock::new(edits)),
            trust_override: false,
            posix_shell: true,
            read_folders: Vec::new(),
        }
    }

    /// `--trust`: trusted for this process only, nothing is stored.
    pub fn with_trust_override(mut self) -> Self {
        self.trust_override = true;
        self
    }

    /// The Windows sandbox runs commands in PowerShell, whatever was found at start.
    fn reads_posix(&self) -> bool {
        self.posix_shell && !(cfg!(windows) && crate::tools::sandbox::load().enabled)
    }

    pub fn with_posix_shell(mut self, posix: bool) -> Self {
        self.posix_shell = posix;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn boundary(&self) -> &Path {
        &self.boundary
    }

    pub fn rules(&self) -> &PermissionRulesStore {
        &self.rules
    }

    pub fn edits(&self) -> EditMode {
        *self.edits.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_edits(&self, mode: EditMode) {
        *self.edits.write().unwrap_or_else(|e| e.into_inner()) = mode;
    }

    /// Lets these folders be read too, for this run only.
    pub fn with_read_folders(mut self, folders: &[PathBuf]) -> Self {
        self.read_folders = folders
            .iter()
            .filter_map(|f| std::path::absolute(f).ok())
            .map(|f| real_path(Path::new("."), &f))
            .collect();
        self
    }

    /// The same rules and mode for a folder of this project, which becomes the boundary; trusted
    /// when the project is.
    pub fn inside(&self, folder: &Path) -> Self {
        let mut policy = Self::new(folder, Arc::clone(&self.rules), EditMode::default());
        policy.edits = Arc::clone(&self.edits);
        policy.trust_override = self.trust() == TrustState::Trusted;
        policy.posix_shell = self.posix_shell;
        policy.read_folders = self.read_folders.clone();
        policy
    }

    /// The same policy, also reading the trusted folders among `folders` without asking.
    pub fn also_reading(&self, folders: &[String]) -> Self {
        let mut read_folders = self.read_folders.clone();
        read_folders.extend(
            folders
                .iter()
                .map(Path::new)
                .filter(|f| f.is_dir() && self.rules.trust(f) == TrustState::Trusted)
                .map(|f| real_path(Path::new("."), f)),
        );
        Self {
            root: self.root.clone(),
            boundary: self.boundary.clone(),
            rules: Arc::clone(&self.rules),
            edits: Arc::clone(&self.edits),
            trust_override: self.trust_override,
            posix_shell: self.posix_shell,
            read_folders,
        }
    }

    pub fn can_be_trusted(&self) -> bool {
        !is_filesystem_root(&self.boundary)
    }

    pub fn trust(&self) -> TrustState {
        if !self.can_be_trusted() {
            TrustState::Untrusted
        } else if self.trust_override {
            TrustState::Trusted
        } else {
            self.rules.trust(&self.root)
        }
    }

    fn trusted(&self) -> bool {
        self.trust() == TrustState::Trusted
    }

    fn resolve(&self, path: &str) -> PathBuf {
        real_path(&self.boundary, Path::new(path))
    }

    pub fn is_in_boundary(&self, path: &Path) -> bool {
        contains(&self.boundary, path)
    }

    /// The requests a tool call raises. Path arguments are replaced by the resolved
    /// path that was judged, so that the tool acts on exactly that one.
    pub fn requests_for(&self, tool: &str, args: &mut Value) -> Vec<PermissionRequest> {
        use PermissionKind::{FileRead, FileWrite, Http, Shell, Tool};
        match tool {
            "file_read" => vec![self.file(FileRead, args, "file", None)],
            "file_write" | "file_replace" => vec![self.file(FileWrite, args, "file", None)],
            "create_dir" | "delete_file" => vec![self.file(FileWrite, args, "path", None)],
            "rename_file" => {
                let mut source = self.file(FileRead, args, "source", None);
                source.removes_source = true;
                vec![source, self.file(FileWrite, args, "destination", None)]
            }
            "dir_list" | "dir_tree" => vec![self.file(FileRead, args, "directory", Some("."))],
            "glob_search" => {
                if let Some(map) = args.as_object_mut() {
                    map.insert("follow_symlinks".into(), Value::Bool(false));
                }
                let mut requests = vec![self.file(FileRead, args, "root", Some("."))];
                // A pattern can climb out of the folder it is searched from.
                let pattern = args["pattern"].as_str().unwrap_or_default();
                if pattern.contains("..") || Path::new(pattern).has_root() || pattern.contains(':') {
                    requests.push(PermissionRequest::new(FileRead, pattern, None));
                }
                requests
            }
            "grep_search" => {
                let mut requests = vec![self.file(FileRead, args, "directory", Some("."))];
                if args["file"].is_string() {
                    requests.push(self.file(FileRead, args, "file", None));
                }
                if let Some(files) = args.get_mut("files_to_search").and_then(Value::as_array_mut) {
                    for file in files {
                        if let Some(name) = file.as_str() {
                            let resolved = self.resolve(name).display().to_string();
                            requests.push(self.file_at(FileRead, &resolved));
                            *file = Value::String(resolved);
                        }
                    }
                }
                requests
            }
            // A command left running is a command.
            "background" if args["action"] == "start" => self.requests_for("shell_execute", args),
            "worktree" if args["action"] == "create" || args["action"] == "remove" => {
                match crate::tools::worktree::arguments(args) {
                    Ok(words) => self.requests_for("shell_execute", &mut serde_json::json!({"command": format!("git {}", words.join(" "))})),
                    Err(_) => Vec::new(),
                }
            }
            "background" | "worktree" => Vec::new(),
            "build" | "test" => match crate::tools::dev::plan(args, &self.boundary, tool == "test") {
                Ok((command, folder)) => self.requests_for(
                    "shell_execute",
                    &mut serde_json::json!({"command": command, "working_directory": folder.display().to_string()}),
                ),
                Err(_) => Vec::new(),
            },
            "git" => {
                let action = args["action"].as_str().unwrap_or("status").trim().to_lowercase();
                let rest = args["args"].as_str().unwrap_or_default();
                match crate::tools::dev::git_plan(&action, rest) {
                    Ok((runs, false)) => {
                        let line = runs.iter().map(|r| format!("git {}", r.join(" "))).collect::<Vec<_>>().join(" && ");
                        let mut request = PermissionRequest::new(Shell, line.clone(), None);
                        request.subject = Some(line);
                        request.run_folder = Some(self.boundary.clone());
                        vec![request]
                    }
                    _ => Vec::new(),
                }
            }
            "lsp" => vec![self.file(FileRead, args, "path", None)],
            "shell_execute" => {
                let mut request = self.shell(args);
                if let Some(folder) = &request.run_folder {
                    args["working_directory"] = Value::String(folder.display().to_string());
                }
                request.run_folder.get_or_insert_with(|| self.boundary.clone());
                debug_assert_eq!(request.kind, Shell);
                vec![request]
            }
            "http_get" | "http_post" => {
                let url = args["url"].as_str().unwrap_or_default();
                let origin = reqwest::Url::parse(url)
                    .ok()
                    .map(|u| u.origin().ascii_serialization())
                    .filter(|o| o != "null");
                let method = if tool == "http_get" { "GET" } else { "POST" };
                let size = args["body"]
                    .as_str()
                    .map(|b| format!(" ({:.1} KB)", b.len() as f64 / 1024.0))
                    .unwrap_or_default();
                vec![PermissionRequest::new(Http, format!("{method} {url}{size}"), origin)]
            }
            "web_search" => {
                let query = args["query"].as_str().unwrap_or_default();
                vec![PermissionRequest::new(Http, format!("SEARCH {query}"), Some("https://html.duckduckgo.com".into()))]
            }
            "send_file" => vec![self.file(FileRead, args, "path", None)],
            "notebook_edit" => vec![self.file(FileWrite, args, "path", None)],
            // These reach outside the project: asked every time, never remembered.
            "github" => {
                let shown = crate::tools::github_arguments(args).map(|a| a.join(" ")).unwrap_or_default();
                let shown: String = shown.chars().take(200).collect();
                vec![PermissionRequest::new(Tool, format!("gh {shown}"), None)]
            }
            "computer" => {
                let shown = format!("computer {} {}", args["action"].as_str().unwrap_or_default(), args["args"].as_str().unwrap_or_default());
                vec![PermissionRequest::new(Tool, shown, None)]
            }
            "ops" => {
                if args["action"].as_str() != Some("run") {
                    return Vec::new();
                }
                let op = crate::tools::ops::find(args["operation"].as_str().unwrap_or_default());
                let Some(op) = op else { return Vec::new() };
                let shown = crate::tools::ops::command(&op, &crate::tools::ops::values(args))
                    .map(|(program, list)| format!("{program} {}", list.join(" ")))
                    .unwrap_or_else(|e| e);
                let remote = args["params"]["host"].is_string();
                let rule = (op.risk == crate::tools::ops::Risk::Read && !remote).then(|| format!("ops:{}", op.id));
                vec![PermissionRequest::new(Tool, format!("{}: {shown}", op.id), rule)]
            }
            "sleep" | "notify" => Vec::new(),
            // Anything not known here is asked about by name.
            _ => vec![PermissionRequest::new(Tool, tool, Some(tool.to_string()))],
        }
    }

    fn file(
        &self,
        kind: PermissionKind,
        args: &mut Value,
        key: &str,
        default: Option<&str>,
    ) -> PermissionRequest {
        let Some(path) = args[key].as_str().filter(|p| !p.trim().is_empty()).or(default) else {
            return PermissionRequest::new(kind, format!("{key}: no path given"), None);
        };
        let resolved = self.resolve(path).display().to_string();
        let request = self.file_at(kind, &resolved);
        if args.is_object() {
            args[key] = Value::String(resolved);
        }
        request
    }

    fn file_at(&self, kind: PermissionKind, resolved: &str) -> PermissionRequest {
        let rule = Path::new(resolved)
            .parent()
            .map(|d| format!("{}{}", d.display().to_string().trim_end_matches(['/', '\\']), std::path::MAIN_SEPARATOR));
        PermissionRequest::new(kind, resolved, rule)
    }

    fn shell(&self, args: &Value) -> PermissionRequest {
        let command = args["command"].as_str().unwrap_or_default();
        let dir = args["working_directory"].as_str().filter(|d| !d.is_empty());
        let env: Vec<String> = args["environment"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or_default())).collect())
            .unwrap_or_default();
        let mut display = command.to_string();
        if let Some(dir) = dir {
            display.push_str(&format!(" (in {dir})"));
        }
        if !env.is_empty() {
            display.push_str(&format!(" [env: {}]", env.join(", ")));
        }
        let rule = if env.is_empty() { command::rule_for(command) } else { None };
        let mut request = PermissionRequest::new(PermissionKind::Shell, display, rule);
        request.subject = Some(command.to_string());
        request.unattended = args["background"].as_bool().unwrap_or(false);
        request.custom_env = !env.is_empty();
        request.run_folder = dir.map(|d| self.resolve(d));
        request
    }

    pub fn is_silently_allowed(&self, request: &PermissionRequest) -> bool {
        use PermissionKind::{FileRead, FileWrite, Shell};
        if request.kind == FileRead
            && !request.removes_source
            && request.always_rule.is_some()
            && self.read_folders.iter().any(|f| contains(f, Path::new(&request.display)))
        {
            return true;
        }
        if self.allows_silent_files(request)
            && (request.kind == FileRead
                || (request.kind == FileWrite && self.edits() == EditMode::AcceptEdits))
        {
            return true;
        }
        if request.kind == Shell
            && !request.unattended
            && self.reads_posix()
            && self.trusted()
            && command::is_read_only(request.what())
            && self.shell_stays_inside(request, true)
        {
            return true;
        }
        self.rule_could_match(request)
            && self
                .rule_subject(request)
                .is_some_and(|s| self.rules.matches(&self.root, request.kind, &s))
    }

    /// A file inside the trusted folder that is not one that runs code.
    fn allows_silent_files(&self, request: &PermissionRequest) -> bool {
        let file = matches!(request.kind, PermissionKind::FileRead | PermissionKind::FileWrite);
        file && self.trusted()
            // A request without a real path has no rule either.
            && request.always_rule.is_some()
            && self.is_in_boundary(Path::new(&request.display))
            && !((request.kind == PermissionKind::FileWrite || request.removes_source)
                && self.under_executable_config(Path::new(&request.display)))
    }

    fn under_executable_config(&self, path: &Path) -> bool {
        path.strip_prefix(&self.boundary).unwrap_or(path).components().any(|c| {
            let name = c.as_os_str().to_string_lossy();
            EXECUTABLE_CONFIG.iter().any(|d| name.eq_ignore_ascii_case(d))
        })
    }

    fn rule_subject(&self, request: &PermissionRequest) -> Option<String> {
        match request.kind {
            PermissionKind::Shell => Some(request.what().to_string()),
            PermissionKind::FileRead | PermissionKind::FileWrite => Some(request.display.clone()),
            _ => request.always_rule.clone(),
        }
    }

    /// Whether a stored rule may answer this request at all.
    pub fn rule_could_match(&self, request: &PermissionRequest) -> bool {
        if request.always_rule.is_none() {
            return false;
        }
        if request.kind != PermissionKind::Shell {
            return true;
        }
        self.reads_posix() && !command::is_chain(request.what()) && self.shell_stays_inside(request, false)
    }

    fn shell_stays_inside(&self, request: &PermissionRequest, reading: bool) -> bool {
        if request.custom_env {
            return false;
        }
        let inside = |path: &Path| {
            self.is_in_boundary(path) || (reading && self.readable_beyond(path))
        };
        let folder = request.run_folder.as_deref().unwrap_or(&self.boundary);
        let subjects = Subjects::of(request.what(), folder);
        inside(folder)
            && subjects.fully_examined()
            && subjects.after.as_deref().is_some_and(inside)
            && subjects.paths.iter().all(|p| inside(p))
    }

    fn readable_beyond(&self, path: &Path) -> bool {
        let text = path.display().to_string();
        let as_folder = format!("{}{}", text.trim_end_matches(['/', '\\']), std::path::MAIN_SEPARATOR);
        self.rules.matches(&self.root, PermissionKind::FileRead, &text)
            || self.rules.matches(&self.root, PermissionKind::FileRead, &as_folder)
    }

    /// Stores in advance what an "Always" answer would: what `/add-dir` and `/permissions` do.
    pub fn grant_rule(&self, kind: PermissionKind, pattern: &str) -> Result<String, String> {
        let mut pattern = pattern.trim().to_string();
        if pattern.is_empty() {
            return Err("nothing to allow: give a folder, a command, a host or a tool name".into());
        }
        if matches!(kind, PermissionKind::FileRead | PermissionKind::FileWrite) {
            let folder = self.resolve(&pattern);
            if is_filesystem_root(&folder) {
                return Err("a filesystem root cannot be allowed as a whole: name the folder".into());
            }
            pattern = format!("{}{}", folder.display(), std::path::MAIN_SEPARATOR);
        }
        self.rules
            .add(&self.root, kind, &pattern)
            .map_err(|e| format!("could not save the rule: {e}"))?;
        Ok(pattern)
    }
}
