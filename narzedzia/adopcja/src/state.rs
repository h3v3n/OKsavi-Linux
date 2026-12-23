//! Stan: kandydaci (`pending.json`) i zaadoptowane paczki (`adopted.json`).
//! Daemon i CLI modyfikują stan pod wspólną blokadą `flock`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::paths::{ADOPTED, PENDING, Paths, STATE_DIR, STATE_LOCK};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub comm: String,
    pub cmdline: String,
    pub cwd: Option<PathBuf>,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: u64,
    /// RFC 3339.
    pub detected: String,
    /// `daemon` albo `run`.
    pub source: String,
    pub origin: Origin,
    pub name_guess: String,
    pub version_guess: String,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Adopted {
    pub name: String,
    pub version: String,
    pub arch: String,
    /// Zbudowana paczka (ścieżka logiczna) – do ponownej instalacji.
    pub package: PathBuf,
    pub adopted: String,
    pub candidate_id: u64,
    pub origin: Origin,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub next_id: u64,
    pub candidates: Vec<Candidate>,
}

impl Default for Pending {
    fn default() -> Self {
        Self {
            next_id: 1,
            candidates: Vec::new(),
        }
    }
}

pub struct Store {
    paths: Paths,
}

/// Trzymana blokada stanu (zwalniana przy upuszczeniu).
pub struct StateLock(#[allow(dead_code)] File);

fn ensure_dir(p: &Path) -> Result<()> {
    if p.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(p)
        .with_context(|| format!("nie można utworzyć {}", p.display()))
}

/// Zapis atomowy: plik tymczasowy → fsync → rename.
pub fn atomic_write(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("brak katalogu dla {}", path.display()))?;
    ensure_dir(dir)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".adopcja-")
        .tempfile_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

impl Store {
    pub fn new(paths: Paths) -> Self {
        Self { paths }
    }

    pub fn lock(&self) -> Result<StateLock> {
        let p = self.paths.host(STATE_LOCK);
        ensure_dir(&self.paths.host(STATE_DIR))?;
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&p)
            .with_context(|| format!("nie można otworzyć {}", p.display()))?;
        f.lock().context("blokada stanu")?;
        Ok(StateLock(f))
    }

    fn read<T: DeserializeOwned + Default>(&self, logical: &str) -> Result<T> {
        let p = self.paths.host(logical);
        match fs::read_to_string(&p) {
            Ok(t) => {
                serde_json::from_str(&t).with_context(|| format!("uszkodzony {}", p.display()))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(e).with_context(|| format!("nie można odczytać {}", p.display())),
        }
    }

    fn write<T: Serialize>(&self, logical: &str, value: &T) -> Result<()> {
        let mut data = serde_json::to_vec_pretty(value)?;
        data.push(b'\n');
        atomic_write(&self.paths.host(logical), &data, 0o644)
    }

    pub fn pending(&self) -> Result<Pending> {
        self.read(PENDING)
    }

    pub fn save_pending(&self, p: &Pending) -> Result<()> {
        self.write(PENDING, p)
    }

    pub fn adopted(&self) -> Result<Vec<Adopted>> {
        self.read(ADOPTED)
    }

    pub fn save_adopted(&self, a: &[Adopted]) -> Result<()> {
        self.write(ADOPTED, &a)
    }

    /// Dodaje kandydata (pod blokadą) i zwraca jego identyfikator.
    pub fn add(&self, mut c: Candidate) -> Result<u64> {
        let _l = self.lock()?;
        let mut p = self.pending()?;
        c.id = p.next_id;
        p.next_id += 1;
        p.candidates.push(c);
        self.save_pending(&p)?;
        Ok(p.next_id - 1)
    }

    pub fn get(&self, id: u64) -> Result<Candidate> {
        self.pending()?
            .candidates
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| anyhow!("brak kandydata o ID {id} (zobacz `adopcja list`)"))
    }

    /// Usuwa kandydata (wywoływać pod blokadą).
    pub fn remove(&self, id: u64) -> Result<Candidate> {
        let mut p = self.pending()?;
        let idx = p
            .candidates
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| anyhow!("brak kandydata o ID {id}"))?;
        let c = p.candidates.remove(idx);
        self.save_pending(&p)?;
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn candidate(files: &[&str]) -> Candidate {
        Candidate {
            id: 0,
            detected: "2026-12-20T10:00:00Z".into(),
            source: "run".into(),
            origin: Origin {
                comm: "make".into(),
                cmdline: "make install".into(),
                cwd: None,
                pid: 1,
            },
            name_guess: "foo".into(),
            version_guess: "1.0".into(),
            files: files.iter().map(PathBuf::from).collect(),
        }
    }

    #[test]
    fn add_get_remove_with_increasing_ids() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::new(Paths::new(dir.path()));
        assert!(s.pending().unwrap().candidates.is_empty());
        assert_eq!(s.add(candidate(&["/opt/a"])).unwrap(), 1);
        assert_eq!(s.add(candidate(&["/opt/b"])).unwrap(), 2);
        assert_eq!(s.get(2).unwrap().files, vec![PathBuf::from("/opt/b")]);
        {
            let _l = s.lock().unwrap();
            assert_eq!(s.remove(1).unwrap().id, 1);
        }
        assert!(s.get(1).is_err());
        assert_eq!(
            s.add(candidate(&["/opt/c"])).unwrap(),
            3,
            "ID nie są używane ponownie"
        );
        let text = fs::read_to_string(dir.path().join("var/lib/adopcja/pending.json")).unwrap();
        assert!(text.contains("\"next_id\": 4"));
        assert!(s.adopted().unwrap().is_empty());
    }
}
