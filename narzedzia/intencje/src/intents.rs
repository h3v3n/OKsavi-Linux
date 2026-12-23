//! Intencje: decyzje użytkownika zapisane w czytelnym TOML.
//!
//! Intencje pliku to delta *bieżąca wartość domyślna → bieżąca konfiguracja*.
//! Każda zawiera klucz, nową wartość, wartość domyślną z chwili zapisu
//! (do wykrywania kolizji na innej maszynie) oraz datę decyzji.
//!
//! Układ: `/etc/oksavi/intents/<ścieżka pliku>.toml`, np.
//! `/etc/oksavi/intents/etc/pacman.conf.toml`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::formats::{self, Change, Entries, Format, Value};
use crate::paths::{self, INTENTS_DIR, Paths};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Set,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    pub key: Vec<String>,
    pub action: Action,
    /// Znormalizowana wartość (do porównań).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value: Vec<String>,
    /// Dokładny tekst do wstawienia w plik.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw: Vec<String>,
    /// Wartość domyślna z chwili zapisu; brak = klucza nie było w pliku domyślnym.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Vec<String>>,
    pub recorded: String,
}

impl Intent {
    pub fn change(&self) -> Change {
        match self.action {
            Action::Set => Change::Set {
                value: Value {
                    norm: self.value.clone(),
                    raw: self.raw.clone(),
                },
                after: self.after.clone(),
            },
            Action::Remove => Change::Remove,
        }
    }

