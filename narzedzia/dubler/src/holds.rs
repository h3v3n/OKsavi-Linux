//! Tymczasowe wstrzymanie paczek: `IgnorePkg` w osobnym pliku includowanym
//! z `pacman.conf`, z datą wygaśnięcia zapisaną w komentarzu nad wpisem:
//!
//! ```text
//! # dubler-hold linux 2026-12-27T03:00:00+01:00
//! IgnorePkg = linux
//! ```
//!
//! `IgnorePkg` dopisane ręcznie, bez komentarza, traktujemy jako bezterminowe
//! i zostawiamy w spokoju.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, FixedOffset, Local, TimeDelta};
use serde::{Deserialize, Serialize};

use crate::fsutil::atomic_write;

const MARK: &str = "# dubler-hold ";
const HEADER: &str = "# Zarządzane przez dubler (dubler hold / unhold / prune-holds).\n\
                      # Plik jest includowany z sekcji [options] w /etc/pacman.conf.\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hold {
    pub pkg: String,
    /// `None` = bezterminowo (wpis dopisany ręcznie).
    pub until: Option<DateTime<FixedOffset>>,
}

impl Hold {
    pub fn expired(&self, now: DateTime<Local>) -> bool {
        self.until.is_some_and(|u| u <= now)
    }

    pub fn until_text(&self) -> String {
        match self.until {
            Some(u) => u.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string(),
            None => "bezterminowo".into(),
        }
    }
}

pub fn parse(text: &str) -> Vec<Hold> {
    let mut dates: Vec<(String, DateTime<FixedOffset>)> = Vec::new();
    let mut out: Vec<Hold> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix(MARK) {
            let mut it = rest.split_whitespace();
            if let (Some(p), Some(d)) = (it.next(), it.next())
                && let Ok(d) = DateTime::parse_from_rfc3339(d)
            {
                dates.push((p.to_string(), d));
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim() != "IgnorePkg" {
            continue;
        }
        for pkg in v.split_whitespace() {
            if out.iter().any(|h| h.pkg == pkg) {
                continue;
            }
            let until = dates.iter().rev().find(|(p, _)| p == pkg).map(|(_, d)| *d);
            out.push(Hold {
                pkg: pkg.to_string(),
                until,
            });
        }
    }
    out
}

pub fn render(holds: &[Hold]) -> String {
    let mut s = String::from(HEADER);
    let mut sorted: Vec<&Hold> = holds.iter().collect();
    sorted.sort_by(|a, b| a.pkg.cmp(&b.pkg));
    for h in sorted {
        s.push('\n');
        if let Some(u) = h.until {
            s.push_str(&format!("{MARK}{} {}\n", h.pkg, u.to_rfc3339()));
        }
        s.push_str(&format!("IgnorePkg = {}\n", h.pkg));
    }
    s
}

pub fn validate_pkg_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._+-".contains(c));
    if !ok {
        bail!("nieprawidłowa nazwa paczki: {name:?}");
    }
    Ok(())
}

pub struct HoldStore {
    path: PathBuf,
}

impl HoldStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Vec<Hold>> {
        match fs::read_to_string(&self.path) {
            Ok(s) => Ok(parse(&s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e).with_context(|| format!("nie można czytać {}", self.path.display())),
        }
    }

    pub fn save(&self, holds: &[Hold]) -> Result<()> {
        atomic_write(&self.path, render(holds).as_bytes(), 0o644)
    }

    /// Wstrzymuje paczkę na `days` dni (przedłuża istniejące wstrzymanie).
    pub fn hold(&self, pkg: &str, days: u32, now: DateTime<Local>) -> Result<Hold> {
        validate_pkg_name(pkg)?;
        if days == 0 {
            bail!("liczba dni musi być większa od zera");
        }
        let until = now + TimeDelta::days(i64::from(days));
        let hold = Hold {
            pkg: pkg.to_string(),
            until: Some(until.fixed_offset()),
        };
        let mut holds = self.load()?;
        holds.retain(|h| h.pkg != pkg);
        holds.push(hold.clone());
        self.save(&holds)?;
        Ok(hold)
    }

    /// Zdejmuje wstrzymanie; `false`, gdy go nie było.
    pub fn unhold(&self, pkg: &str) -> Result<bool> {
        validate_pkg_name(pkg)?;
        let mut holds = self.load()?;
        let before = holds.len();
        holds.retain(|h| h.pkg != pkg);
        if holds.len() == before {
            return Ok(false);
        }
        self.save(&holds)?;
        Ok(true)
    }

