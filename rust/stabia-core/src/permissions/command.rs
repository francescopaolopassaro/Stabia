//! What a shell line does, as far as it can be told without running it.
//! Ported from the C# `CommandSubjects`, `ReadOnlyCommands` and `CommandArity`.
//! Whatever cannot be told is reported as unexamined, which means: ask.

use std::path::{Path, PathBuf};

use super::paths::real_path;

/// One command of a chain, with the joiner that follows it and its redirect targets.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub text: String,
    pub joiner: Option<String>,
    pub redirects: Vec<String>,
}

#[derive(Debug)]
struct Token {
    text: String,
    quoted: bool,
    /// Something the shell would rewrite before the program sees it.
    expands: bool,
}

const DISCARDS: [&str; 3] = ["/dev/null", "/dev/stdout", "/dev/stderr"];

/// Splits a command line into its segments; `None` when it cannot be read.
pub fn segments(command: &str) -> Option<Vec<Segment>> {
    let chars: Vec<char> = command.chars().collect();
    let n = chars.len();
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut redirects = Vec::new();
    let mut quote = None;
    let mut i = 0;

    let end = |current: &mut String,
               redirects: &mut Vec<String>,
               segments: &mut Vec<Segment>,
               joiner: Option<String>| {
        let text = current.trim().to_string();
        if !text.is_empty() || !redirects.is_empty() {
            segments.push(Segment {
                text,
                joiner,
                redirects: std::mem::take(redirects),
            });
        }
        current.clear();
    };

    while i < n {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if let Some(q) = quote {
            current.push(c);
            if c == q {
                quote = None;
            } else if q == '"' && c == '\\' && i + 1 < n {
                i += 1;
                current.push(chars[i]);
            }
            i += 1;
        } else if c == '\\' && i + 1 < n {
            current.push(c);
            current.push(chars[i + 1]);
            i += 2;
        } else if c == '"' || c == '\'' {
            quote = Some(c);
            current.push(c);
            i += 1;
        } else if c == '>' || c == '<' || (c == '&' && next == Some('>')) {
            // "2>file": the digits belong to the redirect, not to the command.
            let kept = current.trim_end_matches(|d: char| d.is_ascii_digit());
            if kept.len() < current.len() && (kept.is_empty() || kept.ends_with(' ')) {
                current.truncate(kept.len());
            }
            let mut j = i + if c == '&' { 2 } else { 1 };
            if c == '<' && chars.get(j) == Some(&'<') {
                return None; // a here-document
            }
            if matches!(chars.get(j), Some('>' | '|')) {
                j += 1;
            }
            if chars.get(j) == Some(&'&') {
                j += 1;
                while chars.get(j).is_some_and(|d| d.is_ascii_digit() || *d == '-') {
                    j += 1;
                }
                i = j;
                continue;
            }
            while chars.get(j) == Some(&' ') {
                j += 1;
            }
            let mut target = String::new();
            let mut target_quote = None;
            while let Some(&t) = chars.get(j) {
                if let Some(q) = target_quote {
                    if t == q {
                        target_quote = None;
                    } else {
                        target.push(t);
                    }
                } else if t == '"' || t == '\'' {
                    target_quote = Some(t);
                } else if " &;|<>\n\r()".contains(t) {
                    break;
                } else {
                    target.push(t);
                }
                j += 1;
            }
            if target_quote.is_some() || target.is_empty() {
                return None;
            }
            redirects.push(target);
            i = j;
        } else if matches!(c, ';' | '\n' | '\r' | '|' | '&') {
            let joiner = match (c, next) {
                ('&', Some('&')) => "&&".to_string(),
                ('|', Some('|')) => "||".to_string(),
                ('|', Some('&')) => "|&".to_string(),
                _ => c.to_string(),
            };
            i += joiner.len();
            end(&mut current, &mut redirects, &mut segments, Some(joiner));
        } else {
            current.push(c);
            i += 1;
        }
    }
    if quote.is_some() {
        return None;
    }
    end(&mut current, &mut redirects, &mut segments, None);
    Some(segments)
}

