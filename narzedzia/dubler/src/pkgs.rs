//! Parsowanie `pacman -Q` / `pacman -Qu` i różnica wersji przed/po.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

pub type PkgMap = BTreeMap<String, String>;

/// `pacman -Q`: linie `nazwa wersja`.
pub fn parse_query(s: &str) -> PkgMap {
    s.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let (n, v) = (it.next()?, it.next()?);
            Some((n.to_string(), v.to_string()))
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upgrade {
    pub name: String,
    pub old: String,
    pub new: String,
    pub ignored: bool,
}

/// `pacman -Qu`: linie `nazwa stara -> nowa [ignored]`.
pub fn parse_upgrades(s: &str) -> Vec<Upgrade> {
    s.lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            if w.len() < 4 || w[2] != "->" {
                return None;
            }
            Some(Upgrade {
                name: w[0].to_string(),
                old: w[1].to_string(),
                new: w[3].to_string(),
                ignored: w.get(4) == Some(&"[ignored]"),
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PkgChange {
    pub name: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

impl fmt::Display for PkgChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.old, &self.new) {
            (Some(o), Some(n)) => write!(f, "{} {o} → {n}", self.name),
            (None, Some(n)) => write!(f, "{} (nowa) {n}", self.name),
            (Some(o), None) => write!(f, "{} {o} (usunięta)", self.name),
            (None, None) => write!(f, "{}", self.name),
        }
    }
}

pub fn diff(before: &PkgMap, after: &PkgMap) -> Vec<PkgChange> {
    let mut names: Vec<&String> = before.keys().chain(after.keys()).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter_map(|n| {
            let (o, a) = (before.get(n), after.get(n));
            (o != a).then(|| PkgChange {
                name: n.clone(),
                old: o.cloned(),
                new: a.cloned(),
            })
        })
        .collect()
}

/// Przyczyna nieudanego `pacman -Su` w kopii.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuFailure {
    /// Problem z siecią/mirrorem – błąd testu, nie paczek.
    Network(String),
    /// Konflikt lub pytanie, na które `--noconfirm` nie da dobrej odpowiedzi.
    NeedsDecision(String),
    /// Prawdziwa porażka aktualizacji.
    Real,
}

/// Klasyfikuje wyjście nieudanego `pacman -Su` (komunikaty pacmana są
/// angielskie, bo kopia działa z `LANG` hosta – sprawdzamy też polskie).
pub fn classify_su_failure(output: &str) -> SuFailure {
    let low = output.to_lowercase();
    let line_with = |needle: &str| {
        output
            .lines()
            .find(|l| l.to_lowercase().contains(needle))
            .unwrap_or(needle)
            .trim()
            .to_string()
    };
    const NETWORK: &[&str] = &[
        "failed retrieving file",
        "failed to retrieve some files",
        "could not resolve host",
        "failed to connect",
        "connection timed out",
        "operation too slow",
        "download library error",
        "nie udało się pobrać pliku",
    ];
    const DECISION: &[(&str, &str)] = &[
        (
            "conflicting files",
            "konflikt plików (np. --overwrite albo usunięcie plików)",
        ),
        (
            "exists in filesystem",
            "konflikt plików (np. --overwrite albo usunięcie plików)",
        ),
        (
            "are in conflict",
            "konflikt paczek – pacman pyta, którą usunąć",
        ),
        (
            "unresolvable package conflicts",
            "konflikt paczek – pacman pyta, którą usunąć",
        ),
        (
            "could not satisfy dependencies",
            "zależności – aktualizacja zepsułaby inną paczkę",
        ),
        (
            "breaks dependency",
            "zależności – aktualizacja zepsułaby inną paczkę",
        ),
        (
            "is unknown",
            "nieznany klucz PGP – zaktualizuj archlinux-keyring albo zaimportuj klucz",
        ),
        (
            "unknown trust",
            "niezaufany podpis PGP – zaktualizuj archlinux-keyring",
        ),
        ("[y/n]", "pacman zadał pytanie"),
    ];
    if let Some(n) = NETWORK.iter().find(|n| low.contains(*n)) {
        return SuFailure::Network(line_with(n));
    }
    if let Some((n, why)) = DECISION.iter().find(|(n, _)| low.contains(*n)) {
        return SuFailure::NeedsDecision(format!("{why}: {}", line_with(n)));
    }
    SuFailure::Real
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_query() {
        let m = parse_query("linux 6.12.1-1\nbash 5.2-1\n\nbroken\n");
        assert_eq!(m.len(), 2);
        assert_eq!(m["linux"], "6.12.1-1");
    }

    #[test]
    fn parses_upgrades() {
        let u = parse_upgrades("linux 6.1-1 -> 6.2-1\nmesa 1-1 -> 2-1 [ignored]\njunk line\n");
        assert_eq!(u.len(), 2);
        assert_eq!(u[0].new, "6.2-1");
        assert!(!u[0].ignored);
        assert!(u[1].ignored);
    }

    #[test]
    fn diffs_versions() {
        let b = parse_query("a 1\nb 1\nc 1\n");
        let a = parse_query("a 2\nc 1\nd 1\n");
        let d = diff(&b, &a);
        let s: Vec<String> = d.iter().map(ToString::to_string).collect();
        assert_eq!(s, ["a 1 → 2", "b 1 (usunięta)", "d (nowa) 1"]);
    }
}
