//! TOML przez `toml_edit` – komentarze, kolejność i formatowanie zostają
//! zachowane. Liśćmi modelu są wartości (także tablice i tabele inline)
//! oraz całe tablice tabel (`[[x]]`).

use anyhow::{Context, Result, anyhow};
use toml_edit::{DocumentMut, Item, Table, TableLike, Value as TValue};

use super::{Document, Entries, Value};

const AOT_KEY: &str = "__intencje_aot";

pub struct TomlDoc {
    doc: DocumentMut,
}

impl TomlDoc {
    pub fn parse(text: &str) -> Result<Self> {
        Ok(Self {
            doc: text.parse().context("niepoprawny TOML")?,
        })
    }
}

/// Postać kanoniczna (niezależna od formatowania) – do porównań.
fn canon(v: &TValue) -> String {
    match v {
        TValue::String(s) => format!("{:?}", s.value()),
        TValue::Integer(i) => i.value().to_string(),
        TValue::Float(f) => f.value().to_string(),
        TValue::Boolean(b) => b.value().to_string(),
        TValue::Datetime(d) => d.value().to_string(),
        TValue::Array(a) => format!("[{}]", a.iter().map(canon).collect::<Vec<_>>().join(", ")),
        TValue::InlineTable(t) => {
            let mut kv: Vec<String> = t
                .iter()
                .map(|(k, v)| format!("{k:?} = {}", canon(v)))
                .collect();
            kv.sort();
            format!("{{{}}}", kv.join(", "))
        }
    }
}

fn canon_item(item: &Item) -> String {
    match item {
        Item::Value(v) => canon(v),
        Item::Table(t) => canon_table(t),
        Item::ArrayOfTables(a) => {
            format!(
                "[[{}]]",
                a.iter().map(canon_table).collect::<Vec<_>>().join(", ")
            )
        }
        Item::None => String::new(),
    }
}

fn canon_table(t: &Table) -> String {
    let mut kv: Vec<String> = t
        .iter()
        .map(|(k, i)| format!("{k:?} = {}", canon_item(i)))
        .collect();
    kv.sort();
    format!("{{{}}}", kv.join(", "))
}

fn bare(v: &TValue) -> String {
    let mut v = v.clone();
    v.decor_mut().clear();
    v.to_string()
}

fn walk(table: &Table, path: &mut Vec<String>, out: &mut Entries) {
    for (key, item) in table.iter() {
        path.push(key.to_string());
        match item {
            Item::Table(sub) => walk(sub, path, out),
            Item::Value(v) => {
                out.insert(
                    path.clone(),
                    Value {
                        norm: vec![canon(v)],
                        raw: vec![bare(v)],
                    },
                );
            }
            Item::ArrayOfTables(a) => {
                let mut frag = DocumentMut::new();
                frag.insert(AOT_KEY, Item::ArrayOfTables(a.clone()));
                out.insert(
                    path.clone(),
                    Value {
                        norm: vec![canon_item(item)],
                        raw: vec![frag.to_string()],
                    },
                );
            }
            Item::None => {}
        }
        path.pop();
    }
}

/// Wartość zapisaną w `raw` zamienia z powrotem na element TOML.
pub fn parse_raw(raw: &str) -> Result<Item> {
    if raw.trim_start().starts_with(&format!("[[{AOT_KEY}]]")) {
        let mut frag: DocumentMut = raw.parse().context("niepoprawna tablica tabel")?;
        return frag
            .remove(AOT_KEY)
            .ok_or_else(|| anyhow!("brak tablicy tabel we fragmencie"));
    }
    let v: TValue = raw
        .trim()
        .parse()
        .map_err(|e| anyhow!("niepoprawna wartość TOML `{raw}`: {e}"))?;
    Ok(Item::Value(v))
}

impl Document for TomlDoc {
    fn entries(&self) -> Entries {
        let mut out = Entries::new();
        walk(self.doc.as_table(), &mut Vec::new(), &mut out);
        out
    }

