//! Pretty JSON in the exact format of Foundation's `JSONEncoder` with
//! `[.prettyPrinted, .sortedKeys]`, so meeting records and dictionary exports keep one byte
//! format: two-space indents, `" : "` between key and value, keys in byte order, an empty array
//! as `[`, a blank line and `]`, `/` escaped, control characters as `\b`, `\t`, `\n`, `\f`, `\r`
//! or `\u00XX` in lower-case hex, everything else as is, and no final newline.

use serde_json::Value;

/// Writes `value` as Foundation would. Integers and whole doubles are written as integers, as
/// Foundation writes a `Double` of `1.0`; other doubles as `serde_json` writes them (the
/// shortest form that round-trips), which matches Foundation for the values these files hold.
pub(crate) fn to_string(value: &Value) -> String {
    let mut out = String::new();
    write(&mut out, value, 0);
    out
}

fn write(out: &mut String, value: &Value, depth: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => number(out, n),
        Value::String(s) => string(out, s),
        Value::Array(items) => {
            out.push('[');
            out.push('\n');
            if items.is_empty() {
                out.push('\n');
            }
            for (index, item) in items.iter().enumerate() {
                indent(out, depth + 1);
                write(out, item, depth + 1);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            indent(out, depth);
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            out.push('{');
            out.push('\n');
            if keys.is_empty() {
                out.push('\n');
            }
            for (index, key) in keys.iter().enumerate() {
                indent(out, depth + 1);
                string(out, key);
                out.push_str(" : ");
                write(out, &map[key.as_str()], depth + 1);
                if index + 1 < keys.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            indent(out, depth);
            out.push('}');
        }
    }
}

fn number(out: &mut String, n: &serde_json::Number) {
    match n.as_f64() {
        Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 1e15 => {
            // Whole and well inside i64, so the cast is exact.
            out.push_str(&(f as i64).to_string());
        }
        _ => out.push_str(&n.to_string()),
    }
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Foundation's measured output for one string holding U+0000 to U+007F.
    #[test]
    fn escapes_as_foundation_does() {
        let all: String = (0_u8..0x80).map(char::from).collect();
        let written = to_string(&json!({ "s": all }));
        let expected = concat!(
            "{\n  \"s\" : \"",
            "\\u0000\\u0001\\u0002\\u0003\\u0004\\u0005\\u0006\\u0007\\b\\t\\n\\u000b\\f\\r",
            "\\u000e\\u000f\\u0010\\u0011\\u0012\\u0013\\u0014\\u0015\\u0016\\u0017\\u0018",
            "\\u0019\\u001a\\u001b\\u001c\\u001d\\u001e\\u001f",
            " !\\\"#$%&'()*+,-.\\/0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\\\]^_`",
            "abcdefghijklmnopqrstuvwxyz{|}~\u{7f}\"\n}"
        );
        assert_eq!(written, expected);
    }

    #[test]
    fn writes_whole_doubles_as_integers() {
        let written = to_string(&json!({"a": 1.0, "b": 0.021, "c": -3.0, "d": 225.45, "e": 7}));
        assert_eq!(
            written,
            "{\n  \"a\" : 1,\n  \"b\" : 0.021,\n  \"c\" : -3,\n  \"d\" : 225.45,\n  \"e\" : 7\n}"
        );
    }

    #[test]
    fn sorts_keys_by_bytes_and_writes_empty_lists() {
        let written = to_string(&json!({"b": 1, "a": [], "B": [1, 2], "_x": "é"}));
        assert_eq!(
            written,
            "{\n  \"B\" : [\n    1,\n    2\n  ],\n  \"_x\" : \"é\",\n  \"a\" : [\n\n  ],\n  \"b\" : 1\n}"
        );
    }
}
