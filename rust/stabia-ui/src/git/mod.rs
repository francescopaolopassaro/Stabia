//! The git panel: changes, history, branches, stashes, tags and remotes, over the conversation.

mod draw;
mod graph;
mod merge;
pub(crate) mod repo;

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

pub(crate) use draw::draw;

use merge::{Part, Pick};

const HISTORY: usize = 300;
const PREVIEW_LINES: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Page {
    Changes,
    History,
    Branches,
    Stashes,
    Tags,
    Remotes,
}

impl Page {
    pub const ALL: [Page; 6] = [Page::Changes, Page::History, Page::Branches, Page::Stashes, Page::Tags, Page::Remotes];

    pub fn name(self) -> &'static str {
        match self {
            Page::Changes => "Changes",
            Page::History => "History",
            Page::Branches => "Branches",
            Page::Stashes => "Stashes",
            Page::Tags => "Tags",
            Page::Remotes => "Remotes",
        }
    }

    /// The keys of this page, for the foot of the panel.
    pub fn keys(self) -> &'static str {
        match self {
            Page::Changes => "space stage · a all · u unstage · d discard · c commit · A amend · o/t ours/theirs · enter resolve · z stash · m message by the agent",
            Page::History => "enter details · b branch · t tag · k cherry-pick · v revert · M merge · s/h reset soft/hard · U undo last",
            Page::Branches => "enter checkout · n new · d delete · D force · M merge · r rebase onto · F git flow · S start · E finish",
            Page::Stashes => "enter apply · p pop · d drop · z stash now",
            Page::Tags => "n new · d delete · P push",
            Page::Remotes => "n add · e address · d remove · S update submodules",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Item {
    Head,
    File(repo::Change),
    Commit(String),
    Branch { name: String, current: bool, remote: bool },
    Stash(String),
    Tag(String),
    Remote { name: String, url: String },
}

pub(crate) struct Row {
    pub item: Item,
    pub text: String,
    /// The lanes, on the history page.
    pub graph: Vec<graph::Cell>,
}

/// What a line typed in the panel is for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ask {
    Commit,
    Amend,
    Branch(Option<String>),
    Tag(Option<String>),
    Flow,
    RemoteAdd,
    RemoteUrl(String),
    Identity,
}

impl Ask {
    pub fn label(&self) -> &'static str {
        match self {
            Ask::Commit => "commit message",
            Ask::Amend => "new message of the last commit",
            Ask::Branch(_) => "name of the new branch",
            Ask::Tag(_) => "tag name, then the message if it is to be annotated",
            Ask::Flow => "feature NAME, release NAME or hotfix NAME",
            Ask::RemoteAdd => "name and address of the remote",
            Ask::RemoteUrl(_) => "new address",
            Ask::Identity => "who commits here: Name <email>",
        }
    }
}

/// What the interface does for the panel.
#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Stay,
    Close,
    /// A command that talks to a server, run without stopping the screen.
    Network(Vec<String>),
    /// Something to ask the agent.
    Agent(String),
}

pub(crate) struct Resolving {
    pub path: String,
    pub parts: Vec<Part>,
    pub at: usize,
}

pub(crate) struct Panel {
    pub root: PathBuf,
    pub page: Page,
    pub rows: Vec<Row>,
    pub selected: usize,
    pub status: repo::Status,
    pub preview: Vec<String>,
    pub scroll: usize,
    pub input: Option<(Ask, String)>,
    /// A question before something that cannot be undone, and what `y` runs.
    pub confirm: Option<(String, Vec<Vec<String>>)>,
    pub resolving: Option<Resolving>,
    /// What the last action said, and whether it failed.
    pub said: Option<(String, bool)>,
    pub busy: bool,
    pub repository: bool,
    /// Where the pages and the rows were drawn, for the mouse.
    pub tabs: Vec<(Rect, Page)>,
    pub list: (Rect, usize),
}

fn words(all: &[&str]) -> Vec<String> {
    all.iter().map(|w| w.to_string()).collect()
}