    pub fn describe(&self) -> String {
        let key = formats::display_key(&self.key);
        match self.action {
            Action::Set => format!("{key} = {}", self.raw.join(" ⏎ ")),
            Action::Remove => format!("{key} (usunięty / zakomentowany)"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentFile {
    pub path: String,
    pub format: Format,
    pub updated: String,
    #[serde(default, rename = "intent")]
    pub intents: Vec<Intent>,
}

/// Paczka eksportu – przenoszenie decyzji na nową maszynę.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bundle {
    pub version: u32,
    pub exported: String,
    #[serde(default, rename = "file")]
    pub files: Vec<IntentFile>,
}

pub fn logical_path(target: &Path) -> PathBuf {
    Path::new(INTENTS_DIR).join(format!("{}.toml", paths::relative(target).display()))
}

pub fn to_toml(file: &IntentFile) -> Result<String> {
    Ok(format!(
        "# Intencje użytkownika dla {} — generowane przez `intencje`.\n\
         # Każdy wpis to decyzja nałożona na plik domyślny z pakietu.\n\n{}",
        file.path,
        toml::to_string_pretty(file)?
    ))
}

pub fn load(paths: &Paths, target: &Path) -> Result<Option<IntentFile>> {
    let p = paths.host(logical_path(target));
    match fs::read_to_string(&p) {
        Ok(text) => Ok(Some(toml::from_str(&text).with_context(|| {
            format!("uszkodzony plik intencji {}", p.display())
        })?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("nie można odczytać {}", p.display())),
    }
}

pub fn load_all(paths: &Paths) -> Result<Vec<IntentFile>> {
    let dir = paths.host(INTENTS_DIR);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in WalkDir::new(&dir).follow_links(false) {
        let entry = entry?;
        let p = entry.path();
        if !entry.file_type().is_file() || p.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let text = fs::read_to_string(p)?;
        out.push(
            toml::from_str(&text)
                .with_context(|| format!("uszkodzony plik intencji {}", p.display()))?,
        );
    }
    out.sort_by(|a: &IntentFile, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Wylicza intencje jako deltę `default → result`, zachowując daty decyzji,
/// które się nie zmieniły.
pub fn derive(
    target: &Path,
    format: Format,
    default: &Entries,
    result: &Entries,
    previous: Option<&IntentFile>,
    now: &str,
) -> IntentFile {
    let intents = formats::delta(default, result)
        .into_iter()
        .map(|(key, change)| {
            let (action, value, raw, after) = match change {
                Change::Set { value, after } => (Action::Set, value.norm, value.raw, after),
                Change::Remove => (Action::Remove, Vec::new(), Vec::new(), None),
            };
            let recorded = previous
                .and_then(|p| {
                    p.intents
                        .iter()
                        .find(|i| i.key == key && i.action == action && i.value == value)
                })
                .map_or_else(|| now.to_string(), |i| i.recorded.clone());
            Intent {
                default: default.get(&key).map(|v| v.norm.clone()),
                key,
                action,
                value,
                raw,
                after,
                recorded,
            }
        })
        .collect();
    IntentFile {
        path: target.to_string_lossy().into_owned(),
        format,
        updated: now.to_string(),
        intents,
    }
}

/// Łączy intencje importowane z istniejącymi (importowane wygrywają).
pub fn merge_into(existing: Option<IntentFile>, incoming: &IntentFile, now: &str) -> IntentFile {
    let mut out = existing.unwrap_or_else(|| IntentFile {
        path: incoming.path.clone(),
        format: incoming.format,
        updated: now.to_string(),
        intents: Vec::new(),
    });
    for it in &incoming.intents {
        match out.intents.iter_mut().find(|i| i.key == it.key) {
            Some(slot) => *slot = it.clone(),
            None => out.intents.push(it.clone()),
        }
    }
    out.updated = now.to_string();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(f: Format, t: &str) -> Entries {
        formats::parse(f, t).unwrap().entries()
    }

    #[test]
    fn derive_and_toml_roundtrip() {
        let default = parse(
            Format::Ini,
            "[options]\n#Color\nParallelDownloads = 5\nCheckSpace\n",
        );
        let result = parse(
            Format::Ini,
            "[options]\nColor\nParallelDownloads = 10\n#CheckSpace\n",
        );
        let f = derive(
            Path::new("/etc/pacman.conf"),
            Format::Ini,
            &default,
            &result,
            None,
            "T1",
        );
        assert_eq!(f.intents.len(), 3);
        let color = f.intents.iter().find(|i| i.key[1] == "Color").unwrap();
        assert_eq!(color.default, None);
        assert_eq!(color.raw, vec!["Color"]);
        let pd = f
            .intents
            .iter()
            .find(|i| i.key[1] == "ParallelDownloads")
            .unwrap();
        assert_eq!(pd.default, Some(vec!["5".to_string()]));
        assert!(
            f.intents
                .iter()
                .any(|i| i.action == Action::Remove && i.key[1] == "CheckSpace")
        );

        let text = to_toml(&f).unwrap();
        assert!(text.contains("[[intent]]"));
        let back: IntentFile = toml::from_str(&text).unwrap();
        assert_eq!(back, f);

        // Niezmieniona decyzja zachowuje datę.
        let again = derive(
            Path::new("/etc/pacman.conf"),
            Format::Ini,
            &default,
            &result,
            Some(&f),
            "T2",
        );
        assert!(again.intents.iter().all(|i| i.recorded == "T1"));
        assert_eq!(again.updated, "T2");
    }

    #[test]
    fn store_paths_and_load_all() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        assert_eq!(
            logical_path(Path::new("/etc/pacman.conf")),
            PathBuf::from("/etc/oksavi/intents/etc/pacman.conf.toml")
        );
        assert!(load_all(&paths).unwrap().is_empty());
        let f = IntentFile {
            path: "/etc/a".into(),
            format: Format::Shell,
            updated: "T".into(),
            intents: vec![],
        };
        let p = paths.host(logical_path(Path::new("/etc/a")));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, to_toml(&f).unwrap()).unwrap();
        assert_eq!(load(&paths, Path::new("/etc/a")).unwrap(), Some(f.clone()));
        assert_eq!(load_all(&paths).unwrap(), vec![f]);
    }

    #[test]
    fn merge_into_replaces_by_key() {
        let mk = |k: &str, v: &str| Intent {
            key: vec![k.into()],
            action: Action::Set,
            value: vec![v.into()],
            raw: vec![format!("{k}={v}")],
            default: None,
            after: None,
            recorded: "T".into(),
        };
        let a = IntentFile {
            path: "/etc/x".into(),
            format: Format::Shell,
            updated: "T".into(),
            intents: vec![mk("A", "1"), mk("B", "1")],
        };
        let b = IntentFile {
            path: "/etc/x".into(),
            format: Format::Shell,
            updated: "T".into(),
            intents: vec![mk("B", "2"), mk("C", "3")],
        };
        let m = merge_into(Some(a), &b, "N");
        let vals: Vec<_> = m
            .intents
            .iter()
            .map(|i| (i.key[0].as_str(), i.value[0].as_str()))
            .collect();
        assert_eq!(vals, vec![("A", "1"), ("B", "2"), ("C", "3")]);
    }
}
