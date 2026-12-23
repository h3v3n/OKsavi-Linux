//! Persistent record of what was approved: `~/.local/share/poligraf/state.json`.
//!
//! Written only after a successful `pacman -U`, atomically (temp file + fsync + rename), so a
//! crash or a declined prompt never turns an unreviewed build into a trusted baseline.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::scanner::Fingerprint;

pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub version: u32,
    /// Keyed by AUR package base.
    #[serde(default)]
    pub bases: BTreeMap<String, BaseRecord>,
}

/// Metadata of a package base plus the fingerprint of every package installed from it.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseRecord {
    /// `None` = the package was orphaned when it was approved.
    pub maintainer: Option<String>,
    pub last_modified: i64,
    pub version: String,
    pub domains: BTreeSet<String>,
    /// Keyed by pkgname (split packages share one base).
    pub packages: BTreeMap<String, Fingerprint>,
    /// Unix time of the approval.
    pub recorded_at: u64,
}

impl State {
    /// Loads the state; a missing file is an empty state.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    version: STATE_VERSION,
                    ..Self::default()
                });
            }
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        let state: Self = serde_json::from_str(&text)
            .with_context(|| format!("{} is corrupted", path.display()))?;
        if state.version > STATE_VERSION {
            bail!(
                "{} was written by a newer poligraf (format {})",
                path.display(),
                state.version
            );
        }
        Ok(state)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let dir = path
            .parent()
            .context("state path has no parent directory")?;
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let tmp = path.with_extension("json.tmp");
        let mut data = serde_json::to_vec_pretty(&Self {
            version: STATE_VERSION,
            ..self.clone()
        })?;
        data.push(b'\n');
        let mut file = std::fs::File::create(&tmp)
            .with_context(|| format!("cannot write {}", tmp.display()))?;
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        Ok(())
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn xdg_dir(var: &str, fallback: &str) -> Result<PathBuf> {
    match std::env::var_os(var).map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => Ok(dir),
        _ => Ok(crate::sandbox::home_dir()?.join(fallback)),
    }
}

/// `$XDG_DATA_HOME/poligraf/state.json` (default `~/.local/share/poligraf/state.json`).
pub fn default_path() -> Result<PathBuf> {
    Ok(xdg_dir("XDG_DATA_HOME", ".local/share")?.join("poligraf/state.json"))
}

/// `$XDG_CACHE_HOME/poligraf` (default `~/.cache/poligraf`): AUR clones and builds.
pub fn cache_dir() -> Result<PathBuf> {
    Ok(xdg_dir("XDG_CACHE_HOME", ".cache")?.join("poligraf"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_empty_state_and_roundtrip_works() {
        let dir = std::env::temp_dir().join(format!("poligraf-state-{}", std::process::id()));
        let path = dir.join("sub/state.json");
        let empty = State::load(&path).unwrap();
        assert!(empty.bases.is_empty());

        let mut state = State::default();
        let mut record = BaseRecord {
            maintainer: None,
            last_modified: 1_700_000_000,
            version: "1.0-1".into(),
            domains: ["github.com".to_string()].into(),
            recorded_at: 42,
            ..BaseRecord::default()
        };
        record.packages.insert(
            "demo".into(),
            Fingerprint {
                version: "1.0-1".into(),
                setuid: ["/usr/bin/demo".to_string()].into(),
                ..Default::default()
            },
        );
        state.bases.insert("demo".into(), record);
        state.save(&path).unwrap();
        assert!(!path.with_extension("json.tmp").exists());

        let loaded = State::load(&path).unwrap();
        assert_eq!(loaded.version, STATE_VERSION);
        assert_eq!(loaded.bases, state.bases);

        std::fs::write(&path, "{ broken").unwrap();
        assert!(State::load(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