fn tokenize(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut current = String::new();
    let (mut quote, mut quoted, mut expands) = (None, false, false);
    for (i, &c) in chars.iter().enumerate() {
        if quote != Some('\'') {
            let dollar = c == '$'
                && chars
                    .get(i + 1)
                    .is_some_and(|n| n.is_alphanumeric() || "_{(@*#?$!-'\"".contains(*n));
            expands |= dollar || c == '`';
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                current.push(c);
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                quoted = true;
            }
            ' ' | '\t' => {
                if !current.is_empty() || quoted {
                    tokens.push(Token {
                        text: std::mem::take(&mut current),
                        quoted,
                        expands,
                    });
                    (quoted, expands) = (false, false);
                }
            }
            // An escape or a brace list changes the word in ways not followed here.
            '\\' => {
                expands = true;
                current.push(c);
            }
            '{' => {
                expands |= chars[i..].contains(&'}');
                current.push(c);
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() || quoted {
        tokens.push(Token {
            text: current,
            quoted,
            expands,
        });
    }
    tokens
}

/// The files and folders a command names.
#[derive(Debug, Default)]
pub struct Subjects {
    pub paths: Vec<PathBuf>,
    /// The folder the command runs in after a leading `cd`; `None` when only the shell knows.
    pub after: Option<PathBuf>,
    pub unexamined: Vec<String>,
}

impl Subjects {
    pub fn fully_examined(&self) -> bool {
        self.unexamined.is_empty()
    }

    pub fn of(command: &str, folder: &Path) -> Self {
        let mut found = Self::default();
        let Some(all) = segments(command.trim()).filter(|s| !s.is_empty()) else {
            found.unexamined.push("unreadable or empty command".into());
            return found;
        };
        let mut rest = all.as_slice();
        let mut after = Some(folder.to_path_buf());
        if let Some(target) = followed_cd(&all) {
            rest = &all[1..];
            after = if target == "-" || target.starts_with('~') || target.contains('$') {
                found.unexamined.push(format!("cd the shell decides: {target}"));
                None
            } else {
                let landed = real_path(folder, Path::new(&target));
                found.paths.push(landed.clone());
                Some(landed)
            };
        }
        let base = after.clone().unwrap_or_else(|| folder.to_path_buf());
        for segment in rest {
            let tokens = tokenize(&segment.text);
            for t in tokens.iter().filter(|t| t.expands) {
                found.unexamined.push(format!("expansion: {}", t.text));
            }
            if follows_links(&tokens) {
                found.unexamined.push(format!("follows links: {}", segment.text));
            }
            for t in tokens.iter().skip(1) {
                found.argument(t, &base);
            }
            for target in &segment.redirects {
                found.redirect(target, &base);
            }
        }
        found.after = after;
        found
    }

    fn argument(&mut self, token: &Token, base: &Path) {
        let text = token.text.as_str();
        if text.is_empty() {
            return;
        }
        if let Some(flag) = text.strip_prefix('-') {
            if let Some((_, value)) = flag.split_once('=') {
                if !value.is_empty() && !value.contains(['*', '?']) {
                    self.classify(value, base);
                }
            } else if !flag.starts_with('-') && (flag.contains('/') || flag.contains("..")) {
                self.unexamined.push(format!("path glued to a flag: {text}"));
            }
            return;
        }
        if !token.quoted && text.starts_with('~') {
            match home_relative(text) {
                Some(path) => self.paths.push(real_path(base, &path)),
                None => self.unexamined.push(format!("tilde: {text}")),
            }
            return;
        }
        if !token.quoted && text.contains(['*', '?', '[']) {
            self.glob(text, base);
            return;
        }
        self.classify(text, base);
    }

    fn classify(&mut self, text: &str, base: &Path) {
        let looks_like_path = text.contains(['/', '\\']) || text == "..";
        if looks_like_path || base.join(text).symlink_metadata().is_ok() {
            self.paths.push(real_path(base, Path::new(text)));
        }
    }

    fn glob(&mut self, text: &str, base: &Path) {
        let (folder, pattern) = match text.rfind('/') {
            Some(i) => (&text[..=i], &text[i + 1..]),
            None => ("", text),
        };
        // ".*" also matches "..".
        if text.contains('[') || folder.contains(['*', '?', '~']) || pattern.starts_with('.') {
            self.unexamined.push(format!("glob: {text}"));
            return;
        }
        let folder = real_path(base, Path::new(folder));
        match std::fs::read_dir(&folder) {
            Ok(entries) => {
                for (i, entry) in entries.enumerate() {
                    let link = entry
                        .and_then(|e| e.file_type())
                        .map_or(true, |t| t.is_symlink());
                    if link || i >= 1000 {
                        self.unexamined.push(format!("glob over links or too much: {text}"));
                        break;
                    }
                }
            }
            Err(_) if !folder.exists() => {}
            Err(_) => self.unexamined.push(format!("unreadable glob: {text}")),
        }
        self.paths.push(folder);
    }

    fn redirect(&mut self, target: &str, base: &Path) {
        if DISCARDS.contains(&target) {
            return;
        }
        let expanded = if target.starts_with('~') {
            home_relative(target)
        } else if target.contains(['$', '*', '?', '`', '\\', '{']) {
            None
        } else {
            Some(PathBuf::from(target))
        };
        match expanded {
            Some(path) => self.paths.push(real_path(base, &path)),
            None => self.unexamined.push(format!("redirect the shell resolves: {target}")),
        }
    }
}

fn home_relative(text: &str) -> Option<PathBuf> {
    if text == "~" {
        dirs::home_dir()
    } else {
        text.strip_prefix("~/")
            .and_then(|rest| dirs::home_dir().map(|h| h.join(rest)))
    }
}

/// The target of a leading `cd x && …` whose later segments do not move again.
fn followed_cd(segments: &[Segment]) -> Option<String> {
    let first = segments.first()?;
    if segments.len() < 2 || first.joiner.as_deref() != Some("&&") || !first.redirects.is_empty() {
        return None;
    }
    let words: Vec<&str> = first.text.split_whitespace().collect();
    let [cd, target] = words.as_slice() else {
        return None;
    };
    let moves_again = segments[1..].iter().any(|s| {
        matches!(s.text.split_whitespace().next(), Some("cd" | "pushd" | "popd"))
    });
    (*cd == "cd" && !target.contains(['"', '\'', '\\']) && !moves_again)
        .then(|| target.to_string())
}

fn follows_links(tokens: &[Token]) -> bool {
    let Some(verb) = tokens.first() else {
        return false;
    };
    tokens.iter().skip(1).any(|t| {
        let flag = t.text.as_str();
        let short = flag.starts_with('-') && !flag.starts_with("--");
        flag == "--follow"
            || flag.starts_with("--dereference")
            || (short && matches!(verb.text.as_str(), "grep" | "egrep" | "fgrep") && flag.contains('R'))
            || (short && matches!(verb.text.as_str(), "rg" | "du" | "ls") && flag.contains('L'))
    })
}

const SAFE_VERBS: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "file", "stat", "du", "df", "grep", "rg", "egrep", "fgrep",
    "pwd", "whoami", "hostname", "date", "uname", "which", "type", "basename", "dirname",
    "realpath", "readlink", "echo", "printf", "tree", "diff", "cmp", "md5sum", "sha256sum",
];

/// Whether every part of the line only reads.
pub fn is_read_only(command: &str) -> bool {
    let text = command.trim();
    if text.is_empty()
        || text.contains("$(")
        || text.contains('`')
        || text.starts_with(['|', '&', ';'])
        || text.ends_with(['|', '&', ';', '\\'])
    {
        return false;
    }
    let Some(all) = segments(text).filter(|s| !s.is_empty()) else {
        return false;
    };
    all.iter().enumerate().all(|(i, segment)| {
        if segment.joiner.as_deref() == Some("&")
            || segment.redirects.iter().any(|r| !DISCARDS.contains(&r.as_str()))
        {
            return false;
        }
        let words = tokenize(&segment.text);
        match words.first() {
            None => true,
            Some(w) if w.text == "cd" => i == 0 && words.len() == 2 && !words[1].quoted,
            Some(_) => is_one_read(&words),
        }
    })
}

fn is_one_read(words: &[Token]) -> bool {
    let verb = words[0].text.as_str();
    if verb.contains(['=', '/']) {
        return false;
    }
    let args: Vec<&str> = words[1..].iter().map(|w| w.text.as_str()).collect();
    let short_flag = |letters: &[char]| {
        args.iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(letters))
    };
    match verb {
        "tail" => !short_flag(&['f', 'F']) && !args.iter().any(|a| a.starts_with("--follow")),
        // Flags of otherwise harmless tools that write or run something.
        "rg" => !args.iter().any(|a| a.starts_with("--pre")),
        "tree" => !short_flag(&['o']),
        "date" => !short_flag(&['s']) && !args.iter().any(|a| a.starts_with("--set")),
        "file" => !short_flag(&['C']) && !args.contains(&"--compile"),
        "hostname" => args.iter().all(|a| a.starts_with('-')),
        "sed" => prints_lines(words),
        _ => SAFE_VERBS.contains(&verb),
    }
}