impl Panel {
    pub fn open(folder: &Path) -> Self {
        let top = repo::run(folder, &["rev-parse", "--show-toplevel"]).map(|t| PathBuf::from(t.trim()));
        let mut panel = Self {
            repository: top.is_ok(),
            root: top.unwrap_or_else(|_| folder.to_path_buf()),
            page: Page::Changes,
            rows: Vec::new(),
            selected: 0,
            status: Default::default(),
            preview: Vec::new(),
            scroll: 0,
            input: None,
            confirm: None,
            resolving: None,
            said: None,
            busy: false,
            tabs: Vec::new(),
            list: Default::default(),
        };
        panel.refresh();
        panel
    }

    pub fn refresh(&mut self) {
        self.rows.clear();
        self.repository = repo::run(&self.root, &["rev-parse", "--git-dir"]).is_ok();
        if !self.repository {
            self.status = Default::default();
            self.preview = vec!["Not a git repository. i creates one here.".into()];
            return;
        }
        match repo::status(&self.root) {
            Ok(status) => self.status = status,
            Err(e) => self.said = Some((e, true)),
        }
        self.rows = self.rows_of(self.page);
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        if self.current() == Some(&Item::Head) {
            self.step(1);
        }
        self.look();
    }

    fn rows_of(&self, page: Page) -> Vec<Row> {
        let row = |item: Item, text: String| Row { item, text, graph: Vec::new() };
        let root = &self.root;
        match page {
            Page::Changes => {
                let mut rows = Vec::new();
                let groups: [(&str, fn(&repo::Change) -> bool); 3] =
                    [("Conflicts", |c| c.mark == '!'), ("Staged", |c| c.staged && c.mark != '!'), ("Not staged", |c| !c.staged && c.mark != '!')];
                for (title, wanted) in groups {
                    let found: Vec<&repo::Change> = self.status.changes.iter().filter(|c| wanted(c)).collect();
                    if found.is_empty() {
                        continue;
                    }
                    rows.push(row(Item::Head, format!("{title} ({})", found.len())));
                    for change in found {
                        let counts = if change.added + change.removed > 0 { format!("  +{} −{}", change.added, change.removed) } else { String::new() };
                        rows.push(row(Item::File(change.clone()), format!("{} {}{counts}", change.mark, change.path)));
                    }
                }
                rows
            }
            Page::History => {
                let commits = repo::log(root, HISTORY);
                let lanes = graph::lanes(&commits);
                commits
                    .into_iter()
                    .zip(lanes)
                    .map(|(c, graph)| {
                        let refs = if c.refs.is_empty() { String::new() } else { format!("({}) ", c.refs) };
                        let short = c.sha.get(..7).unwrap_or(&c.sha).to_string();
                        let text = format!("{short} {refs}{} · {}, {}", c.subject, c.author, c.when);
                        Row { item: Item::Commit(c.sha), text, graph }
                    })
                    .collect()
            }
            Page::Branches => repo::table(root, &["for-each-ref", "--format=%(HEAD)\t%(refname)\t%(upstream:short)\t%(upstream:track)\t%(committerdate:relative)", "refs/heads", "refs/remotes"])
                .into_iter()
                .filter(|f| f.len() == 5 && !f[1].ends_with("/HEAD"))
                .map(|f| {
                    let remote = f[1].starts_with("refs/remotes/");
                    let name = f[1].trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/").to_string();
                    let current = f[0] == "*";
                    let follows = if f[2].is_empty() { String::new() } else { format!("  → {} {}", f[2], f[3]) };
                    let text = format!("{} {name}{follows}  · {}", if current { "●" } else if remote { "☁" } else { " " }, f[4]);
                    row(Item::Branch { name, current, remote }, text)
                })
                .collect(),
            Page::Stashes => repo::table(root, &["stash", "list", "--format=%gd\t%s\t%cr"])
                .into_iter()
                .filter(|f| f.len() == 3)
                .map(|f| row(Item::Stash(f[0].clone()), format!("{}  {} · {}", f[0], f[1], f[2])))
                .collect(),
            Page::Tags => repo::table(root, &["for-each-ref", "--sort=-creatordate", "--format=%(refname:short)\t%(subject)\t%(creatordate:relative)", "refs/tags"])
                .into_iter()
                .filter(|f| f.len() == 3)
                .map(|f| row(Item::Tag(f[0].clone()), format!("{}  {} · {}", f[0], f[1], f[2])))
                .collect(),
            Page::Remotes => repo::table(root, &["remote", "-v"])
                .into_iter()
                .filter(|f| f.len() == 2 && f[1].ends_with("(fetch)"))
                .map(|f| {
                    let url = f[1].trim_end_matches("(fetch)").trim().to_string();
                    row(Item::Remote { name: f[0].clone(), url: url.clone() }, format!("{}  {url}", f[0]))
                })
                .collect(),
        }
    }

