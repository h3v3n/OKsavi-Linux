//! Parsowanie wyjścia `journalctl -o json` i normalizacja komunikatów do
//! porównania „przed/po” (bez PID-ów, adresów i liczników).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub priority: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ident: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    pub message: String,
}

impl JournalEntry {
    pub fn source(&self) -> &str {
        self.ident
            .as_deref()
            .or(self.unit.as_deref())
            .unwrap_or("?")
    }

    /// Klucz porównania: źródło + znormalizowana treść.
    pub fn key(&self) -> String {
        format!("{}: {}", self.source(), normalize(&self.message))
    }

    pub fn is_critical(&self) -> bool {
        self.priority <= 2
    }
}

/// Wartość pola journala: tekst, tablica bajtów (dane binarne) albo pierwsza
/// z powtórzonych wartości.
pub fn field_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) if items.iter().all(Value::is_u64) => {
            let bytes: Vec<u8> = items
                .iter()
                .filter_map(Value::as_u64)
                .map(|b| u8::try_from(b).unwrap_or(b'?'))
                .collect();
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
        Value::Array(items) => items.first().and_then(field_str),
        _ => None,
    }
}

pub fn parse_json_lines(s: &str) -> Vec<JournalEntry> {
    s.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter_map(|v| {
            let get = |k: &str| v.get(k).and_then(field_str).filter(|s| !s.is_empty());
            let message = get("MESSAGE")?;
            Some(JournalEntry {
                priority: get("PRIORITY").and_then(|p| p.parse().ok()).unwrap_or(3),
                unit: get("_SYSTEMD_UNIT").or_else(|| get("UNIT")),
                ident: get("SYSLOG_IDENTIFIER").or_else(|| get("_COMM")),
                exe: get("_EXE"),
                message,
            })
        })
        .collect()
}

/// Zastępuje liczby i adresy szesnastkowe przez `#`, skleja białe znaki.
pub fn normalize(msg: &str) -> String {
    msg.split_whitespace()
        .map(normalize_word)
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalize_word(w: &str) -> String {
    let hexish = w.len() >= 8
        && w.chars().all(|c| c.is_ascii_hexdigit())
        && w.chars().any(|c| c.is_ascii_digit());
    if w.starts_with("0x") || hexish {
        return "#".into();
    }
    let mut out = String::with_capacity(w.len());
    let mut in_num = false;
    for c in w.chars() {
        if c.is_ascii_digit() {
            if !in_num {
                out.push('#');
                in_num = true;
            }
        } else {
            in_num = false;
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_entries() {
        let s = concat!(
            r#"{"PRIORITY":"3","_SYSTEMD_UNIT":"foo.service","SYSLOG_IDENTIFIER":"foo","_EXE":"/usr/bin/foo","MESSAGE":"boom 123"}"#,
            "\n",
            r#"{"PRIORITY":"2","_COMM":"bar","MESSAGE":[104,105]}"#,
            "\n",
            "not json\n",
            r#"{"PRIORITY":"3"}"#,
            "\n",
            r#"{"PRIORITY":"3","UNIT":"x.mount","MESSAGE":["a","b"]}"#,
            "\n",
        );
        let e = parse_json_lines(s);
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].unit.as_deref(), Some("foo.service"));
        assert_eq!(e[0].exe.as_deref(), Some("/usr/bin/foo"));
        assert_eq!(e[0].key(), "foo: boom #");
        assert!(!e[0].is_critical());
        assert_eq!(e[1].message, "hi");
        assert_eq!(e[1].source(), "bar");
        assert!(e[1].is_critical());
        assert_eq!(e[2].message, "a");
        assert_eq!(e[2].source(), "x.mount");
    }

    #[test]
    fn normalizes() {
        assert_eq!(
            normalize("pid 1234 at 0x7ffd3a  crashed, core deadbeef01 in /run/user/1000"),
            "pid # at # crashed, core # in /run/user/#"
        );
        assert_eq!(
            normalize("Failed to start foo.service."),
            "Failed to start foo.service."
        );
        assert_eq!(normalize("decade"), "decade");
    }
}