/// `sed -n 1,20p`, the one form of sed that only reads.
fn prints_lines(words: &[Token]) -> bool {
    let is_flag = |w: &&Token| !w.quoted && w.text.starts_with('-');
    let flags: Vec<&str> = words[1..].iter().filter(is_flag).map(|w| w.text.as_str()).collect();
    if flags.is_empty() || !flags.iter().all(|f| matches!(*f, "-n" | "--quiet" | "--silent")) {
        return false;
    }
    let Some(script) = words[1..].iter().find(|w| !is_flag(w)) else {
        return false;
    };
    script.text.split(';').all(|part| {
        part.strip_suffix('p').is_some_and(|range| {
            range.split(',').count() <= 2
                && range
                    .split(',')
                    .all(|n| n == "$" || (!n.is_empty() && n.chars().all(|c| c.is_ascii_digit())))
        })
    })
}

pub fn is_chain(command: &str) -> bool {
    command.contains(['&', ';', '|', '\n', '\r'])
}

/// How many words name what a program is doing; one when not listed.
fn arity(prefix: &str) -> Option<usize> {
    Some(match prefix {
        "git" | "hg" | "svn" | "dotnet" | "npm" | "npx" | "yarn" | "pnpm" | "bun" | "deno"
        | "cargo" | "go" | "mvn" | "gradle" | "make" | "pip" | "pip3" | "python" | "python3"
        | "poetry" | "uv" | "composer" | "gem" | "bundle" | "docker" | "podman" | "kubectl"
        | "helm" | "apt" | "apt-get" | "brew" | "dnf" | "pacman" | "snap" | "KodinnCli"
        | "systemctl" => 2,
        "dotnet tool" | "dotnet nuget" | "npm run" | "pnpm run" | "bun run" | "deno task"
        | "docker compose" | "aws" | "az" | "gcloud" => 3,
        "journalctl" => 1,
        _ => return None,
    })
}

