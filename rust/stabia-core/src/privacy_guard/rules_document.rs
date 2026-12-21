// Rules document structures for Stabia privacy guard.
// PKL/YAML-compatible — parsed via pkl-parser → serde_json::Value → these structs.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RulesDocument {
    #[serde(default = "Vec::new")]
    pub countries: Vec<CountryConfig>,

    #[serde(default = "Vec::new")]
    pub global_negative_keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CountryConfig {
    #[serde(rename = "code")]
    pub code: String,

    #[serde(rename = "label", default)]
    pub label: String,

    #[serde(default = "Vec::new")]
    pub rules: Vec<RuleEntry>,
}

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

/// Deserialize a field that may come as an integer, float, or numeric string.
/// Works with both PKL and YAML-derived serde_json::Value.
fn deserialize_int_str<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as SerdeError;
    let v = Value::deserialize(deserializer)?;
    match v {
        Value::Number(n) => n
            .to_i64()
            .map(|i| i as i32)
            .ok_or_else(|| SerdeError::custom(format!("integer out of range: {}", n))),
        Value::String(s) => s.parse::<i32>().map_err(SerdeError::custom),
        _ => Err(SerdeError::custom("expected integer")),
    }
}

/// Deserialize a field that may come as null, empty string, or string array.
/// Works with both PKL and YAML-derived serde_json::Value.
fn deserialize_string_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as SerdeError;
    let v = Value::deserialize(deserializer)?;
    match v {
        Value::Null => Ok(vec![]),
        Value::String(s) if s.trim().is_empty() => Ok(vec![]),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(String::from)
                    .ok_or_else(|| SerdeError::custom("expected string in sequence"))
            })
            .collect(),
        // Accept single string as one-item array (YAML convenience)
        Value::String(s) => Ok(vec![s.clone()]),
        _ => Ok(vec![]),
    }
}

/// Deserialize an optional field: null → None, string → None, array → Some(array).
/// Works with both PKL and YAML-derived serde_json::Value.
fn deserialize_string_opt_or_none<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as SerdeError;
    let v = Value::deserialize(deserializer)?;
    match v {
        Value::Null => Ok(None),
        Value::Array(items) => {
            let strings: Vec<String> = items
                .iter()
                .filter_map(|item| item.as_str().map(String::from))
                .collect();
            Ok(Some(strings))
        }
        Value::String(_) => Ok(None),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pkl;

    #[test]
    fn test_parse_sample_rules() {
        let pkl_content = r#"
countries: [
    {
        code: "IT",
        label: "Italy",
        rules: [
            {
                category: "Email",
                pattern: "[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\\.[a-zA-Z]{2,}",
                baseWeight: 15,
                validatorName: "",
                contextKeywords: [],
                isHighConfidence: true,
                complianceTags: ["GDPR"],
                requiresContext: false,
                negativeKeywords: null
            },
            {
                category: "Italian Tax Code (CF)",
                pattern: "[A-Z]{6}[0-9LMNPQRSTUV]{2}[ABCDEHLMPRST][0-9LMNPQRSTUV]{2}[A-Z][0-9LMNPQRSTUV]{3}[A-Z]",
                baseWeight: 80,
                validatorName: "CF_IT",
                contextKeywords: [],
                isHighConfidence: true,
                complianceTags: ["GDPR"],
                requiresContext: false,
                negativeKeywords: null
            }
        ]
    },
    {
        code: "US",
        label: "United States",
        rules: [
            {
                category: "Credit Card",
                pattern: "\\d{4}[- ]?\\d{4}[- ]?\\d{4}[- ]?\\d{4}",
                baseWeight: 75,
                validatorName: "LUHN",
                contextKeywords: ["payment", "card"],
                isHighConfidence: false,
                complianceTags: ["PCI-DSS"],
                requiresContext: true,
                negativeKeywords: ["receipt"]
            }
        ]
    }
]
global_negative_keywords: ["invoice", "order", "reference"]
"#;

        let json_value = pkl::parse_pkl(pkl_content).expect("Failed to parse PKL");
        let doc: RulesDocument = serde_json::from_value(json_value)
            .expect("Failed to deserialize rules into struct");
        assert_eq!(doc.countries.len(), 2);
        assert_eq!(doc.countries[0].code, "IT");
        assert_eq!(doc.countries[0].rules.len(), 2);
        assert_eq!(doc.countries[0].rules[0].category, "Email");
        assert_eq!(doc.countries[0].rules[1].validator_name, "CF_IT");
        assert_eq!(doc.global_negative_keywords.len(), 3);
        assert_eq!(doc.global_negative_keywords[0], "invoice");
    }
}