    pub fn current(&self) -> Option<&Item> {
        self.rows.get(self.selected).map(|r| &r.item)
    }

    /// Moves to the next row that can be chosen.
    fn step(&mut self, by: isize) {
        let mut at = self.selected as isize + by;
        while at >= 0 && (at as usize) < self.rows.len() {
            if self.rows[at as usize].item != Item::Head {
                self.selected = at as usize;
                return;
            }
            at += by.signum();
        }
    }

    /// What the chosen row is, shown beside the list.
    fn look(&mut self) {
        self.scroll = 0;
        let root = &self.root;
        let show = |args: &[&str]| repo::run(root, args).unwrap_or_else(|e| e);
        let text = match self.current() {
            Some(Item::File(change)) => match (change.mark, change.staged) {
                ('?', _) | ('!', _) => {
                    let text = std::fs::read(root.join(&change.path)).ok().filter(|b| !b.contains(&0));
                    let text = text.map_or_else(|| "(not text)".to_string(), |b| String::from_utf8_lossy(&b).into_owned());
                    if change.mark == '?' { text.lines().map(|l| format!("+{l}\n")).collect() } else { text }
                }
                (_, true) => show(&["diff", "--cached", "--", &change.path]),
                (_, false) => show(&["diff", "--", &change.path]),
            },
            Some(Item::Commit(sha)) => show(&["show", "--stat", "--patch", "--format=commit %H%nAuthor: %an <%ae>%nDate:   %ad%n%n%B", sha]),
            Some(Item::Branch { name, .. }) => show(&["log", "-30", "--format=%h %s (%an, %ar)", name, "--"]),
            Some(Item::Stash(at)) => show(&["stash", "show", "--patch", at]),
            Some(Item::Tag(tag)) => show(&["show", "--stat", tag, "--"]),
            Some(Item::Remote { url, .. }) => format!("{url}\n{}", web_address(url).unwrap_or_default()),
            _ if self.status.changes.is_empty() && self.page == Page::Changes => "Nothing to commit: the working tree is clean.".into(),
            _ => String::new(),
        };
        self.preview = text.lines().take(PREVIEW_LINES).map(|l| l.replace('\t', "    ").replace('\r', "")).collect();
    }

    /// Runs the commands one after the other, stopping at the first that fails.
    fn act(&mut self, commands: &[Vec<String>], done: &str) {
        let mut said = Ok(done.to_string());
        for command in commands {
            let args: Vec<&str> = command.iter().map(String::as_str).collect();
            if let Err(e) = repo::run(&self.root, &args) {
                said = Err(e);
                break;
            }
        }
        self.report(said);
    }

    pub fn report(&mut self, said: Result<String, String>) {
        self.said = Some(match said {
            Ok(said) => (said, false),
            Err(why) => (why, true),
        });
        self.busy = false;
        self.refresh();
    }

    fn one(&mut self, command: &[&str], done: &str) {
        self.act(&[words(command)], done);
    }

    fn sure(&mut self, question: String, command: &[&str]) {
        self.confirm = Some((question, vec![words(command)]));
    }

    fn go(&mut self, page: Page) {
        self.page = page;
        self.selected = 0;
        self.refresh();
    }

