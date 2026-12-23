//! Drobne narzędzia plikowe: atomowy zapis i blokada wyłączna.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};

pub fn ensure_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("nie można utworzyć {}", dir.display()))
}

/// Zapis przez plik tymczasowy w tym samym katalogu → fsync → rename.
pub fn atomic_write(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("brak katalogu dla {}", path.display()))?;
    ensure_dir(dir)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".dubler-")
        .tempfile_in(dir)
        .with_context(|| format!("nie można pisać w {}", dir.display()))?;
    tmp.write_all(data)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)
        .map_err(|e| e.error)
        .with_context(|| format!("nie można zapisać {}", path.display()))?;
    Ok(())
}

/// Blokada wyłączna trzymana do końca życia obiektu.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

fn open_lock(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent() {
        ensure_dir(dir)?;
    }
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("nie można otworzyć {}", path.display()))
}

impl Lock {
    /// Nieblokująca próba; błąd z czytelnym komunikatem, gdy zajęta.
    pub fn try_acquire(path: &Path, what: &str) -> Result<Self> {
        let file = open_lock(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(fs::TryLockError::WouldBlock) => {
                bail!("{what} już trwa (blokada {})", path.display())
            }
            Err(fs::TryLockError::Error(e)) => {
                Err(e).with_context(|| format!("blokada {}", path.display()))
            }
        }
    }

    /// Czy ktoś inny trzyma blokadę (bez jej przejmowania na dłużej).
    pub fn is_held(path: &Path) -> bool {
        if !path.exists() {
            return false;
        }
        match OpenOptions::new().write(true).open(path) {
            Ok(f) => matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_creates_dirs_and_mode() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a/b/c.txt");
        atomic_write(&p, b"x", 0o640).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"x");
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o640
        );
        atomic_write(&p, b"yy", 0o644).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"yy");
    }

    #[test]
    fn lock_is_exclusive() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("l/run.lock");
        assert!(!Lock::is_held(&p));
        let l = Lock::try_acquire(&p, "test").unwrap();
        assert!(Lock::is_held(&p));
        let err = Lock::try_acquire(&p, "Test dublera").unwrap_err();
        assert!(err.to_string().contains("już trwa"), "{err}");
        drop(l);
        assert!(!Lock::is_held(&p));
        Lock::try_acquire(&p, "test").unwrap();
    }
}
