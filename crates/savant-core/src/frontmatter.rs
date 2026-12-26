//! Headers at the top of Savant-written files (emails, chats), one `key: value` per line so a
//! plain `grep "^from: .*Sarah"` works. Values are JSON, which is also valid YAML.

use std::collections::BTreeMap;

use serde_json::Value;

pub fn render(fields: &[(&str, Value)]) -> String {
    let mut out = String::from("---\n");
    for (key, value) in fields {
        let empty = match value {
            Value::Null => true,
            Value::String(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            _ => false,
        };
        if !empty {
            out.push_str(&format!("{key}: {value}\n"));
        }
    }
    out.push_str("---\n");
    out
}

/// Splits `text` into its headers and the rest. `None` when it has no header block.
pub fn parse(text: &str) -> Option<(BTreeMap<String, Value>, &str)> {
    let rest = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n"))?;
    let mut fields = BTreeMap::new();
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        let line = line.trim_end_matches(['\n', '\r']);
        if line == "---" {
            return Some((fields, &rest[offset..]));
        }
        if let Some((key, raw)) = line.split_once(": ") {
            let value = serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()));
            fields.insert(key.to_owned(), value);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn headers_round_trip_and_skip_empty_values() {
        let text = render(&[
            ("from", json!("Sarah Chen <sarah@northstar.vc>")),
            ("labels", json!(["Inbox", "Important"])),
            ("cc", json!([])),
            ("thread_id", Value::Null),
        ]);
        assert!(text.contains("from: \"Sarah Chen <sarah@northstar.vc>\"\n"));
        assert!(!text.contains("cc:"));
        let full = format!("{text}\nHello");
        let (fields, body) = parse(&full).expect("has headers");
        assert_eq!(fields["labels"], json!(["Inbox", "Important"]));
        assert_eq!(body, "\nHello");
    }

    #[test]
    fn text_without_headers_is_not_parsed() {
        assert!(parse("Just a note").is_none());
        assert!(parse("---\nunterminated: \"x\"\n").is_none());
    }
}
