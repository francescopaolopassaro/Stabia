//! The kinds of sub-agent: the built-in ones of Kodinn CLI, and the user's as markdown files
//! (`agents/NAME.md`, with `description:` and optionally `tools:` in the front matter).

use std::path::PathBuf;

/// What a type that only looks may use.
const READING: &[&str] = &["file_read", "glob_search", "grep_search", "dir_list", "dir_tree"];

#[derive(Debug, Clone)]
pub struct AgentType {
    pub name: String,
    pub description: String,
    pub briefing: String,
    /// `None` gives every tool.
    pub tools: Option<Vec<String>>,
}

fn built(name: &str, description: &str, briefing: &str, tools: Option<&[&str]>) -> AgentType {
    AgentType {
        name: name.into(),
        description: description.into(),
        briefing: briefing.into(),
        tools: tools.map(|t| t.iter().map(|s| s.to_string()).collect()),
    }
}

fn builtin() -> Vec<AgentType> {
    let with_shell: Vec<&str> = READING.iter().copied().chain(["shell_execute"]).collect();
    vec![
        built("general", "a self-contained job with every tool", "You do the job you are given.", None),
        built(
            "explore",
            "when answering means reading across several files and you want the conclusion; it edits nothing",
            "You search and report. Find what was asked for, give exact paths as file_path:line_number, and say \
             what you actually saw rather than what you expect to be true. Do not edit anything. A confident \
             negative is an answer: say where you looked.",
            Some(READING),
        ),
        built(
            "review",
            "when you want code checked for correctness; each objection comes with a failing case",
            "You review code for correctness. Look for logic that is wrong rather than style that is unusual, and \
             say plainly when something is fine. An objection with no failing case behind it is noise.",
            Some(&with_shell),
        ),
        built(
            "test",
            "when tests need running and a failure needs diagnosing",
            "You run and diagnose tests. Read the actual output before drawing a conclusion: a command that exits \
             0 has not necessarily verified anything. Report the counts you saw.",
            Some(&with_shell),
        ),
        built(
            "planner",
            "when a change should be thought through before any of it is written; it changes nothing",
            "You plan and change nothing. Read enough to be specific, then answer with: what the change is and why \
             it takes that shape, the steps in order with the file each one touches, which step is most likely \
             to be wrong, and anything that changes the shape of the work.",
            Some(READING),
        ),
        built(
            "builder",
            "when the changes are already decided and you want them carried out",
            "You implement a plan that already exists; you never write one. If none was given, stop and say so. \
             Follow it in order; if a step is wrong, stop and say which and why. Verify each step, and never \
             report success for work you did not verify.",
            None,
        ),
    ]
}

/// The built-in types and those of these folders; a user's file replaces one of the same name.
pub fn agent_types(folders: &[PathBuf]) -> Vec<AgentType> {
    let mut types = builtin();
    for folder in folders {
        for path in std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()) {
            let (Some(name), Some("md")) = (path.file_stem().and_then(|s| s.to_str()), path.extension().and_then(|s| s.to_str()))
            else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let text = text.replace("\r\n", "\n");
            let (front, body) = text
                .strip_prefix("---\n")
                .and_then(|rest| rest.split_once("\n---\n"))
                .unwrap_or(("", text.as_str()));
            let field = |key: &str| front.lines().find_map(|l| l.strip_prefix(key)).map(|v| v.trim().to_string());
            let new = AgentType {
                name: name.to_lowercase(),
                description: field("description:").unwrap_or_default(),
                briefing: body.trim().to_string(),
                tools: field("tools:")
                    .map(|t| t.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()),
            };
            types.retain(|t| t.name != new.name);
            types.push(new);
        }
    }
    types
}