    pub fn key(&mut self, key: KeyEvent) -> Outcome {
        if self.resolving.is_some() {
            self.resolve_key(key.code);
            return Outcome::Stay;
        }
        if let Some((question, commands)) = self.confirm.take() {
            if key.code == KeyCode::Char('y') {
                self.act(&commands, "done");
            } else {
                self.said = Some((format!("Not done: {question}"), false));
            }
            return Outcome::Stay;
        }
        if let Some((ask, mut text)) = self.input.take() {
            match key.code {
                KeyCode::Esc => return Outcome::Stay,
                KeyCode::Enter => {
                    self.entered(ask, &text);
                    return Outcome::Stay;
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) => text.push(c),
                _ => {}
            }
            self.input = Some((ask, text));
            return Outcome::Stay;
        }
        self.said = None;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return Outcome::Close,
            KeyCode::Up => {
                self.step(-1);
                self.look();
            }
            KeyCode::Down => {
                self.step(1);
                self.look();
            }
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(15),
            KeyCode::PageDown => self.scroll = (self.scroll + 15).min(self.preview.len().saturating_sub(1)),
            KeyCode::Tab | KeyCode::Right | KeyCode::Left | KeyCode::BackTab => {
                let at = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0);
                let by = if matches!(key.code, KeyCode::Left | KeyCode::BackTab) { Page::ALL.len() - 1 } else { 1 };
                self.go(Page::ALL[(at + by) % Page::ALL.len()]);
            }
            KeyCode::Char(c @ '1'..='6') => self.go(Page::ALL[c as usize - '1' as usize]),
            KeyCode::Char('g') => self.refresh(),
            KeyCode::Char('i') if !self.repository => self.one(&["init"], "Repository created."),
            KeyCode::Char('I') => self.input = Some((Ask::Identity, String::new())),
            KeyCode::Char('f') => return self.network(&["fetch", "--all", "--prune", "--tags"]),
            KeyCode::Char('l') => return self.network(&["pull", "--no-edit"]),
            KeyCode::Char('P') if self.page != Page::Tags => {
                return match &self.status.upstream {
                    Some(_) => self.network(&["push"]),
                    None => self.network(&["push", "-u", "origin", "HEAD"]),
                }
            }
            KeyCode::Char('C') if self.status.doing.is_some() => {
                let doing = self.status.doing.unwrap_or("merge");
                self.one(&[doing, "--continue"], "continued");
            }
            KeyCode::Char('X') if self.status.doing.is_some() => {
                let doing = self.status.doing.unwrap_or("merge");
                self.sure(format!("abort the {doing}?"), &[doing, "--abort"]);
            }
            code if self.repository => return self.page_key(code),
            _ => {}
        }
        Outcome::Stay
    }

    fn network(&mut self, command: &[&str]) -> Outcome {
        if self.busy || !self.repository {
            return Outcome::Stay;
        }
        self.busy = true;
        self.said = Some((format!("git {}…", command.join(" ")), false));
        Outcome::Network(words(command))
    }

    fn page_key(&mut self, code: KeyCode) -> Outcome {
        let item = self.current().cloned();
        let KeyCode::Char(c) = (if code == KeyCode::Enter { KeyCode::Char('\n') } else { code }) else {
            return Outcome::Stay;
        };
        match (self.page, c, item) {
            (Page::Changes, ' ', Some(Item::File(f))) => {
                if f.staged {
                    self.unstage(&[f.path]);
                } else {
                    self.one(&["add", "--", &f.path], "staged");
                }
            }
            (Page::Changes, 'a', _) => self.one(&["add", "-A"], "all staged"),
            (Page::Changes, 'u', _) => {
                let staged: Vec<String> = self.status.changes.iter().filter(|c| c.staged).map(|c| c.path.clone()).collect();
                self.unstage(&staged);
            }
            (Page::Changes, 'd', Some(Item::File(f))) if !f.staged => {
                let question = format!("throw away the changes of {}? This cannot be undone.", f.path);
                match f.mark {
                    '?' => self.sure(question, &["clean", "-f", "--", &f.path]),
                    _ => self.sure(question, &["checkout", "--", &f.path]),
                }
            }
            (Page::Changes, 'c', _) => {
                if self.status.changes.iter().any(|c| c.staged) || self.status.doing == Some("merge") {
                    self.input = Some((Ask::Commit, String::new()));
                } else {
                    self.said = Some(("Nothing is staged: space stages a file, a stages all.".into(), true));
                }
            }
            (Page::Changes, 'A', _) => {
                let last = repo::run(&self.root, &["log", "-1", "--format=%s"]).unwrap_or_default();
                self.input = Some((Ask::Amend, last.trim().to_string()));
            }
            (Page::Changes, 'o' | 't', Some(Item::File(f))) if f.mark == '!' => {
                let side = if c == 'o' { "--ours" } else { "--theirs" };
                self.act(&[words(&["checkout", side, "--", &f.path]), words(&["add", "--", &f.path])], "resolved");
            }
            (Page::Changes, '\n', Some(Item::File(f))) if f.mark == '!' => {
                let text = std::fs::read_to_string(self.root.join(&f.path)).unwrap_or_default();
                match merge::parse(&text) {
                    Some(parts) => {
                        let at = parts.iter().position(|p| matches!(p, Part::Conflict { .. })).unwrap_or(0);
                        self.resolving = Some(Resolving { path: f.path, parts, at });
                    }
                    None => self.said = Some(("No conflict markers: stage the file once it is right.".into(), true)),
                }
            }
            (Page::Changes | Page::Stashes, 'z', _) => self.one(&["stash", "push", "--include-untracked"], "stashed"),
            (Page::Changes, 'm', _) => {
                return Outcome::Agent(
                    "Look at the staged changes (git diff --cached) and write a commit message for them. Only write the message: do not commit.".into(),
                )
            }
            (Page::History, '\n', _) => self.scroll = 0,
            (Page::History, 'b', Some(Item::Commit(sha))) => self.input = Some((Ask::Branch(Some(sha)), String::new())),
            (Page::History, 't', Some(Item::Commit(sha))) => self.input = Some((Ask::Tag(Some(sha)), String::new())),
            (Page::History, 'k', Some(Item::Commit(sha))) => self.one(&["cherry-pick", &sha], "cherry-picked"),
            (Page::History, 'v', Some(Item::Commit(sha))) => self.one(&["revert", "--no-edit", &sha], "reverted"),
            (Page::History, 'M', Some(Item::Commit(sha))) => self.one(&["merge", "--no-edit", &sha], "merged"),
            (Page::History, 's', Some(Item::Commit(sha))) => {
                self.sure(format!("move {} back to {}, keeping the changes staged?", self.status.branch, &sha[..7]), &["reset", "--soft", &sha]);
            }
            (Page::History, 'h', Some(Item::Commit(sha))) => {
                let question = format!("reset {} to {} and LOSE every change after it, committed or not?", self.status.branch, &sha[..7]);
                self.sure(question, &["reset", "--hard", &sha]);
            }
            (Page::History, 'U', _) => self.sure("undo the last commit, keeping its changes staged?".into(), &["reset", "--soft", "HEAD~1"]),
            (Page::Branches, '\n', Some(Item::Branch { name, remote, .. })) => {
                if remote {
                    self.one(&["checkout", "--track", &name], "checked out");
                } else {
                    self.one(&["checkout", &name], "checked out");
                }
            }
            (Page::Branches, 'n', _) => self.input = Some((Ask::Branch(None), String::new())),
            (Page::Branches, 'd' | 'D', Some(Item::Branch { name, current: false, remote })) => match (remote, name.split_once('/')) {
                (true, Some((server, branch))) => {
                    self.sure(format!("delete {branch} ON THE SERVER {server}?"), &["push", server, "--delete", branch]);
                }
                _ => {
                    let flag = if c == 'D' { "-D" } else { "-d" };
                    let warning = if c == 'D' { " even if it is not merged" } else { "" };
                    self.sure(format!("delete the branch {name}{warning}?"), &["branch", flag, &name]);
                }
            },
            (Page::Branches, 'M', Some(Item::Branch { name, current: false, .. })) => self.one(&["merge", "--no-edit", &name], "merged"),
            (Page::Branches, 'r', Some(Item::Branch { name, current: false, .. })) => {
                self.sure(format!("rebase {} onto {name}? Its commits are rewritten.", self.status.branch), &["rebase", &name]);
            }
            (Page::Branches, 'F', _) => {
                let said = repo::flow_init(&self.root);
                self.report(said);
            }
            (Page::Branches, 'S', _) => self.input = Some((Ask::Flow, String::new())),
            (Page::Branches, 'E', _) => {
                let said = repo::flow_finish(&self.root, &self.status.branch);
                self.report(said);
            }
            (Page::Stashes, '\n', Some(Item::Stash(at))) => self.one(&["stash", "apply", &at], "applied"),
            (Page::Stashes, 'p', Some(Item::Stash(at))) => self.one(&["stash", "pop", &at], "popped"),
            (Page::Stashes, 'd', Some(Item::Stash(at))) => self.sure(format!("drop {at}? Its changes are lost."), &["stash", "drop", &at]),
            (Page::Tags, 'n', _) => self.input = Some((Ask::Tag(None), String::new())),
            (Page::Tags, 'd', Some(Item::Tag(tag))) => self.sure(format!("delete the tag {tag}?"), &["tag", "-d", &tag]),
            (Page::Tags, 'P', Some(Item::Tag(tag))) => return self.network(&["push", "origin", &format!("refs/tags/{tag}")]),
            (Page::Remotes, 'n', _) => self.input = Some((Ask::RemoteAdd, String::new())),
            (Page::Remotes, 'e', Some(Item::Remote { name, url })) => self.input = Some((Ask::RemoteUrl(name), url)),
            (Page::Remotes, 'd', Some(Item::Remote { name, .. })) => self.sure(format!("remove the remote {name}?"), &["remote", "remove", &name]),
            (Page::Remotes, 'S', _) => return self.network(&["submodule", "update", "--init", "--recursive"]),
            _ => {}
        }
        Outcome::Stay
    }

    fn unstage(&mut self, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        // Before the first commit there is no HEAD to restore from.
        let born = repo::run(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok();
        let mut command = words(if born { &["reset", "-q", "HEAD", "--"] } else { &["rm", "-q", "--cached", "--"] });
        command.extend(paths.iter().cloned());
        self.act(&[command], "unstaged");
    }

    fn entered(&mut self, ask: Ask, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        match ask {
            Ask::Commit => self.one(&["commit", "-m", text], "committed"),
            Ask::Amend => self.one(&["commit", "--amend", "-m", text], "amended"),
            Ask::Branch(from) => match (repo::name(text), from) {
                (Ok(name), Some(from)) => self.one(&["checkout", "-b", name, &from], "branch created"),
                (Ok(name), None) => self.one(&["checkout", "-b", name], "branch created"),
                (Err(e), _) => self.report(Err(e)),
            },
            Ask::Tag(at) => {
                let (tag, message) = text.split_once(' ').unwrap_or((text, ""));
                match repo::name(tag) {
                    Ok(tag) => {
                        let mut command = vec!["tag"];
                        if !message.is_empty() {
                            command.extend(["-a", "-m", message]);
                        }
                        command.push(tag);
                        command.extend(at.as_deref());
                        self.one(&command, "tagged");
                    }
                    Err(e) => self.report(Err(e)),
                }
            }
            Ask::Flow => {
                let said = repo::flow_start(&self.root, text);
                self.report(said);
            }
            Ask::RemoteAdd => match text.split_once(' ').map(|(n, u)| (repo::name(n), repo::name(u))) {
                Some((Ok(name), Ok(url))) => self.one(&["remote", "add", name, url], "remote added"),
                _ => self.report(Err("write the name, a space and the address".into())),
            },
            Ask::RemoteUrl(remote) => match repo::name(text) {
                Ok(url) => self.one(&["remote", "set-url", &remote, url], "address changed"),
                Err(e) => self.report(Err(e)),
            },
            Ask::Identity => match text.strip_suffix('>').and_then(|t| t.rsplit_once('<')) {
                Some((name, email)) => {
                    self.act(&[words(&["config", "user.name", name.trim()]), words(&["config", "user.email", email.trim()])], "identity set for this repository");
                }
                None => self.report(Err("write: Name <email>".into())),
            },
        }
    }

    fn resolve_key(&mut self, code: KeyCode) {
        let Some(open) = &mut self.resolving else { return };
        let conflicts: Vec<usize> = open.parts.iter().enumerate().filter(|(_, p)| matches!(p, Part::Conflict { .. })).map(|(i, _)| i).collect();
        let here = conflicts.iter().position(|&i| i == open.at).unwrap_or(0);
        let choose = match code {
            KeyCode::Char('o') => Some(Pick::Ours),
            KeyCode::Char('t') => Some(Pick::Theirs),
            KeyCode::Char('b') => Some(Pick::Both),
            KeyCode::Up => {
                open.at = conflicts[here.saturating_sub(1)];
                None
            }
            KeyCode::Down => {
                open.at = conflicts[(here + 1).min(conflicts.len() - 1)];
                None
            }
            KeyCode::Esc | KeyCode::Char('q') => {
                self.resolving = None;
                return;
            }
            KeyCode::Enter => {
                let Some(text) = merge::joined(&open.parts) else {
                    self.said = Some(("Choose a side for every conflict first.".into(), true));
                    return;
                };
                let path = open.path.clone();
                self.resolving = None;
                match std::fs::write(self.root.join(&path), text) {
                    Ok(()) => self.one(&["add", "--", &path], "resolved and staged"),
                    Err(e) => self.report(Err(e.to_string())),
                }
                return;
            }
            _ => None,
        };
        if let (Some(choose), Some(Part::Conflict { pick, .. })) = (choose, open.parts.get_mut(open.at)) {
            *pick = Some(choose);
            open.at = conflicts[(here + 1).min(conflicts.len() - 1)];
        }
    }

    pub fn mouse(&mut self, mouse: MouseEvent) {
        let at = Position::new(mouse.column, mouse.row);
        let in_list = self.list.0.contains(at);
        match mouse.kind {
            MouseEventKind::ScrollUp if in_list => {
                self.step(-1);
                self.look();
            }
            MouseEventKind::ScrollDown if in_list => {
                self.step(1);
                self.look();
            }
            MouseEventKind::ScrollUp => self.scroll = self.scroll.saturating_sub(3),
            MouseEventKind::ScrollDown => self.scroll = (self.scroll + 3).min(self.preview.len().saturating_sub(1)),
            MouseEventKind::Down(MouseButton::Left) if self.input.is_none() && self.confirm.is_none() && self.resolving.is_none() => {
                if let Some(page) = self.tabs.iter().find(|t| t.0.contains(at)).map(|t| t.1) {
                    self.go(page);
                } else if in_list {
                    let row = self.list.1 + usize::from(mouse.row - self.list.0.y);
                    if self.rows.get(row).is_some_and(|r| r.item != Item::Head) {
                        self.selected = row;
                        self.look();
                    }
                }
            }
            _ => {}
        }
    }
}

/// The page of the repository on the web, for an address git uses.
fn web_address(remote: &str) -> Option<String> {
    let remote = remote.trim().trim_end_matches(".git");
    if let Some(rest) = remote.strip_prefix("git@").or_else(|| remote.strip_prefix("ssh://git@")) {
        return Some(format!("https://{}", rest.replacen(':', "/", 1)));
    }
    let rest = remote.strip_prefix("https://")?;
    // A token written in the address is not shown again.
    Some(format!("https://{}", rest.split_once('@').map_or(rest, |r| r.1)))
}

#[cfg(test)]
mod tests;