    /// Usuwa wygasłe wpisy i zwraca je.
    pub fn prune(&self, now: DateTime<Local>) -> Result<Vec<Hold>> {
        let holds = self.load()?;
        let (expired, keep): (Vec<Hold>, Vec<Hold>) =
            holds.into_iter().partition(|h| h.expired(now));
        if !expired.is_empty() {
            self.save(&keep)?;
        }
        Ok(expired)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncludeStatus {
    Included,
    /// `Include` jest, ale poza `[options]` — pacman potraktuje `IgnorePkg`
    /// jako opcję repozytorium i odrzuci konfigurację.
    OutsideOptions,
    Missing,
}

/// Czy `pacman.conf` includuje plik wstrzymań w sekcji `[options]`.
pub fn include_status(pacman_conf: &str, ignore_file: &Path) -> IncludeStatus {
    let mut section = String::new();
    let mut status = IncludeStatus::Missing;
    for line in pacman_conf.lines().map(str::trim) {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim() == "Include" && Path::new(v.trim()) == ignore_file {
            if section == "options" {
                return IncludeStatus::Included;
            }
            status = IncludeStatus::OutsideOptions;
        }
    }
    status
}

pub fn include_hint(status: IncludeStatus, ignore_file: &Path) -> Option<String> {
    let line = format!("Include = {}", ignore_file.display());
    match status {
        IncludeStatus::Included => None,
        IncludeStatus::Missing => Some(format!(
            "uwaga: pacman.conf nie includuje {} — wstrzymanie nie zadziała, dopóki \
             nie dodasz w sekcji [options] linii:\n    {line}",
            ignore_file.display()
        )),
        IncludeStatus::OutsideOptions => Some(format!(
            "uwaga: „{line}” stoi w pacman.conf poza sekcją [options] — przenieś ją do [options]"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(d: u32, h: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, d, h, 0, 0).unwrap()
    }

    #[test]
    fn hold_unhold_prune_cycle() {
        let t = tempfile::tempdir().unwrap();
        let st = HoldStore::new(t.path().join("pacman.d/dubler-ignore.conf"));
        assert!(st.load().unwrap().is_empty());

        let h = st.hold("linux", 7, at(20, 3)).unwrap();
        assert_eq!(h.until.unwrap(), at(27, 3).fixed_offset());
        st.hold("mesa", 1, at(20, 3)).unwrap();
        st.hold("linux", 10, at(20, 3)).unwrap();

        let text = fs::read_to_string(st.path()).unwrap();
        assert_eq!(text.matches("IgnorePkg = linux").count(), 1);
        assert!(text.contains("# dubler-hold mesa "));
        assert!(text.find("linux").unwrap() < text.find("IgnorePkg = mesa").unwrap());

        assert!(st.prune(at(20, 4)).unwrap().is_empty());
        let removed = st.prune(at(21, 3)).unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].pkg, "mesa");
        let holds = st.load().unwrap();
        assert_eq!(holds.len(), 1);
        assert_eq!(holds[0].until.unwrap(), at(30, 3).fixed_offset());

        assert!(st.unhold("linux").unwrap());
        assert!(!st.unhold("linux").unwrap());
        assert!(st.load().unwrap().is_empty());
    }

    #[test]
    fn manual_entries_are_kept_forever() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("ignore.conf");
        fs::write(
            &p,
            "IgnorePkg = nvidia nvidia-utils\n# dubler-hold gone 2020-01-01T00:00:00+00:00\n\
             # dubler-hold old 2020-01-01T00:00:00+00:00\nIgnorePkg=old\n",
        )
        .unwrap();
        let st = HoldStore::new(&p);
        let holds = st.load().unwrap();
        assert_eq!(holds.len(), 3);
        assert_eq!(holds[0].until, None);
        assert_eq!(holds[0].until_text(), "bezterminowo");
        let removed = st.prune(at(20, 3)).unwrap();
        assert_eq!(
            removed.iter().map(|h| h.pkg.as_str()).collect::<Vec<_>>(),
            ["old"]
        );
        let left: Vec<String> = st.load().unwrap().into_iter().map(|h| h.pkg).collect();
        assert_eq!(left, ["nvidia", "nvidia-utils"]);
    }

    #[test]
    fn render_parse_roundtrip() {
        let holds = vec![
            Hold {
                pkg: "b".into(),
                until: Some(at(22, 1).fixed_offset()),
            },
            Hold {
                pkg: "a".into(),
                until: None,
            },
        ];
        let mut back = parse(&render(&holds));
        back.sort_by(|x, y| y.pkg.cmp(&x.pkg));
        assert_eq!(back, holds);
    }

    #[test]
    fn validates_input() {
        let t = tempfile::tempdir().unwrap();
        let st = HoldStore::new(t.path().join("x.conf"));
        assert!(st.hold("../etc", 1, at(20, 1)).is_err());
        assert!(st.hold("-rf", 1, at(20, 1)).is_err());
        assert!(st.hold("a b", 1, at(20, 1)).is_err());
        assert!(st.hold("linux", 0, at(20, 1)).is_err());
        assert!(st.hold("lib32-gcc-libs", 1, at(20, 1)).is_ok());
        assert!(st.hold("gtk+3@x", 1, at(20, 1)).is_ok());
    }

    #[test]
    fn checks_pacman_conf_include() {
        let f = Path::new("/etc/pacman.d/dubler-ignore.conf");
        let ok = "[options]\nHoldPkg = pacman\nInclude = /etc/pacman.d/dubler-ignore.conf\n[core]\nInclude = /etc/pacman.d/mirrorlist\n";
        assert_eq!(include_status(ok, f), IncludeStatus::Included);
        assert!(include_hint(IncludeStatus::Included, f).is_none());
        let commented = "[options]\n#Include = /etc/pacman.d/dubler-ignore.conf\n";
        assert_eq!(include_status(commented, f), IncludeStatus::Missing);
        let wrong = "[options]\n[extra]\nInclude = /etc/pacman.d/dubler-ignore.conf\n";
        assert_eq!(include_status(wrong, f), IncludeStatus::OutsideOptions);
        assert!(
            include_hint(IncludeStatus::Missing, f)
                .unwrap()
                .contains("[options]")
        );
    }
}
