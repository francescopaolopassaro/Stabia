//! The part of JSON Schema a required output needs: type, properties, required, items, enum and
//! additionalProperties=false.

use serde_json::Value;

/// What is wrong with `value`, by path; empty when it fits.
pub fn check(schema: &Value, value: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    walk(schema, value, "$", &mut problems);
    problems
}

fn is(value: &Value, kind: &str) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn walk(schema: &Value, value: &Value, path: &str, problems: &mut Vec<String>) {
    let kinds: Vec<&str> = match &schema["type"] {
        Value::String(one) => vec![one],
        Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !kinds.is_empty() && !kinds.iter().any(|k| is(value, k)) {
        problems.push(format!("{path}: expected {}", kinds.join(" or ")));
        return;
    }
    if let Some(allowed) = schema["enum"].as_array().filter(|a| !a.contains(value)) {
        problems.push(format!("{path}: one of {}", Value::Array(allowed.clone())));
    }
    if let Some(object) = value.as_object() {
        for name in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !object.contains_key(name) {
                problems.push(format!("{path}.{name}: missing"));
            }
        }
        for (name, inner) in object {
            match schema["properties"].get(name) {
                Some(sub) => walk(sub, inner, &format!("{path}.{name}"), problems),
                None if schema["additionalProperties"] == false => problems.push(format!("{path}.{name}: not expected")),
                None => {}
            }
        }
    }
    if let (Some(array), Some(items)) = (value.as_array(), schema.get("items")) {
        for (i, inner) in array.iter().enumerate() {
            walk(items, inner, &format!("{path}[{i}]"), problems);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_value_is_held_to_its_schema() {
        let schema = serde_json::json!({"type": "object", "required": ["n", "tags"], "additionalProperties": false,
            "properties": {"n": {"type": "integer"}, "tags": {"type": "array", "items": {"enum": ["a", "b"]}}}});
        assert!(super::check(&schema, &serde_json::json!({"n": 1, "tags": ["a"]})).is_empty());
        let problems = super::check(&schema, &serde_json::json!({"n": "1", "tags": ["c"], "x": 0}));
        assert_eq!(problems.len(), 3, "{problems:?}");
    }
}
