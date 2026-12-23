//! Bezstratne modele plików konfiguracyjnych.
//!
//! Każdy format udostępnia ten sam interfejs [`Document`]: uporządkowaną mapę
//! `klucz → wartość` oraz operacje `set`/`remove`, które zmieniają wyłącznie
//! dotknięte linie. Wszystko inne (komentarze, puste linie, kolejność,
//! wcięcia) przechodzi przez parser bez zmian: `render(parse(x)) == x`.

pub mod jsonfmt;
pub mod lines;
pub mod tomlfmt;

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use anyhow::{Result, bail};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// Ścieżka klucza, np. `["options", "Color"]` albo `["server", "port"]`.
/// W formatach liniowych z sekcjami pierwszy segment to nazwa sekcji
/// (pusty dla sekcji globalnej).
pub type KeyPath = Vec<String>;

/// Wartość klucza. `norm` służy do porównań (znormalizowane białe znaki,
/// postać kanoniczna), `raw` to oryginalny tekst używany przy zapisie.
/// Klucze, które występują wielokrotnie (np. `HostKey` w `sshd_config`),
/// mają po jednym elemencie na wystąpienie.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Value {
    pub norm: Vec<String>,
    pub raw: Vec<String>,
}

impl Value {
    pub fn same(&self, other: &Value) -> bool {
        self.norm == other.norm
    }

    pub fn display(&self) -> String {
        self.raw.join("\n")
    }
}

pub type Entries = IndexMap<KeyPath, Value>;

/// Pojedyncza operacja na kluczu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Ustaw wartość. `after` to klucz poprzedzający w pliku źródłowym –
    /// wskazówka, gdzie wstawić nowy klucz.
    Set {
        value: Value,
        after: Option<KeyPath>,
    },
    /// Usuń klucz (w formatach liniowych: zakomentuj).
    Remove,
}

impl Change {
    /// Czy dwie zmiany prowadzą do tego samego stanu klucza.
    pub fn same_effect(&self, other: &Change) -> bool {
        match (self, other) {
            (Change::Set { value: a, .. }, Change::Set { value: b, .. }) => a.same(b),
            (Change::Remove, Change::Remove) => true,
            _ => false,
        }
    }

    /// Znormalizowana wartość po zmianie (`None` = klucz nieobecny).
    pub fn target_norm(&self) -> Option<&[String]> {
        match self {
            Change::Set { value, .. } => Some(&value.norm),
            Change::Remove => None,
        }
    }
}

pub type Delta = IndexMap<KeyPath, Change>;

/// Zbiór operacji, który przekształca `from` w `to`.
pub fn delta(from: &Entries, to: &Entries) -> Delta {
    let mut out = Delta::new();
    let mut last_in_parent: HashMap<&[String], &KeyPath> = HashMap::new();
    for (key, value) in to {
        let parent = &key[..key.len().saturating_sub(1)];
        let after = last_in_parent.get(parent).map(|k| (*k).clone());
        match from.get(key) {
            Some(old) if old.same(value) => {}
            _ => {
                out.insert(
                    key.clone(),
                    Change::Set {
                        value: value.clone(),
                        after,
                    },
                );
            }
        }
        last_in_parent.insert(parent, key);
    }
    for key in from.keys() {
        if !to.contains_key(key) {
            out.insert(key.clone(), Change::Remove);
        }
    }
    out
}

