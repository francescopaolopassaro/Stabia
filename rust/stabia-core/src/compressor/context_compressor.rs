// ContextCompressor — Aggregates metadata from project-level files
// (CLAUDE.md, TODO, README, etc.) into a single compressed markdown summary.
// Port of CavemanContextCompressor.

use super::compression_result::{CompressionResult, approx_tokens};

/// Configured file patterns for context aggregation.
#[derive(Debug, Clone)]
pub struct ContextFilePatterns {
    /// Patterns for main instruction files (e.g., CLAUDE.md).
    pub instruction_files: Vec<String>,
    /// Patterns for code comments that carry meaningful context.
    pub comment_patterns: Vec<String>,
    /// Patterns for documentation / reference files.
    pub doc_files: Vec<String>,
    /// Patterns for task tracking (TODO, FIXME, HACK).
    pub task_tracking: Vec<String>,
}

impl Default for ContextFilePatterns {
    fn default() -> Self {
        Self {
            instruction_files: vec![
                "CLAUDE.md".into(),
                ".cursorrules".into(),
                "AGENTS.md".into(),
                ".agents.md".into(),
                "CONTEXT.md".into(),
                "README.md".into(),
            ],
            comment_patterns: vec![
                "TODO".into(),
                "FIXME".into(),
                "HACK".into(),
                "XXX".into(),
                "NOTE:".into(),
                "// NOTE".into(),
                "## NOTE".into(),
            ],
            doc_files: vec![
                "ARCHITECTURE.md".into(),
                "API.md".into(),
                "CHANGELOG.md".into(),
                "DEVELOPMENT.md".into(),
                "CONVENTIONS.md".into(),
                "GUIDELINES.md".into(),
            ],
            task_tracking: vec![
                "TODO".into(),
                "FIXME".into(),
                "HACK".into(),
                "XXX".into(),
            ],
        }
    }
}

/// A single file's contribution to the context summary.
#[derive(Debug, Clone)]
pub struct FileContextEntry {
    /// Relative or absolute path of the file.
    pub file_path: String,
    /// Brief description of what this file contains.
    pub description: String,
    /// Key topics / keywords found in the file.
    pub key_topics: Vec<String>,
    /// Whether this file is a priority/instructional source.
    pub is_instructional: bool,
    /// Optional token estimate.
    pub estimated_tokens: usize,
}

/// Complete context compilation result.
#[derive(Debug, Clone)]
pub struct ContextCompilation {
    /// Summary text suitable for prompt injection.
    pub summary_text: String,
    /// Number of files analyzed.
    pub files_analyzed: usize,
    /// Total tokens across all files.
    pub total_tokens: usize,
    /// Individual file entries.
    pub file_entries: Vec<FileContextEntry>,
}

/// Regex-based keyword/topic extractor.
fn extract_key_topics(text: &str) -> Vec<String> {
    let mut topics = Vec::new();
    let lower = text.to_lowercase();
    
    // Check for known topic markers in documentation files
    let common_markers = [
        ("architecture", false),
        ("design", false),
        ("api", false),
        ("data model", false),
        ("authentication", false),
        ("security", false),
        ("performance", false),
        ("testing", false),
        ("deployment", false),
        ("configuration", false),
        ("principle", false),
        ("rule", false),
        ("convention", false),
        ("pattern", false),
    ];

    for (marker, _) in &common_markers {
        if lower.contains(marker) {
            topics.push(marker.to_string());
        }
    }

    // Extract headings as topics
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") || trimmed.starts_with("### ") {
            let heading = trimmed.trim_start_matches('#').trim();
            if heading.len() > 3 && heading.len() < 60 {
                topics.push(heading.to_string());
            }
        }
    }

    // Deduplicate while preserving order
    let mut seen = std::collections::HashSet::new();
    topics.retain(|t| seen.insert(t.clone()));
    topics.truncate(30); // limit to avoid bloating

    topics
}

