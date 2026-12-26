//! Runs the fixture cases (tests/fixtures/*.json) against the functions they
//! cover (reference/guides/testing.md, "The fixture runner").
//!
//! Each file maps a function name to a list of `{name, input, expected}`. Every
//! function in a file has a check in `CHECKS`; one without fails the test.

use serde_json::Value;
use std::{collections::BTreeMap, fs};

type Check = fn(&Value) -> Value;

#[path = "checks/app.rs"]
mod app;
#[path = "checks/context.rs"]
mod context;
#[path = "checks/dictation.rs"]
mod dictation;
#[path = "checks/dictionary.rs"]
mod dictionary;
#[path = "checks/diff.rs"]
mod diff;
#[path = "checks/history.rs"]
mod history;
#[path = "checks/meetings.rs"]
mod meetings;
#[path = "checks/style.rs"]
mod style;

/// (file, function, the check that runs its cases), one list per module.
fn checks() -> Vec<(&'static str, &'static str, Check)> {
    [
        app::CHECKS,
        context::CHECKS,
        dictation::CHECKS,
        dictionary::CHECKS,
        diff::CHECKS,
        history::CHECKS,
        meetings::CHECKS,
        style::CHECKS,
    ]
    .concat()
}

/// (file, function, what a case's `expected` becomes before comparing), for
/// the functions whose fixtures give `expected` in another form.
const EXPECTED: &[&[(&str, &str, Check)]] = &[style::EXPECTED];

/// The fixture files.
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// Every fixture file's functions and cases, keyed by file name.
fn load() -> BTreeMap<String, serde_json::Map<String, Value>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(FIXTURES).unwrap_or_else(|e| panic!("{FIXTURES}: {e}")) {
        let path = entry.expect("readable directory entry").path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .expect("UTF-8 name");
        let text = fs::read_to_string(&path).expect("readable fixture");
        let Value::Object(mut map) =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}: not JSON: {e}"))
        else {
            panic!("{name}: not a JSON object");
        };
        map.remove("about");
        files.insert(name.to_owned(), map);
    }
    assert!(!files.is_empty(), "no fixture files in {FIXTURES}");
    files
}

/// JSON equality with numbers compared by value: a fixture may write `0` where
/// serde_json writes `0.0`, and `Value`'s `==` tells them apart.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn fixtures() {
    let files = load();
    let mut failures = Vec::new();

    let checks = checks();
    for (file, function, _) in &checks {
        if files.get(*file).is_none_or(|f| !f.contains_key(*function)) {
            failures.push(format!(
                "CHECKS names {file} {function}, which no fixture has"
            ));
        }
    }

    let (mut total, mut cases) = (0, 0);
    for (file, functions) in &files {
        for (function, list) in functions {
            total += 1;
            let found = checks.iter().find(|(f, n, _)| f == file && n == function);
            let Some((_, _, check)) = found else {
                failures.push(format!("{file} {function} has no check in CHECKS"));
                continue;
            };
            let list = list
                .as_array()
                .unwrap_or_else(|| panic!("{file} {function}: not a list"));
            let expected_of = EXPECTED
                .concat()
                .into_iter()
                .find(|(f, n, _)| f == file && n == function)
                .map(|(_, _, transform)| transform);
            for case in list {
                cases += 1;
                let name = case["name"].as_str().unwrap_or("(unnamed)");
                let got = check(&case["input"]);
                let expected =
                    expected_of.map_or_else(|| case["expected"].clone(), |t| t(&case["expected"]));
                if !same(&got, &expected) {
                    failures.push(format!(
                        "{file} {function} \"{name}\"\n    expected {expected}\n    got      {got}"
                    ));
                }
            }
        }
    }

    eprintln!("fixtures: {total} functions, {cases} cases");
    assert!(
        failures.is_empty(),
        "{} failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn numbers_compare_by_value() {
    assert!(same(
        &serde_json::json!({"a": [0, 1.5]}),
        &serde_json::json!({"a": [0.0, 1.5]})
    ));
    assert!(!same(&serde_json::json!(1), &serde_json::json!("1")));
    assert!(!same(
        &serde_json::json!({"a": 1}),
        &serde_json::json!({"a": 1, "b": 2})
    ));
}
