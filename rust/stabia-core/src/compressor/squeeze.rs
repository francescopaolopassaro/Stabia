//! Shortens what tools return before it is sent to the model, as `compression.json` says.
//! The screen still shows it whole.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::code_compressor::{CodeCompressionLevel, CodeCompressor};
use super::structured_compressor::{minify_json, tidy_whitespace};

/// What is done to the code the agent reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CodeMode {
    /// Left as it is, so that edits match it exactly.
    #[default]
    Off,
    /// Comments removed.
    Comments,
    /// Only the outline.
    Skeleton,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CompressionConfig {
    pub enabled: bool,
    /// The tools whose output is shortened.
    pub tools: Vec<String>,
    /// Shorter outputs are left alone.
    pub min_characters: usize,
    /// A longer output keeps its beginning and its end.
    pub max_lines: usize,
    pub code: CodeMode,
    /// Ask the model for short answers.
    pub terse: bool,
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            tools: ["shell_execute", "grep_search", "glob_search", "http_get", "http_post", "dir_tree"].map(String::from).to_vec(),
            min_characters: 2000,
            max_lines: 300,
            code: CodeMode::Off,
            terse: false,
        }
    }
}

pub const TERSE: &str = "Answer as briefly as you can: no preamble, no repetition of the question, \
no closing offer. Keep code, commands, errors and warnings exact and whole.";

/// Runs of the same line become one line and a count.
fn collapse(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let mut times = 1;
        while lines.peek() == Some(&line) {
            lines.next();
            times += 1;
        }
        out.push(line.to_string());
        if times > 2 {
            out.push(format!("[the line above {times} times]"));
        } else if times == 2 {
            out.push(line.to_string());
        }
    }
    out.join("\n")
}

fn head_and_tail(text: String, most: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if most == 0 || lines.len() <= most {
        return text;
    }
    let head = most * 2 / 3;
    let tail = most - head;
    format!(
        "{}\n[... {} lines left out ...]\n{}",
        lines[..head].join("\n"),
        lines.len() - most,
        lines[lines.len() - tail..].join("\n")
    )
}

#[derive(Default)]
pub struct Squeezer {
    file: Option<PathBuf>,
    state: RwLock<(CompressionConfig, u64)>,
}

impl Squeezer {
    pub fn new(config: CompressionConfig) -> Self {
        Self { file: None, state: RwLock::new((config, 0)) }
    }

    pub fn open(home: &Path) -> Result<Self, String> {
        let squeezer = Self { file: Some(home.join("compression.json")), ..Default::default() };
        squeezer.reload()?;
        Ok(squeezer)
    }

    pub fn reload(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let config = match std::fs::read_to_string(file) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("compression.json: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => CompressionConfig::default(),
            Err(e) => return Err(format!("compression.json: {e}")),
        };
        self.state.write().unwrap_or_else(|e| e.into_inner()).0 = config;
        Ok(())
    }

    pub fn config(&self) -> CompressionConfig {
        self.state.read().unwrap_or_else(|e| e.into_inner()).0.clone()
    }

    pub fn change(&self, edit: impl FnOnce(&mut CompressionConfig)) -> Result<(), String> {
        let mut config = self.config();
        edit(&mut config);
        if let Some(file) = &self.file {
            let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(file, text).map_err(|e| format!("compression.json: {e}"))?;
        }
        self.state.write().unwrap_or_else(|e| e.into_inner()).0 = config;
        Ok(())
    }

    /// Characters not sent so far.
    pub fn saved(&self) -> u64 {
        self.state.read().unwrap_or_else(|e| e.into_inner()).1
    }

    /// What the model is given for the output of `tool`.
    pub fn squeeze(&self, tool: &str, arguments: &Value, output: String) -> String {
        let config = self.config();
        if !config.enabled || output.len() < config.min_characters {
            return output;
        }
        let shorter = if tool == "file_read" {
            let level = match config.code {
                CodeMode::Off => return output,
                CodeMode::Comments => CodeCompressionLevel::CommentsOnly,
                CodeMode::Skeleton => CodeCompressionLevel::Skeletonize,
            };
            let short = CodeCompressor::compress(&output, level, arguments["file"].as_str()).0;
            format!("[shortened view: read with compression off before editing]\n{short}")
        } else if config.tools.iter().any(|t| t == tool) {
            let text = match serde_json::from_str::<Value>(&output) {
                Ok(_) => minify_json(&output),
                Err(_) => collapse(&tidy_whitespace(&output)),
            };
            head_and_tail(text, config.max_lines)
        } else {
            return output;
        };
        if shorter.len() >= output.len() {
            return output;
        }
        self.state.write().unwrap_or_else(|e| e.into_inner()).1 += (output.len() - shorter.len()) as u64;
        shorter
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_shortened_only_as_asked() {
        let noisy = "same line\n".repeat(400) + "the error";
        let squeezer = Squeezer::new(CompressionConfig::default());
        assert_eq!(squeezer.squeeze("shell_execute", &Value::Null, noisy.clone()), noisy, "off");
        squeezer.change(|c| c.enabled = true).unwrap();
        let short = squeezer.squeeze("shell_execute", &Value::Null, noisy.clone());
        assert!(short.contains("400 times") && short.ends_with("the error"), "{short}");
        assert_eq!(squeezer.squeeze("file_read", &Value::Null, noisy.clone()), noisy, "code is off");
        assert!(squeezer.saved() > 1000);
    }
}
