//! Lokalna baza pacmana: indeks posiadanych plików (czytany bezpośrednio
//! z `local/*/files` – szybciej niż `pacman -Qo` dla każdego pliku),
//! blokada `db.lck` i rejestracja paczek przez `pacman -U --dbonly`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

use crate::paths::{PACMAN_DB, PACMAN_DB_LOCK, Paths};

#[derive(Debug, Default, Clone)]
pub struct OwnedIndex {
    files: HashSet<PathBuf>,
    packages: HashSet<String>,
}

/// Wiersze sekcji `%NAZWA%` z pliku bazy (`desc`, `files`).
fn section<'a>(text: &'a str, name: &str) -> impl Iterator<Item = &'a str> {
    let header = format!("%{name}%");
    text.lines()
        .skip_while(move |l| *l != header)
        .skip(1)
        .take_while(|l| !l.is_empty())
}

impl OwnedIndex {
    pub fn load(paths: &Paths) -> Result<Self> {
        let local = paths.host(PACMAN_DB).join("local");
        let mut idx = Self::default();
        let rd = match fs::read_dir(&local) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(idx),
            Err(e) => {
                return Err(e).with_context(|| format!("nie można odczytać {}", local.display()));
            }
        };
        for entry in rd.flatten() {
            let dir = entry.path();
            if let Ok(desc) = fs::read_to_string(dir.join("desc"))
                && let Some(name) = section(&desc, "NAME").next()
            {
                idx.packages.insert(name.to_string());
            }
            if let Ok(files) = fs::read_to_string(dir.join("files")) {
                for f in section(&files, "FILES") {
                    idx.files
                        .insert(Path::new("/").join(f.trim_end_matches('/')));
                }
            }
        }
        Ok(idx)
    }

    pub fn owns(&self, logical: &Path) -> bool {
        self.files.contains(logical)
    }

    pub fn has_package(&self, name: &str) -> bool {
        self.packages.contains(name)
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// Znacznik zmian bazy (mtime katalogu `local`) – do odświeżania indeksu.
pub fn db_stamp(paths: &Paths) -> Option<SystemTime> {
    fs::metadata(paths.host(PACMAN_DB).join("local"))
        .and_then(|m| m.modified())
        .ok()
}

/// Czy pacman właśnie pracuje.
pub fn db_locked(paths: &Paths) -> bool {
    paths.host(PACMAN_DB_LOCK).exists()
}

pub struct Pacman {
    bin: PathBuf,
    paths: Paths,
}

impl Pacman {
    pub fn new(bin: impl Into<PathBuf>, paths: Paths) -> Self {
        Self {
            bin: bin.into(),
            paths,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.bin);
        if !self.paths.is_system_root() {
            cmd.arg("--root").arg(self.paths.root());
            cmd.arg("--dbpath").arg(self.paths.host(PACMAN_DB));
        }
        cmd
    }

    /// Usuwa paczkę z bazy, nie dotykając plików (`-R --dbonly`). Bez `-d`:
    /// jeśli coś od niej zależy, pacman odmówi.
    pub fn unregister(&self, name: &str) -> Result<()> {
        let status = self
            .command()
            .args(["-R", "--dbonly", "--noconfirm", "--", name])
            .status()
            .with_context(|| format!("nie można uruchomić {}", self.bin.display()))?;
        if !status.success() {
            bail!("pacman -R --dbonly {name} zakończył się błędem ({status})");
        }
        Ok(())
    }

    /// Rejestruje paczkę w bazie bez rozpakowywania plików (już są na dysku).
    pub fn register(&self, pkg: &Path) -> Result<()> {
        let mut cmd = self.command();
        cmd.args(["-U", "--dbonly", "--noconfirm"]).arg(pkg);
        let status = cmd
            .status()
            .with_context(|| format!("nie można uruchomić {}", self.bin.display()))?;
        if !status.success() {
            bail!("pacman -U --dbonly zakończył się błędem ({status})");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn fake_db(root: &Path, name: &str, files: &[&str]) {
        let dir = root.join(format!("var/lib/pacman/local/{name}-1.0-1"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("desc"),
            format!("%NAME%\n{name}\n\n%VERSION%\n1.0-1\n\n"),
        )
        .unwrap();
        fs::write(
            dir.join("files"),
            format!("%FILES%\n{}\n\n%BACKUP%\netc/x\tabc\n\n", files.join("\n")),
        )
        .unwrap();
    }

    #[test]
    fn loads_owned_files_and_packages() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        assert!(OwnedIndex::load(&paths).unwrap().is_empty());
        assert!(!db_locked(&paths));
        fake_db(dir.path(), "foo", &["usr/", "usr/bin/", "usr/bin/foo"]);
        let idx = OwnedIndex::load(&paths).unwrap();
        assert!(idx.owns(Path::new("/usr/bin/foo")));
        assert!(idx.owns(Path::new("/usr/bin")));
        assert!(!idx.owns(Path::new("/etc/x")), "sekcja BACKUP to nie pliki");
        assert!(!idx.owns(Path::new("/usr/bin/bar")));
        assert!(idx.has_package("foo"));
        assert_eq!(idx.len(), 3);
        assert!(db_stamp(&paths).is_some());
        fs::write(dir.path().join("var/lib/pacman/db.lck"), "").unwrap();
        assert!(db_locked(&paths));
    }
}