/// The "always allow" pattern offered for a command; `None` for chains.
pub fn rule_for(command: &str) -> Option<String> {
    let mut command = command.trim();
    // "cd dir && git status" is remembered as the read it is.
    if let Some((cd, inner)) = command.split_once("&&") {
        let inner = inner.trim();
        if cd.trim_start().starts_with("cd ") && !is_chain(inner) && is_read_only(inner) {
            command = inner;
        }
    }
    if is_chain(command) {
        return None;
    }
    let mut tokens: Vec<&str> = Vec::new();
    for t in command.split_whitespace().filter(|t| !t.starts_with('-')) {
        if !tokens.is_empty() && t.contains(['/', '\\', '.']) {
            break;
        }
        tokens.push(t);
    }
    if tokens.is_empty() {
        return None;
    }
    let take = (1..=tokens.len())
        .rev()
        .find_map(|len| arity(&tokens[..len].join(" ")))
        .unwrap_or(1)
        .min(tokens.len());
    Some(format!("{}*", tokens[..take].join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_lines() {
        for ok in ["ls -la", "cat a | grep x", "cd src && ls", "grep x a 2>/dev/null", "sed -n 1,5p f"] {
            assert!(is_read_only(ok), "{ok}");
        }
        for no in [
            "rm a", "ls > out", "cat $(rm a)", "ls `rm a`", "ls & rm a", "ls; rm a", "tail -f log",
            "sed -i s/a/b/ f", "rg --pre=sh x", "./ls", "A=1 ls", "cat <<EOF", "echo 'a",
        ] {
            assert!(!is_read_only(no), "{no}");
        }
    }

    #[test]
    fn rules_name_the_program_and_its_verb() {
        assert_eq!(rule_for("git status -s").as_deref(), Some("git status*"));
        assert_eq!(rule_for("cargo build --release").as_deref(), Some("cargo build*"));
        assert_eq!(rule_for("docker compose up -d").as_deref(), Some("docker compose up*"));
        assert_eq!(rule_for("ls src/x").as_deref(), Some("ls*"));
        assert_eq!(rule_for("git status && rm a"), None);
    }

    #[test]
    fn what_the_shell_would_rewrite_is_unexamined() {
        let dir = std::env::temp_dir();
        for hidden in ["echo $HOME", "echo `id`", r"cat \.\./x", "cat {..,a}/x", "cat .*/x", "cd $X && ls"] {
            assert!(!Subjects::of(hidden, &dir).fully_examined(), "{hidden}");
        }
        assert!(Subjects::of("echo 'costs $5'", &dir).fully_examined());
    }
}
