// Lazy-initialized PKL rules loading. Supports bundled .pkl files, custom paths, or strings.
// Thread-safe via once_cell::sync::Lazy (stable before std::sync::LazyLock).

use crate::pkl;
use crate::privacy_guard::rules_document::RulesDocument;
use anyhow::Context;
use once_cell::sync::Lazy;
use std::io::Read;
use std::path::Path;

static LAZY_RULES: Lazy<RulesDocument> = Lazy::new(load_from_file_or_default);

fn load_from_file_or_default() -> RulesDocument {
    // Try loading from a bundled rules.pkl path relative to the project root
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").ok();
    let paths_to_try = manifest_dir
        .as_ref()
        .map(|dir| vec![
            format!("{}/assets/rules.pkl", dir),
            format!("{}/stabia-core/assets/rules.pkl", dir),
            // Fallback legacy: try yaml as well for backwards-compat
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
    tracing::warn!("No rules.pkl found; using empty ruleset");
    RulesDocument {
        countries: vec![],
        global_negative_keywords: vec![],
    }
}

/// Load rules from a file path (.pkl or .yaml).
pub fn load_from_file(file_path: &str) -> anyhow::Result<RulesDocument> {
    let path = Path::new(file_path);
    if !path.exists() {
        anyhow::bail!("Rules file not found: {}", file_path);
    }
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("Failed to open rules file: {}", file_path))?;
    let mut content = String::new();
    file.read_to_string(&mut content)
        .with_context(|| format!("Failed to read rules file: {}", file_path))?;
    load_from_string(&content)
}

/// Load rules from a PKL (or YAML-compatible) string.
/// The pkl parser accepts YAML-like syntax, so both formats work.
pub fn load_from_string(content: &str) -> anyhow::Result<RulesDocument> {
    let json_value = pkl::parse_pkl(content)
        .context("Failed to parse rules PKL")?;
    let doc: RulesDocument = serde_json::from_value(json_value)
        .context("Failed to deserialize rules into struct")?;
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
    fn test_load_rules_from_valid_pkl() {
        let pkl_content = r#"
countries: [
    { code: "IT", label: "Italy", rules: [] }
]
global_negative_keywords: []
"#;
        let doc = load_from_string(pkl_content).expect("Should parse valid PKL");
        assert_eq!(doc.countries.len(), 1);
        assert_eq!(doc.countries[0].code, "IT");
        assert_eq!(doc.countries[0].label, "Italy");
    }

    #[test]
    fn test_load_empty_rules() {
        let pkl_content = r#"countries: []; global_negative_keywords: []"#;
        let doc = load_from_string(pkl_content).expect("Should parse empty rules");
        assert!(doc.countries.is_empty());
        assert!(doc.global_negative_keywords.is_empty());
    }

    #[test]
    fn test_load_invalid_pkml_fails() {
        let result = load_from_string("{ unclosed");
        assert!(result.is_err());
    }
}