/// Czytelna postać klucza: `options.Color`, `"Match User x".Port`.
pub fn display_key(key: &[String]) -> String {
    if key.is_empty() {
        return "(cały dokument)".into();
    }
    key.iter()
        .enumerate()
        .filter(|(i, s)| !(*i == 0 && s.is_empty() && key.len() > 1))
        .map(|(_, s)| {
            if s.is_empty() || s.contains(['.', ' ', '\t', '"']) {
                format!("{s:?}")
            } else {
                s.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Format {
    /// INI / systemd / pacman.conf: `[sekcja]`, `klucz = wartość`, klucze bez wartości.
    Ini,
    /// sshd_config / ssh_config: `Klucz wartość`, klucze bez rozróżniania wielkości
    /// liter, bloki `Match`/`Host` jako sekcje.
    Sshd,
    /// Proste `klucz wartość` lub `klucz = wartość` (locale.gen i podobne).
    KeyValue,
    /// Przypisania zmiennych powłoki (makepkg.conf, mkinitcpio.conf, /etc/default/*).
    Shell,
    Toml,
    Json,
    /// Nieznany format – scalanie tekstowe diff3.
    Text,
}

impl Format {
    pub fn is_structured(self) -> bool {
        self != Format::Text
    }

    pub fn name(self) -> &'static str {
        match self {
            Format::Ini => "ini",
            Format::Sshd => "sshd",
            Format::KeyValue => "key-value",
            Format::Shell => "shell",
            Format::Toml => "toml",
            Format::Json => "json",
            Format::Text => "text (diff3)",
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Bezstratny dokument konfiguracyjny.
pub trait Document {
    fn entries(&self) -> Entries;
    fn set(&mut self, key: &[String], raw: &[String], after: Option<&[String]>) -> Result<()>;
    fn remove(&mut self, key: &[String]) -> Result<()>;
    fn render(&self) -> String;
}

pub fn parse(format: Format, text: &str) -> Result<Box<dyn Document>> {
    Ok(match format {
        Format::Ini => Box::new(lines::LineDoc::parse(lines::Ini, text)),
        Format::Sshd => Box::new(lines::LineDoc::parse(lines::KeyValue::SSHD, text)),
        Format::KeyValue => Box::new(lines::LineDoc::parse(lines::KeyValue::PLAIN, text)),
        Format::Shell => Box::new(lines::LineDoc::parse(lines::Shell, text)),
        Format::Toml => Box::new(tomlfmt::TomlDoc::parse(text)?),
        Format::Json => Box::new(jsonfmt::JsonDoc::parse(text)?),
        Format::Text => bail!("format tekstowy nie ma modelu kluczy"),
    })
}

pub fn apply_change(doc: &mut dyn Document, key: &[String], change: &Change) -> Result<()> {
    match change {
        Change::Set { value, after } => doc.set(key, &value.raw, after.as_deref()),
        Change::Remove => doc.remove(key),
    }
}

/// Sprawdza wartość wpisaną ręcznie przy rozwiązywaniu konfliktu.
/// TOML/JSON: sama wartość; formaty liniowe: pełna linia z tym samym kluczem.
pub fn validate_custom(format: Format, key: &[String], raw: &str) -> Result<()> {
    match format {
        Format::Toml => tomlfmt::parse_raw(raw).map(|_| ()),
        Format::Json => serde_json::from_str::<serde_json::Value>(raw)
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("niepoprawny JSON: {e}")),
        Format::Text => bail!("format tekstowy nie obsługuje edycji kluczy"),
        _ => {
            let entries = parse(format, raw)?.entries();
            let wanted = key.last();
            if entries.keys().any(|k| k.last() == wanted) {
                Ok(())
            } else {
                bail!(
                    "linia musi ustawiać klucz `{}`",
                    wanted.map(String::as_str).unwrap_or("")
                )
            }
        }
    }
}

/// Rozpoznaje format po ścieżce logicznej, a w ostateczności po treści.
pub fn detect(path: &Path, content: &str) -> Format {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let full = path.to_string_lossy();

    match name {
        "pacman.conf" | "NetworkManager.conf" => return Format::Ini,
        "sshd_config" | "ssh_config" => return Format::Sshd,
        "locale.gen" => return Format::KeyValue,
        "makepkg.conf" | "mkinitcpio.conf" | "environment" | "locale.conf" | "vconsole.conf"
        | "rc.conf" => return Format::Shell,
        _ => {}
    }
    match parent {
        "sshd_config.d" | "ssh_config.d" => return Format::Sshd,
        "default" | "makepkg.conf.d" | "mkinitcpio.conf.d" => return Format::Shell,
        _ => {}
    }
    match ext {
        "toml" => return Format::Toml,
        "json" => return Format::Json,
        "ini" | "service" | "socket" | "timer" | "mount" | "automount" | "swap" | "target"
        | "path" | "slice" | "scope" | "network" | "netdev" | "link" | "desktop" => {
            return Format::Ini;
        }
        "conf" if full.contains("/systemd/") => return Format::Ini,
        _ => {}
    }
    lines::sniff(content).unwrap_or(Format::Text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(pairs: &[(&[&str], &str)]) -> Entries {
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    k.iter().map(|s| s.to_string()).collect(),
                    Value {
                        norm: vec![v.to_string()],
                        raw: vec![v.to_string()],
                    },
                )
            })
            .collect()
    }

    #[test]
    fn delta_reports_set_remove_and_after_hint() {
        let from = entries(&[(&["s", "a"], "1"), (&["s", "b"], "2"), (&["s", "c"], "3")]);
        let to = entries(&[(&["s", "a"], "1"), (&["s", "b"], "20"), (&["s", "n"], "9")]);
        let d = delta(&from, &to);
        assert_eq!(d.len(), 3);
        match &d[&vec!["s".to_string(), "b".to_string()]] {
            Change::Set { value, after } => {
                assert_eq!(value.norm, vec!["20"]);
                assert_eq!(
                    after.as_deref(),
                    Some(&["s".to_string(), "a".to_string()][..])
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(d[&vec!["s".to_string(), "c".to_string()]], Change::Remove);
        assert!(delta(&from, &from).is_empty());
    }

    #[test]
    fn display_key_is_readable() {
        assert_eq!(
            display_key(&["options".into(), "Color".into()]),
            "options.Color"
        );
        assert_eq!(display_key(&["".into(), "Port".into()]), "Port");
        assert_eq!(
            display_key(&["Match User x".into(), "Port".into()]),
            "\"Match User x\".Port"
        );
    }

    #[test]
    fn detects_formats() {
        let d = |p: &str, c: &str| detect(Path::new(p), c);
        assert_eq!(d("/etc/pacman.conf", ""), Format::Ini);
        assert_eq!(d("/etc/ssh/sshd_config", ""), Format::Sshd);
        assert_eq!(d("/etc/locale.gen", ""), Format::KeyValue);
        assert_eq!(d("/etc/makepkg.conf", ""), Format::Shell);
        assert_eq!(d("/etc/default/grub", ""), Format::Shell);
        assert_eq!(d("/etc/systemd/journald.conf", ""), Format::Ini);
        assert_eq!(d("/etc/foo/bar.toml", ""), Format::Toml);
        assert_eq!(d("/etc/foo/bar.json", ""), Format::Json);
        assert_eq!(
            d("/etc/unknown.conf", "# c\nFOO=1\nBAR=\"x y\"\n"),
            Format::Shell
        );
        assert_eq!(d("/etc/unknown.conf", "[a]\nkey = v\n"), Format::Ini);
        assert_eq!(
            d("/etc/unknown.conf", "deny = 3\nunlock_time = 600\n"),
            Format::KeyValue
        );
        assert_eq!(
            d("/etc/fstab", "UUID=x / ext4 rw 0 1\nfoo bar baz\n"),
            Format::Text
        );
    }

    #[test]
    fn validate_custom_checks_key_and_syntax() {
        let key = vec!["options".to_string(), "Color".to_string()];
        assert!(validate_custom(Format::Ini, &key, "Color").is_ok());
        assert!(validate_custom(Format::Ini, &key, "Other = 1").is_err());
        assert!(validate_custom(Format::Toml, &key, "[1, 2]").is_ok());
        assert!(validate_custom(Format::Toml, &key, "[1, ").is_err());
        assert!(validate_custom(Format::Json, &key, "{\"a\":1}").is_ok());
        assert!(validate_custom(Format::Json, &key, "{").is_err());
    }
}