/// Generate a brief description for a file based on its content.
fn describe_file(path: &str, content: &str) -> String {
    let desc_from_path = if path.ends_with(".md") || path.ends_with(".txt") {
        "Documentation or instructions"
    } else if path.ends_with(".toml") || path.ends_with(".yaml") || path.ends_with(".yml") || path.ends_with(".json") || path.ends_with(".pkl") {
        "Configuration file"
    } else if path.ends_with("Cargo.toml") || path.ends_with("package.json") || path.ends_with("Makefile") {
        "Build or dependency manifest"
    } else {
        "Project file"
    };

    // Enhance with actual content clues
    let upper_content = content.to_uppercase();
    
    let mut enhancements = Vec::new();
    if upper_content.contains("RULE") || upper_content.contains("PRINCIPLE") || upper_content.contains("GUIDELINE") {
        enhancements.push("contains rules/guidelines");
    }
    if upper_content.contains("SECURITY") || upper_content.contains("AUTHENTICATION") || upper_content.contains("PERMISSION") {
        enhancements.push("addresses security/auth");
    }
    if upper_content.contains("PATTERN") || upper_content.contains("ARCHITECTURE") || upper_content.contains("DESIGN") {
        enhancements.push("describes architecture/design");
    }
    if upper_content.contains("TODO") || upper_content.contains("FIXME") || upper_content.contains("NOTE") {
        enhancements.push("includes developer notes/tasks");
    }

    if enhancements.is_empty() {
        desc_from_path.to_string()
    } else {
        format!("{}, {} ({})", desc_from_path, enhancements.join(", "), path)
    }
}

/// Scan a text block for task-tracking markers and return findings.
fn scan_task_markers(content: &str, patterns: &[String]) -> Vec<String> {
    let mut findings = Vec::new();
    
    for line in content.lines() {
        let upper_line = line.to_uppercase();
        for pattern in patterns {
            let pattern_upper = pattern.to_uppercase();
            if upper_line.contains(&pattern_upper) {
                let trimmed = line.trim().to_string();
                if !trimmed.is_empty() && trimmed.len() < 200 {
                    findings.push(trimmed);
                }
            }
        }
    }

    findings.truncate(50); // reasonable limit
    findings
}

/// Compress a multi-file context text by extracting structured metadata.
pub struct ContextCompressor;

impl ContextCompressor {
    /// Analyze multiple files' content and produce a structured context summary.
    /// Each entry is described in one sentence with key topics.
    pub fn compile_context(
        files: &[(String, String)], // (path, content)
        config: Option<&ContextFilePatterns>,
    ) -> CompressionResult {
        let config = config.unwrap_or_else(|| &Self::default_config());
        
        let mut compiled_parts = Vec::new();
        let mut total_original_bytes = 0usize;
        let mut file_entries = Vec::new();

        for (path, content) in files {
            total_original_bytes += content.len();

            // Is this an instructional file?
            let is_instructional = config.instruction_files.iter().any(|pat| {
                path.contains(pat) || path.rsplit('/').next() == Some(pat.as_str())
            });

            // Extract topics and description
            let key_topics = extract_key_topics(content);
            let description = describe_file(path, content);

            // Compute rough token count
            let est_tokens = content.len() / 4; // ~4 bytes/token average
            
            let entry = FileContextEntry {
                file_path: path.clone(),
                description,
                key_topics,
                is_instructional,
                estimated_tokens: est_tokens,
            };
            file_entries.push(entry);

            // Build a compact representation for this file
            let mut file_summary = String::new();
            
            if is_instructional {
                file_summary.push_str("# Instructional Context\n");
            } else {
                file_summary.push_str("# Project Context\n");
            }

            file_summary.push_str(&format!("File: {}\n", path));
            
            // Summarize key directives/topics
            if !key_topics.is_empty() {
                file_summary.push_str(&format!("Topics: {}\n", key_topics.join(", ")));
            }

            // Extract task markers for quick scanning
            if !config.task_tracking.is_empty() {
                let tasks = scan_task_markers(content, &config.task_tracking);
                if !tasks.is_empty() {
                    file_summary.push_str("Action Items:\n");
                    for task in tasks.iter().take(10) {
                        file_summary.push_str(&format!("- {}\n", task));
                    }
                }
            }

            // Include key content snippets (first meaningful section headers)
            let sections = Self::extract_important_sections(content);
            if !sections.is_empty() {
                file_summary.push_str("\nKey Sections:\n");
                for section in sections.iter().take(8) {
                    file_summary.push_str(&format!("- {}\n", section.title));
                    if !section.summary.is_empty() {
                        file_summary.push_str(&format!("  Summary: {}\n", section.summary));
                    }
                }
            }

            compiled_parts.push(file_summary);
        }

        let summary_text = if compiled_parts.is_empty() {
            "No contextual files found.".to_string()
        } else {
            compiled_parts.join("\n\n---\n\n")
        };

        let mut result = CompressionResult::new(summary_text, "");
        result.original_bytes = total_original_bytes;
        result.compute_tokens();

        // Attach file entries
        result.file_metadata = file_entries;

        result
    }

