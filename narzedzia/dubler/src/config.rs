//! Konfiguracja `/etc/dubler.toml`. Brak pliku oznacza wartości domyślne.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub paths: PathsCfg,
    pub update: UpdateCfg,
    pub timeouts: Timeouts,
    pub boot: BootCfg,
    pub apps: AppsCfg,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PathsCfg {
    /// Gdzie powstają snapshoty (musi leżeć na tym samym Btrfs co `/`).
    pub snapshot_dir: PathBuf,
    pub report_dir: PathBuf,
    /// Plik z tymczasowymi `IgnorePkg`, includowany z `pacman.conf`.
    pub ignore_file: PathBuf,
    pub pkg_cache: PathBuf,
}

impl Default for PathsCfg {
    fn default() -> Self {
        Self {
            snapshot_dir: "/var/lib/dubler/snapshots".into(),
            report_dir: "/var/lib/dubler/reports".into(),
            ignore_file: "/etc/pacman.d/dubler-ignore.conf".into(),
            pkg_cache: "/var/cache/pacman/pkg".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateCfg {
    /// Podpina hostowy cache paczek — pobrane pliki przydadzą się potem.
    pub share_pkg_cache: bool,
    /// Rozruch i aplikacje także PRZED aktualizacją, żeby raportować tylko
    /// nowe problemy (regresje), a nie te, które były już wcześniej.
    pub baseline: bool,
    /// Dodatkowe argumenty dla `pacman -Su` w kopii.
    pub extra_pacman_args: Vec<String>,
}

impl Default for UpdateCfg {
    fn default() -> Self {
        Self {
            share_pkg_cache: true,
            baseline: true,
            extra_pacman_args: Vec::new(),
        }
    }
}

/// Limity czasu w sekundach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Timeouts {
    pub update: u64,
    pub boot: u64,
    pub app: u64,
    pub shutdown: u64,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            update: 3600,
            boot: 180,
            app: 10,
            shutdown: 60,
        }
    }
}

impl Timeouts {
    pub fn update(&self) -> Duration {
        Duration::from_secs(self.update)
    }
    pub fn boot(&self) -> Duration {
        Duration::from_secs(self.boot)
    }
    pub fn shutdown(&self) -> Duration {
        Duration::from_secs(self.shutdown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BootCfg {
    /// Kontener bez dostępu do sieci hosta.
    pub private_network: bool,
    /// Jednostki maskowane w kopii (żeby np. timer dublera nie odpalił się
    /// w kontenerze). Wzorce z `*`.
    pub mask_units: Vec<String>,
    /// Jednostki, których awarii nie zgłaszamy. Wzorce z `*`.
    pub ignore_units: Vec<String>,
    /// Fragmenty komunikatów journala, które ignorujemy.
    pub ignore_journal: Vec<String>,
    /// Ostrzeżenie, gdy rozruch po aktualizacji jest wolniejszy o tyle procent.
    pub boot_time_warn_pct: u32,
}

impl Default for BootCfg {
    fn default() -> Self {
        Self {
            private_network: true,
            mask_units: vec!["dubler.timer".into(), "dubler.service".into()],
            ignore_units: vec![
                "systemd-networkd-wait-online.service".into(),
                "NetworkManager-wait-online.service".into(),
            ],
            ignore_journal: Vec::new(),
            boot_time_warn_pct: 50,
        }
    }
}

/// Sposób uruchamiania aplikacji w kontenerze.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Backend {
    /// Bezpośrednio (narzędzia CLI).
    Direct,
    /// `xvfb-run -a` (X11).
    #[default]
    XvfbRun,
    /// `weston --backend=headless`.
    Weston,
    /// `cage` z `WLR_BACKENDS=headless`.
    Cage,
    /// Własny kompozytor bezgłowy: `apps.custom_wrapper` + polecenie.
    Custom,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Backend::Direct => "direct",
            Backend::XvfbRun => "xvfb-run",
            Backend::Weston => "weston",
            Backend::Cage => "cage",
            Backend::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppsCfg {
    pub enabled: bool,
    pub backend: Backend,
    /// Wrapper dla `backend = "custom"`, np. `["oksavi-headless", "--"]`.
    pub custom_wrapper: Vec<String>,
    /// Użytkownik w kontenerze: nazwa, `root` albo `auto` (pierwszy uid ≥ 1000).
    pub user: String,
    /// Nakłada `/home` hosta przez overlay (zapisy idą do tmpfs, host bez zmian).
    pub home_overlay: bool,
    pub private_network: bool,
    /// Wykrywanie aplikacji z historii jednostek `app-*.scope`.
    pub auto_detect: bool,
    pub max_auto: usize,
    pub detect_days: u32,
    /// Nazwy pomijanych aplikacji (wzorce z `*`).
    pub exclude: Vec<String>,
    pub list: Vec<AppEntry>,
}

impl Default for AppsCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: Backend::default(),
            custom_wrapper: Vec::new(),
            user: "auto".into(),
            home_overlay: true,
            private_network: true,
            auto_detect: true,
            max_auto: 8,
            detect_days: 30,
            exclude: vec!["xdg-user-dirs*".into()],
            list: Vec::new(),
        }
    }
}

