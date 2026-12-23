//! Transakcje z automatycznym backupem.
//!
//! Każda modyfikacja pliku (konfiguracja, `.pacnew`, magazyn baz, plik
//! intencji) idzie przez [`Transaction`], która *przed* zmianą kopiuje
//! poprzedni stan (lub zapisuje, że pliku nie było) do
//! `/var/lib/oksavi/backups/<id>/`. Manifest jest zapisywany po każdym
//! wpisie, więc nawet przerwana operacja da się wycofać.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::fsutil::{self, FileMeta};
use crate::paths::{BACKUP_DIR, Paths};

const ROLLBACK_PREFIX: &str = "rollback ";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub created: String,
    pub description: String,
    #[serde(default)]
    pub rolled_back: bool,
    #[serde(default, rename = "entry")]
    pub entries: Vec<BackupEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupEntry {
    pub path: String,
    pub existed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gid: Option<u32>,
}

impl BackupEntry {
    fn meta(&self) -> Option<FileMeta> {
        Some(FileMeta {
            mode: self.mode?,
            uid: self.uid?,
            gid: self.gid?,
        })
    }
}

pub struct Transaction<'a> {
    paths: &'a Paths,
    dir: PathBuf,
    manifest: Manifest,
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

impl<'a> Transaction<'a> {
    pub fn begin(paths: &'a Paths, description: impl Into<String>) -> Result<Self> {
        let base = paths.host(BACKUP_DIR);
        fsutil::ensure_dir(&base, 0o700)?;
        let stamp = Utc::now().format("%Y%m%d-%H%M%S-%3f").to_string();
        let mut id = stamp.clone();
        let mut n = 1;
        while base.join(&id).exists() {
            id = format!("{stamp}-{n}");
            n += 1;
        }
        let dir = base.join(&id);
        fsutil::ensure_dir(&dir.join("files"), 0o700)?;
        Ok(Self {
            paths,
            dir,
            manifest: Manifest {
                id,
                created: now(),
                description: description.into(),
                rolled_back: false,
                entries: Vec::new(),
            },
        })
    }

    pub fn id(&self) -> &str {
        &self.manifest.id
    }

    fn save_manifest(&self) -> Result<()> {
        let text = toml::to_string_pretty(&self.manifest)?;
        fsutil::atomic_write(
            &self.dir.join("manifest.toml"),
            text.as_bytes(),
            None,
            0o600,
        )
    }

