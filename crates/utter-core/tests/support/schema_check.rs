//! Checks a JSON value against the subset of JSON Schema the files in `formats/` use: `type`,
//! `enum`, `pattern`, `minLength`, `minimum`, `properties`, `required`,
//! `additionalProperties: false` and `items`, at any depth.

use regex::Regex;
use serde_json::Value;
use std::path::Path;

/// A schema file in `crates/utter-core/formats/`, parsed; found above whichever crate's tests run.
pub fn load(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .map(|dir| dir.join("crates/utter-core/formats").join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("no crates/utter-core/formats/{name}"));
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()));
    serde_json::from_str(&text).expect("a schema is JSON")
}

/// Every way `value` breaks `schema`, sorted; empty when it conforms.
pub fn problems(value: &Value, schema: &Value) -> Vec<String> {
    let mut found = check(value, schema, "");
    found.sort();
    found
}

/// The rule's `type`, as a list.
pub fn types(rule: &Value) -> Vec<String> {
    match &rule["type"] {
        Value::Array(list) => list
            .iter()
            .filter_map(|t| t.as_str().map(str::to_owned))
            .collect(),
        Value::String(one) => vec![one.clone()],
        _ => vec![String::new()],
    }
}

fn check(value: &Value, rule: &Value, path: &str) -> Vec<String> {
    let here = if path.is_empty() {
        String::new()
    } else {
        format!("{path}: ")
    };
    let types = types(rule);
    if !types.iter().any(|t| matches(value, t)) {
        return vec![format!("{here}{value} is not {}", types.join(" or "))];
    }
    if let Some(allowed) = rule["enum"].as_array()
        && !allowed.contains(value)
    {
        return vec![format!("{here}{value} is not one of the allowed values")];
    }
    if let Value::String(text) = value {
        if let Some(min) = rule["minLength"].as_u64()
            && (text.chars().count() as u64) < min
        {
            return vec![format!("{here}\"{text}\" is shorter than {min}")];
        }
        if let Some(pattern) = rule["pattern"].as_str() {
            let regex = Regex::new(pattern).expect("a valid pattern");
            if !regex.is_match(text) {
                return vec![format!("{here}\"{text}\" does not match {pattern}")];
            }
        }
    }
    if let (Some(min), Value::Number(n)) = (rule["minimum"].as_f64(), value)
        && n.as_f64().is_some_and(|v| v < min)
    {
        return vec![format!("{here}{n} is below {min}")];
    }
    match value {
        Value::Object(object) => {
            let prefix = if path.is_empty() {
                String::new()
            } else {
                format!("{path}.")
            };
            let properties = rule["properties"].as_object();
            let mut found = Vec::new();
            for key in rule["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap_or_default();
                if !object.contains_key(key) {
                    found.push(format!("{prefix}{key}: missing"));
                }
            }
            for (key, inner) in object {
                match properties.and_then(|p| p.get(key)) {
                    Some(property) => {
                        found.extend(check(inner, property, &format!("{prefix}{key}")))
                    }
                    None if rule["additionalProperties"] == Value::Bool(false) => {
                        found.push(format!("{prefix}{key}: not in the schema"));
                    }
                    None => {}
                }
            }
            found
        }
        Value::Array(list) if rule.get("items").is_some() => list
            .iter()
            .enumerate()
            .flat_map(|(i, item)| check(item, &rule["items"], &format!("{path}[{i}]")))
            .collect(),
        _ => Vec::new(),
    }
}

fn matches(value: &Value, kind: &str) -> bool {
    match kind {
        "null" => value.is_null(),
        "string" => value.is_string(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "boolean" => value.is_boolean(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|v| v.fract() == 0.0),
        _ => false,
    }
}
