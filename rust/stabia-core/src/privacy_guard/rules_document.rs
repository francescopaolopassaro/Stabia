// ------------------------------------------------------------------------------
// Stabia — Privacy Guard: Data Models
// Copyright © 2026 Francesco Paolo Passaro
// Licensed under the MIT License. See LICENSE file in the project root.
//
// YAML-driven PII rule schema: RulesDocument → CountryConfig → RuleEntry.
// Mirrors Caveman.PrivacyGuard.Models.RulesDocument / CountryConfig / RuleEntry.
// ------------------------------------------------------------------------------

use serde::{Deserialize, Serialize};

/// Top-level YAML document containing rules for every supported country.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RulesDocument {
    #[serde(default = "Vec::new")]
    pub countries: Vec<CountryConfig>,

    /// Global anti-trigger words applied to all requires_context rules.
    #[serde(default = "Vec::new")]
    pub global_negative_keywords: Vec<String>,
}

/// Configuration for a single jurisdiction (country code + label).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CountryConfig {
    #[serde(rename = "code")]
    pub code: String,

    #[serde(rename = "label", default)]
    pub label: String,

    #[serde(default = "Vec::new")]
    pub rules: Vec<RuleEntry>,
}

/// A single detection rule with regex pattern, weight, validator name and metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleEntry {
    #[serde(rename = "category")]
    pub category: String,

    #[serde(rename = "pattern")]
    pub pattern: String,

    #[serde(rename = "baseWeight", deserialize_with = "deserialize_int_str")]
    pub base_weight: i32,

    #[serde(rename = "validatorName", default)]
    pub validator_name: String,

    #[serde(
        rename = "contextKeywords",
        default = "default_context_keywords",
        deserialize_with = "deserialize_string_vec"
    )]
    pub context_keywords: Vec<String>,

    #[serde(rename = "isHighConfidence", default)]
    pub is_high_confidence: bool,

    #[serde(
        rename = "complianceTags",
        default = "default_compliance_tags",
        deserialize_with = "deserialize_string_vec"
    )]
    pub compliance_tags: Vec<String>,

    #[serde(rename = "requiresContext", default)]
    pub requires_context: bool,

    #[serde(
        rename = "negativeKeywords",
        default = "default_empty_vec",
        deserialize_with = "deserialize_string_opt_or_none"
    )]
    pub negative_keywords: Option<Vec<String>>,
}

fn default_context_keywords() -> Vec<String> { vec![] }
fn default_compliance_tags() -> Vec<String> { vec![] }
fn default_empty_vec() -> Option<Vec<String>> { None }

fn deserialize_int_str<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as SerdeError;
    let v = serde_yaml::Value::deserialize(deserializer)?;
    match v {
        serde_yaml::Value::Integer(n) => Ok(n as i32),
        serde_yaml::Value::Float(n) => Ok(*n as i32),
        serde_yaml::Value::String(s) => s.parse::<i32>().map_err(SerdeError::custom),
        _ => Err(SerdeError::custom("expected integer")),
    }
}

fn deserialize_string_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as SerdeError;
    let v = serde_yaml::Value::deserialize(deserializer)?;
    match v {
        serde_yaml::Value::Null => Ok(vec![]),
        serde_yaml::Value::String(s) if s.trim().is_empty() => Ok(vec![]),
        serde_yaml::Value::Sequence(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(String::from)
                    .ok_or_else(|| SerdeError::custom("expected string in sequence"))
            })
            .collect(),
        _ => Ok(vec![]),
    }
}

fn deserialize_string_opt_or_none<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = serde_yaml::Value::deserialize(deserializer)?;
    match v {
        serde_yaml::Value::Null => Ok(None),
        serde_yaml::Value::Sequence(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(String::from))
            .collect::<Vec<_>>()
            .into_iter()
            .next()
            .map(|_| items.iter().filter_map(|item| item.as_str().map(String::from)).collect::<Vec<_>>())
            .or(Ok(Some(vec![])))?,
        serde_yaml::Value::String(_) => Ok(None),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_sample_rules() {
        let yaml = r#"
countries:
  - code: IT
    label: Italy
    rules:
      - category: Email
        pattern: '[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\\.[a-zA-Z]{2,}'
        baseWeight: 15
        validatorName: ""
        contextKeywords: []
        isHighConfidence: true
        complianceTags: ["GDPR"]
      - category: Italian Tax Code (CF)
        pattern: '[A-Z]{6}[0-9LMNPQRSTUV]{2}[ABCDEHLMPRST][0-9LMNPQRSTUV]{2}[A-Z][0-9LMNPQRSTUV]{3}[A-Z]'
        baseWeight: 80
        validatorName: CF_IT
        contextKeywords: []
        isHighConfidence: true
        complianceTags: ["GDPR"]
  - code: US
    label: United States
    rules:
      - category: Credit Card
        pattern: '\\d{4}[- ]?\\d{4}[- ]?\\d{4}[- ]?\\d{4}'
        baseWeight: 75
        validatorName: LUHN
        contextKeywords: ["payment", "card"]
        isHighConfidence: false
        complianceTags: ["PCI-DSS"]
global_negative_keywords:
  - "invoice"
  - "order"
  - "reference"
"#;

        let doc: RulesDocument = serde_yaml::from_str(yaml).expect("Failed to parse rules");
        assert_eq!(doc.countries.len(), 2);
        assert_eq!(doc.countries[0].code, "IT");
        assert_eq!(doc.countries[0].rules.len(), 2);
        assert_eq!(doc.countries[0].rules[0].category, "Email");
        assert_eq!(doc.countries[0].rules[1].validator_name, "CF_IT");
        assert_eq!(doc.global_negative_keywords.len(), 3);
        assert_eq!(doc.global_negative_keywords[0], "invoice");
    }
}