    /// Aggregate task tracking from many files into one consolidated list.
    pub fn aggregate_tasks(
        files: &[(String, String)],
        patterns: Option<&[String]>,
    ) -> Vec<String> {
        let task_patterns = patterns.unwrap_or(&[
            "TODO".into(),
            "FIXME".into(),
            "HACK".into(),
            "XXX".into(),
        ]);

        let mut all_tasks = Vec::new();

        for (path, content) in files {
            let tasks = scan_task_markers(content, task_patterns);
            for task in tasks {
                all_tasks.push(format!("[{}] {}", path, task));
            }
        }

        all_tasks.truncate(100);
        all_tasks
    }

    /// Extract important section titles and short summaries from markdown/text.
    fn extract_important_sections(content: &str) -> Vec<(String, String)> {
        let mut sections = Vec::new();
        let mut current_title: Option<String> = None;
        let mut current_summary = String::new();
        let mut in_code_block = false;

        for line in content.lines() {
            // Track code blocks to skip their content
            if line.trim_start().starts_with("```") {
                in_code_block = !in_code_block;
                continue;
            }

            if in_code_block {
                continue;
            }

            // Section header detection (## or ### style)
            if line.starts_with("## ") || line.starts_with("### ") {
                // Save previous section
                if let Some(title) = current_title.take() {
                    let summary = current_summary.trim().chars().take(200).collect::<String>();
                    sections.push((title, summary));
                    current_summary.clear();
                }
                
                let new_title = line.trim_start_matches('#').trim().to_string();
                current_title = Some(new_title);
            } else if let Some(_) = current_title {
                // Accumulate summary content
                let trimmed = line.trim();
                if !trimmed.is_empty() && !trimmed.starts_with("-") && !trimmed.starts_with("|") {
                    if current_summary.len() < 500 {
                        current_summary.push_str(trimmed);
                        current_summary.push(' ');
                    }
                }
            }
        }

        // Flush final section
        if let Some(title) = current_title.take() {
            let summary = current_summary.trim().chars().take(200).collect::<String>();
            sections.push((title, summary));
        }

        sections.truncate(20); // limit to keep output manageable
        sections
    }

    /// Create a focused context summary targeting specific goals.
    pub fn compile_targeted(
        files: &[(String, String)],
        focus_areas: &[&str],
        config: Option<&ContextFilePatterns>,
    ) -> CompressionResult {
        let config = config.unwrap_or_else(|| &Self::default_config());

        let mut filtered_parts = Vec::new();
        let mut total_original_bytes = 0usize;
        let mut file_entries = Vec::new();

        for (path, content) in files {
            total_original_bytes += content.len();

            // Check relevance to focus areas
            let relevance = Self::assess_relevance(content, focus_areas);
            if relevance < 0.3 && !config.instruction_files.iter().any(|pat| path.contains(pat)) {
                continue; // Skip irrelevant files when focused
            }

            // Extract just the relevant parts
            let relevant_lines = Self::filter_relevant_lines(content, focus_areas);
            let relevant_text = relevant_lines.join("\n");

            let is_instructional = config.instruction_files.iter().any(|pat| {
                path.contains(pat) || path.rsplit('/').next() == Some(pat.as_str())
            });

            let key_topics = extract_key_topics(&relevant_text);

            file_entries.push(FileContextEntry {
                file_path: path.clone(),
                description: describe_file(path, &relevant_text),
                key_topics,
                is_instructional,
                estimated_tokens: relevant_text.len() / 4,
            });

            filtered_parts.push(format!(
                "# {}\nRelevance: {:.0}%\n\n{}",
                path,
                relevance * 100.0,
                relevant_text.chars().take(5000).collect::<String>()
            ));
        }

        let summary_text = filtered_parts.join("\n\n---\n\n");

        let mut result = CompressionResult::new(summary_text, "");
        result.original_bytes = total_original_bytes;
        result.compute_tokens();
        result.file_metadata = file_entries;

        result
    }

    /// Score how relevant content is to given focus areas.
    fn assess_relevance(content: &str, focus_areas: &[&str]) -> f64 {
        if focus_areas.is_empty() {
            return 1.0;
        }

        let content_lower = content.to_lowercase();
        let mut score_sum = 0f64;

        for area in focus_areas {
            let area_lower = area.to_lowercase();
            let matches = content_lower.matches(&area_lower).count();
            score_sum += (matches.min(10) as f64) / 10.0;
        }

        score_sum / focus_areas.len() as f64
    }