/// Aplikacja z konfiguracji; nadpisuje wykrytą o tej samej nazwie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppEntry {
    pub name: String,
    /// Polecenie w składni powłoki, np. `"firefox --new-instance"`.
    pub command: String,
    #[serde(default = "yes")]
    pub gui: bool,
    #[serde(default)]
    pub backend: Option<Backend>,
    /// Własny limit czasu w sekundach.
    #[serde(default)]
    pub timeout: Option<u64>,
}

fn yes() -> bool {
    true
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(s) => Self::parse(&s).with_context(|| format!("błąd w {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("nie można czytać {}", path.display())),
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(toml::from_str(s)?)
    }
}

/// Dopasowanie wzorca z `*` (dowolny ciąg znaków).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

pub fn matches_any(patterns: &[String], text: &str) -> bool {
    patterns.iter().any(|p| glob_match(p, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let t = tempfile::tempdir().unwrap();
        let c = Config::load(&t.path().join("none.toml")).unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(c.timeouts.app, 10);
        assert_eq!(c.apps.backend, Backend::XvfbRun);
    }

    #[test]
    fn contrib_config_equals_defaults() {
        let s = include_str!("../contrib/dubler.toml");
        assert_eq!(Config::parse(s).unwrap(), Config::default());
    }

    #[test]
    fn parses_full_config() {
        let c = Config::parse(
            r#"
            [timeouts]
            app = 5
            [apps]
            backend = "weston"
            auto_detect = false
            [[apps.list]]
            name = "firefox"
            command = "firefox --new-instance"
            [[apps.list]]
            name = "rg"
            command = "rg --version"
            gui = false
            backend = "direct"
            timeout = 3
            "#,
        )
        .unwrap();
        assert_eq!(c.timeouts.app, 5);
        assert_eq!(c.timeouts.boot, 180);
        assert_eq!(c.apps.backend, Backend::Weston);
        assert!(!c.apps.auto_detect);
        assert_eq!(c.apps.list.len(), 2);
        assert!(c.apps.list[0].gui);
        assert_eq!(c.apps.list[1].backend, Some(Backend::Direct));
        assert_eq!(c.apps.list[1].timeout, Some(3));
    }

    #[test]
    fn rejects_unknown_keys_and_backends() {
        assert!(Config::parse("[apps]\nbackend = \"wayfire\"").is_err());
        assert!(Config::parse("[boot]\ntypo = 1").is_err());
        assert!(Config::parse("bogus = 1").is_err());
    }

    #[test]
    fn globbing() {
        assert!(glob_match("a*", "abc"));
        assert!(glob_match("*.service", "x.service"));
        assert!(glob_match("a*c*e", "abcde"));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "exactly"));
        assert!(!glob_match("a*b", "ab_c"));
        assert!(!glob_match("ab*ba", "aba"));
        assert!(glob_match("*", ""));
    }
}
