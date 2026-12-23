//! JSON. Kolejność kluczy jest zachowana (`preserve_order`), wcięcie jest
//! wykrywane z oryginału. JSON nie ma komentarzy, więc do pełnej
//! bezstratności brakuje tylko nietypowego formatowania (np. tablic w jednej
//! linii) – patrz README.

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Map, Value as J};

use super::{Document, Entries, Value};

pub struct JsonDoc {
    value: J,
    indent: String,
    trailing_newline: bool,
}

fn detect_indent(text: &str) -> String {
    text.lines()
        .skip(1)
        .map(|l| {
            l.chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect::<String>()
        })
        .find(|ws| !ws.is_empty())
        .unwrap_or_else(|| "  ".into())
}

fn walk(v: &J, path: &mut Vec<String>, out: &mut Entries) {
    match v {
        J::Object(m) if !m.is_empty() => {
            for (k, child) in m {
                path.push(k.clone());
                walk(child, path, out);
                path.pop();
            }
        }
        _ => {
            let s = serde_json::to_string(v).unwrap_or_default();
            out.insert(
                path.clone(),
                Value {
                    norm: vec![s.clone()],
                    raw: vec![s],
                },
            );
        }
    }
}

impl JsonDoc {
    pub fn parse(text: &str) -> Result<Self> {
        Ok(Self {
            value: serde_json::from_str(text).context("niepoprawny JSON")?,
            indent: detect_indent(text),
            trailing_newline: text.ends_with('\n'),
        })
    }
}

impl Document for JsonDoc {
    fn entries(&self) -> Entries {
        let mut out = Entries::new();
        walk(&self.value, &mut Vec::new(), &mut out);
        out
    }

    fn set(&mut self, key: &[String], raw: &[String], _after: Option<&[String]>) -> Result<()> {
        let raw = raw
            .first()
            .ok_or_else(|| anyhow!("brak wartości dla klucza"))?;
        let new: J =
            serde_json::from_str(raw).with_context(|| format!("niepoprawny JSON `{raw}`"))?;
        let Some((last, parents)) = key.split_last() else {
            self.value = new;
            return Ok(());
        };
        let mut cur = &mut self.value;
        for seg in parents {
            let Some(obj) = cur.as_object_mut() else {
                bail!("`{seg}`: rodzic nie jest obiektem");
            };
            cur = obj
                .entry(seg.clone())
                .or_insert_with(|| J::Object(Map::new()));
        }
        cur.as_object_mut()
            .ok_or_else(|| anyhow!("`{last}`: rodzic nie jest obiektem"))?
            .insert(last.clone(), new);
        Ok(())
    }

    fn remove(&mut self, key: &[String]) -> Result<()> {
        let Some((last, parents)) = key.split_last() else {
            return Ok(());
        };
        let mut cur = &mut self.value;
        for seg in parents {
            match cur.get_mut(seg.as_str()) {
                Some(next) => cur = next,
                None => return Ok(()),
            }
        }
        if let Some(obj) = cur.as_object_mut() {
            obj.shift_remove(last.as_str());
        }
        Ok(())
    }

    fn render(&self) -> String {
        let mut buf = Vec::new();
        let fmt = serde_json::ser::PrettyFormatter::with_indent(self.indent.as_bytes());
        let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
        // Serializacja `serde_json::Value` do bufora w pamięci nie może zawieść.
        self.value.serialize(&mut ser).expect("serializacja JSON");
        let mut out = String::from_utf8(buf).expect("JSON jest UTF-8");
        if self.trailing_newline {
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    const SRC: &str =
        "{\n    \"b\": 1,\n    \"a\": {\n        \"x\": [1, 2],\n        \"y\": \"z\"\n    }\n}\n";

    #[test]
    fn keeps_order_and_indent() {
        let mut doc = JsonDoc::parse(SRC).unwrap();
        let e = doc.entries();
        assert_eq!(
            e.keys().cloned().collect::<Vec<_>>(),
            vec![k(&["b"]), k(&["a", "x"]), k(&["a", "y"])]
        );
        doc.set(&k(&["a", "y"]), &["\"w\"".into()], None).unwrap();
        doc.set(&k(&["c", "d"]), &["true".into()], None).unwrap();
        doc.remove(&k(&["b"])).unwrap();
        let out = doc.render();
        assert!(out.starts_with("{\n    \"a\": {\n        \"x\": [\n"));
        assert!(out.contains("\"y\": \"w\""));
        assert!(
            out.ends_with("    \"c\": {\n        \"d\": true\n    }\n}\n"),
            "{out}"
        );
    }

    #[test]
    fn rejects_bad_json() {
        assert!(JsonDoc::parse("{").is_err());
    }
}