    /// Zapamiętuje stan pliku przed pierwszą modyfikacją w tej transakcji.
    pub fn backup(&mut self, logical: &Path) -> Result<()> {
        let key = logical.to_string_lossy().into_owned();
        if self.manifest.entries.iter().any(|e| e.path == key) {
            return Ok(());
        }
        let host = self.paths.host(logical);
        let entry = match fs::metadata(&host) {
            Ok(md) => {
                let stored = format!("files/{:04}", self.manifest.entries.len());
                fs::copy(&host, self.dir.join(&stored))
                    .with_context(|| format!("backup {} nie powiódł się", host.display()))?;
                let m = FileMeta::from_metadata(&md);
                BackupEntry {
                    path: key,
                    existed: true,
                    stored: Some(stored),
                    mode: Some(m.mode),
                    uid: Some(m.uid),
                    gid: Some(m.gid),
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => BackupEntry {
                path: key,
                existed: false,
                stored: None,
                mode: None,
                uid: None,
                gid: None,
            },
            Err(e) => {
                return Err(e).with_context(|| format!("nie można odczytać {}", host.display()));
            }
        };
        self.manifest.entries.push(entry);
        self.save_manifest()
    }

    /// Zapis atomowy z wcześniejszym backupem. Brakujące katalogi powstają z 0755.
    pub fn write(
        &mut self,
        logical: &Path,
        content: &[u8],
        meta: Option<FileMeta>,
        default_mode: u32,
    ) -> Result<()> {
        self.backup(logical)?;
        let host = self.paths.host(logical);
        if let Some(parent) = host.parent() {
            fsutil::ensure_dir(parent, 0o755)?;
        }
        fsutil::atomic_write(&host, content, meta, default_mode)
    }

    pub fn remove(&mut self, logical: &Path) -> Result<()> {
        self.backup(logical)?;
        match fs::remove_file(self.paths.host(logical)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("nie można usunąć {}", logical.display())),
        }
    }

    /// Zamyka transakcję; pusta transakcja nie zostawia śladu.
    pub fn commit(self) -> Result<Option<String>> {
        if self.manifest.entries.is_empty() {
            let _ = fs::remove_dir_all(&self.dir);
            return Ok(None);
        }
        self.save_manifest()?;
        Ok(Some(self.manifest.id))
    }
}

fn manifest_path(paths: &Paths, id: &str) -> PathBuf {
    paths.host(BACKUP_DIR).join(id).join("manifest.toml")
}

pub fn load(paths: &Paths, id: &str) -> Result<Manifest> {
    if id.contains('/') || id.contains("..") {
        bail!("nieprawidłowy identyfikator kopii: {id}");
    }
    let p = manifest_path(paths, id);
    let text = fs::read_to_string(&p).with_context(|| format!("brak kopii {id}"))?;
    toml::from_str(&text).with_context(|| format!("uszkodzony manifest {}", p.display()))
}

/// Wszystkie transakcje, od najstarszej.
pub fn list(paths: &Paths) -> Result<Vec<Manifest>> {
    let dir = paths.host(BACKUP_DIR);
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("nie można odczytać {}", dir.display())),
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Ok(m) = load(paths, &name) {
            out.push(m);
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// Wycofuje transakcję `id` (domyślnie: ostatnią niewycofaną zmianę, która
/// sama nie jest wycofaniem). Wycofanie też jest transakcją, więc da się je
/// cofnąć podając jego identyfikator.
pub fn rollback(paths: &Paths, id: Option<&str>) -> Result<(Manifest, Option<String>)> {
    let mut target = match id {
        Some(id) => load(paths, id)?,
        None => list(paths)?
            .into_iter()
            .rev()
            .find(|m| !m.rolled_back && !m.description.starts_with(ROLLBACK_PREFIX))
            .ok_or_else(|| anyhow!("brak zmian do wycofania"))?,
    };
    if target.rolled_back {
        bail!("zmiana {} została już wycofana", target.id);
    }
    let src = paths.host(BACKUP_DIR).join(&target.id);
    let mut tx = Transaction::begin(paths, format!("{ROLLBACK_PREFIX}{}", target.id))?;
    for e in &target.entries {
        let logical = Path::new(&e.path);
        if e.existed {
            let stored = e
                .stored
                .as_deref()
                .ok_or_else(|| anyhow!("brak kopii pliku {}", e.path))?;
            let content = fs::read(src.join(stored))
                .with_context(|| format!("brak kopii pliku {}", e.path))?;
            tx.write(logical, &content, e.meta(), 0o644)?;
        } else {
            tx.remove(logical)?;
        }
    }
    let new_id = tx.commit()?;
    target.rolled_back = true;
    let text = toml::to_string_pretty(&target)?;
    fsutil::atomic_write(
        &manifest_path(paths, &target.id),
        text.as_bytes(),
        None,
        0o600,
    )?;
    Ok((target, new_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transaction_backup_and_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        fs::create_dir_all(paths.host("/etc")).unwrap();
        fs::write(paths.host("/etc/a.conf"), "A1").unwrap();
        fs::write(paths.host("/etc/a.conf.pacnew"), "A2").unwrap();

        let mut tx = Transaction::begin(&paths, "test").unwrap();
        tx.write(Path::new("/etc/a.conf"), b"merged", None, 0o644)
            .unwrap();
        tx.remove(Path::new("/etc/a.conf.pacnew")).unwrap();
        tx.write(Path::new("/var/lib/x/new"), b"n", None, 0o600)
            .unwrap();
        let id = tx.commit().unwrap().unwrap();

        assert_eq!(
            fs::read_to_string(paths.host("/etc/a.conf")).unwrap(),
            "merged"
        );
        assert!(!paths.host("/etc/a.conf.pacnew").exists());

        let (m, rb_id) = rollback(&paths, None).unwrap();
        assert_eq!(m.id, id);
        assert!(rb_id.is_some());
        assert_eq!(fs::read_to_string(paths.host("/etc/a.conf")).unwrap(), "A1");
        assert_eq!(
            fs::read_to_string(paths.host("/etc/a.conf.pacnew")).unwrap(),
            "A2"
        );
        assert!(!paths.host("/var/lib/x/new").exists());

        // Drugi raz nie ma czego wycofać (wycofania są pomijane).
        assert!(rollback(&paths, None).is_err());
        // Ale wycofanie można cofnąć jawnie.
        rollback(&paths, rb_id.as_deref()).unwrap();
        assert_eq!(
            fs::read_to_string(paths.host("/etc/a.conf")).unwrap(),
            "merged"
        );
        assert_eq!(list(&paths).unwrap().len(), 3);
    }

    #[test]
    fn empty_transaction_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let tx = Transaction::begin(&paths, "pusta").unwrap();
        assert!(tx.commit().unwrap().is_none());
        assert!(list(&paths).unwrap().is_empty());
    }

    #[test]
    fn rejects_path_traversal_ids() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(&Paths::new(dir.path()), "../x").is_err());
    }
}