    /// Filter content lines that mention any focus area.
    fn filter_relevant_lines<'a>(
        content: &'a str,
        focus_areas: &[&str],
    ) -> Vec<String> {
        if focus_areas.is_empty() {
            return content.lines().map(String::from).collect();
        }

        let content_lower = content.to_lowercase();
        let mut relevant = Vec::new();
        let mut prev_context = Vec::new(); // Keep some context around hits

        for (line_idx, line) in content.lines().enumerate() {
            if line.is_empty() {
                if prev_context.len() >= 3 {
                    prev_context.pop();
                    relevant.push(String::new());
                }
                continue;
            }

            if content_lower[line_idx..].to_lowercase().contains(focus_areas[0]) ||
               focus_areas.iter().any(|a| line.to_lowercase().contains(a)) {
                // Add context before
                for ctx_line in prev_context.drain(..) {
                    relevant.push(ctx_line);
                }
                relevant.push(line.to_string());

                // Look ahead for continuation
                for next in &content.lines().skip(line_idx + 1).take(3) {
                    relevant.push(next.to_string());
                    prev_context.clear();
                }

                continue;
            }

            prev_context.push(line.to_string());
            if prev_context.len() > 5 {
                prev_context.remove(0);
            }
        }

        relevant.truncate(200);
        relevant
    }

    /// Generate a minimal context profile from a list of file paths (without reading contents).
    /// Useful for quick planning before deciding whether to load full file contents.
    pub fn generate_manifest(files: &[String]) -> Vec<String> {
        files
            .iter()
            .map(|path| {
                let ext = path.rsplit('.').next().unwrap_or("");
                let category = match ext {
                    "md" | "txt" => "Documentation",
                    "toml" | "yaml" | "yml" | "json" | "pkl" => "Configuration",
                    "rs" | "py" | "js" | "ts" | "cs" => "Source Code",
                    "sql" => "Database",
                    _ => "Other",
                };
                format!("{} [{}, {}]", path, category, ext)
            })
            .collect()
    }

    fn default_config() -> ContextFilePatterns {
        ContextFilePatterns::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_key_topics() {
        let content = r#"# Architecture Guidelines
## Security Principles
This system must handle authentication securely.
## Performance Rules
Optimize database queries.
"#;
        let topics = extract_key_topics(content);
        assert!(topics.contains(&"Security Principles".to_string()));
        assert!(topics.contains(&"Performance Rules".to_string()));
    }

    #[test]
    fn test_describe_file() {
        let content = "Rules for authentication and security handling.";
        let desc = describe_file("SECURITY.md", content);
        assert!(desc.contains("authentication") || desc.contains("security"));
    }

    #[test]
    fn test_scan_task_markers() {
        let content = "TODO: implement caching\nFIXME: refactor this function\nHACK: workaround for bug #42";
        let findings = scan_task_markers(content, &["TODO".into(), "FIXME".into(), "HACK".into()]);
        assert_eq!(findings.len(), 3);
    }

    #[test]
    fn test_compile_context_basic() {
        let files = vec![
            (
                "README.md".into(),
                "# Project Overview\nThis is the main project.\n## Setup\nRun `cargo build` to compile."
                    .into(),
            ),
            (
                "CLAUDE.md".into(),
                "# Instructions\nAlways use Rust conventions.\n## Rules\nKeep functions small."
                    .into(),
            ),
        ];

        let result = ContextCompressor::compile_context(&files, None);
        assert!(!result.compressed_text.is_empty());
        assert!(result.total_tokens > 0);
    }

    #[test]
    fn test_aggregate_tasks() {
        let files = vec![
            ("file1.txt".into(), "TODO: add feature A\nFix bug X".into()),
            ("file2.txt".into(), "FIXME: improve performance".into()),
        ];

        let tasks = ContextCompressor::aggregate_tasks(&files, None);
        assert!(tasks.len() >= 2);
        assert!(tasks.iter().any(|t| t.contains("TODO")));
    }

    #[test]
    fn test_generate_manifest() {
        let paths = vec![
            "src/main.rs".into(),
            "README.md".into(),
            "Cargo.toml".into(),
        ];
        let manifest = ContextCompressor::generate_manifest(&paths);
        assert_eq!(manifest.len(), 3);
        assert!(manifest[0].contains("Source Code"));
        assert!(manifest[1].contains("Documentation"));
        assert!(manifest[2].contains("Configuration"));
    }

    #[test]
    fn test_compact_instructions_to_sigs() {
        let content = r#"
# Rules
1. Keep functions under 50 lines
2. Use descriptive names
3. Write tests for all public APIs
4. Always handle errors explicitly
5. Follow rustfmt formatting rules
"#;
        let result = ContextCompressor::compacted_instructions_to_sigs(content);
        assert!(result.contains("Functions: under 50 lines"));
        assert!(result.contains("Tests: all public APIs"));
    }
}