    fn set(&mut self, key: &[String], raw: &[String], _after: Option<&[String]>) -> Result<()> {
        let raw = raw
            .first()
            .ok_or_else(|| anyhow!("brak wartości dla klucza"))?;
        let (last, parents) = key
            .split_last()
            .ok_or_else(|| anyhow!("pusty klucz TOML"))?;
        let mut item = parse_raw(raw)?;
        let mut table: &mut dyn TableLike = self.doc.as_table_mut();
        for seg in parents {
            table = table
                .entry(seg)
                .or_insert_with(|| {
                    let mut t = Table::new();
                    t.set_implicit(true);
                    Item::Table(t)
                })
                .as_table_like_mut()
                .ok_or_else(|| anyhow!("`{seg}` nie jest tabelą"))?;
        }
        match table.get_mut(last) {
            // Podmiana w miejscu: `insert` przeformatowałby klucz i zgubił
            // komentarze nad nim; zachowujemy też dekorację wartości.
            Some(slot) => {
                if let (Item::Value(old), Item::Value(new)) = (&*slot, &mut item) {
                    *new.decor_mut() = old.decor().clone();
                }
                *slot = item;
            }
            None => {
                table.insert(last, item);
            }
        }
        Ok(())
    }

    fn remove(&mut self, key: &[String]) -> Result<()> {
        let Some((last, parents)) = key.split_last() else {
            return Ok(());
        };
        let mut table: &mut dyn TableLike = self.doc.as_table_mut();
        for seg in parents {
            table = match table.get_mut(seg).and_then(Item::as_table_like_mut) {
                Some(t) => t,
                None => return Ok(()),
            };
        }
        table.remove(last);
        Ok(())
    }

    fn render(&self) -> String {
        self.doc.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "\
# Konfiguracja
title = \"demo\" # tytuł

[server]
port = 8080
hosts = [\"a\", \"b\"]

[[plugin]]
name = \"x\"
";

    fn k(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn roundtrip_and_entries() {
        let doc = TomlDoc::parse(SRC).unwrap();
        assert_eq!(doc.render(), SRC);
        let e = doc.entries();
        assert_eq!(e[&k(&["server", "port"])].norm, vec!["8080"]);
        assert_eq!(e[&k(&["server", "hosts"])].norm, vec!["[\"a\", \"b\"]"]);
        assert!(e.contains_key(&k(&["plugin"])));
        assert_eq!(e[&k(&["title"])].raw, vec!["\"demo\""]);
    }

    #[test]
    fn canonical_form_ignores_formatting() {
        let a = TomlDoc::parse("x = [1,2]\ny = { b = 1, a = 2 }")
            .unwrap()
            .entries();
        let b = TomlDoc::parse("x = [ 1, 2 ]\ny = {a=2,b=1}")
            .unwrap()
            .entries();
        assert_eq!(a[&k(&["x"])].norm, b[&k(&["x"])].norm);
        assert_eq!(a[&k(&["y"])].norm, b[&k(&["y"])].norm);
    }

    #[test]
    fn set_keeps_comments_and_decor() {
        let mut doc = TomlDoc::parse(SRC).unwrap();
        doc.set(&k(&["title"]), &["\"nowy\"".into()], None).unwrap();
        doc.set(&k(&["server", "port"]), &["9090".into()], None)
            .unwrap();
        doc.set(&k(&["server", "tls", "enabled"]), &["true".into()], None)
            .unwrap();
        let out = doc.render();
        assert!(out.contains("title = \"nowy\" # tytuł"), "{out}");
        assert!(out.contains("port = 9090\n"));
        assert!(out.contains("[server.tls]\nenabled = true"), "{out}");
        assert!(out.starts_with("# Konfiguracja\n"), "{out}");
    }

    #[test]
    fn remove_and_array_of_tables_roundtrip() {
        let mut doc = TomlDoc::parse(SRC).unwrap();
        let aot = doc.entries()[&k(&["plugin"])].raw.clone();
        doc.remove(&k(&["server", "hosts"])).unwrap();
        doc.remove(&k(&["plugin"])).unwrap();
        assert!(!doc.render().contains("hosts"));
        assert!(!doc.render().contains("[[plugin]]"));
        doc.set(&k(&["plugin"]), &aot, None).unwrap();
        assert!(doc.render().contains("[[plugin]]\nname = \"x\""));
    }
}
