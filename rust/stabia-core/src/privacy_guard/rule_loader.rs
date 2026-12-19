// Lazy-initialized YAML rules loading. Supports embedded resources, files, or strings.
// Thread-safe via once_cell::sync::Lazy (stable before std::sync::LazyLock).

use crate::privacy_guard::rules_document::RulesDocument;
use anyhow::Context;
use once_cell::sync::Lazy;
use std::io::Read;
use std::path::Path;

static LAZY_RULES: Lazy<RulesDocument> = Lazy::new(load_from_file_or_default);

fn load_from_file_or_default() -> RulesDocument {
    // Try loading from a bundled/rules.yaml path relative to the project root
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").ok();
    let paths_to_try = manifest_dir
        .as_ref()
        .map(|dir| vec![
            format!("{}/assets/rules.yaml", dir),
            format!("{}/stabia-core/assets/rules.yaml", dir),
        ])
        .unwrap_or_default();

    for path in &paths_to_try {
        if let Ok(doc) = load_from_file(path) {
            return doc;
        }
    }

    // If no external rules file is found, return an empty document.
    // This allows the library to function without pre-bundled rules.
    tracing::warn!("No rules.yaml found; using empty ruleset");
    RulesDocument {
        countries: vec![],
        global_negative_keywords: vec![],
    }
}

/// Load rules from a file path.
pub fn load_from_file(file_path: &str) -> anyhow::Result<RulesDocument> {
    let path = Path::new(file_path);
    if !path.exists() {
        anyhow::bail!("Rules YAML file not found: {}", file_path);
    }
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("Failed to open rules file: {}", file_path))?;
    let mut yaml_content = String::new();
    file.read_to_string(&mut yaml_content)
        .with_context(|| format!("Failed to read rules file: {}", file_path))?;
    load_from_string(&yaml_content)
}

/// Load rules from a YAML string.
pub fn load_from_string(yaml_content: &str) -> anyhow::Result<RulesDocument> {
    let doc: RulesDocument = serde_yaml::from_str(yaml_content)
        .context("Failed to deserialize rules YAML")?;
    Ok(doc)
}

/// Access the globally cached rules document (lazy-loaded once).
pub fn rules() -> &'static RulesDocument {
    &LAZY_RULES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_rules_from_valid_yaml() {
        let yaml = r#"
countries:
  - code: IT
    label: Italy
    rules: []
global_negative_keywords: []
"#;
        let doc = load_from_string(yaml).expect("Should parse valid YAML");
        assert_eq!(doc.countries.len(), 1);
        assert_eq!(doc.countries[0].code, "IT");
        assert_eq!(doc.countries[0].label, "Italy");
    }

    #[test]
    fn test_load_empty_rules() {
        let yaml = r#"
countries: []
global_negative_keywords: []
"#;
        let doc = load_from_string(yaml).expect("Should parse empty rules");
        assert!(doc.countries.is_empty());
        assert!(doc.global_negative_keywords.is_empty());
    }

    #[test]
    fn test_load_invalid_yaml_fails() {
        let result = load_from_string("invalid: [yaml: unclosed");
        assert!(result.is_err());
    }
}
