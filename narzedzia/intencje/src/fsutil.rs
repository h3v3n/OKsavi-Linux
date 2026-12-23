//! Bezpieczne operacje na plikach: zapis atomowy z zachowaniem uprawnień
//! i właściciela, tworzenie katalogów, blokada wykluczająca równoległe
//! uruchomienia.

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, FileType, Mode, OFlags};

use anyhow::{Context, Result, bail};

use crate::paths::{LOCK_FILE, Paths};

/// Uprawnienia i właściciel pliku.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileMeta {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

impl FileMeta {
    pub fn from_metadata(m: &fs::Metadata) -> Self {
        Self {
            mode: m.mode() & 0o7777,
            uid: m.uid(),
            gid: m.gid(),
        }
    }
}

/// Metadane pliku (po rozwiązaniu dowiązań); `None`, gdy plik nie istnieje.
pub fn meta_of(path: &Path) -> Result<Option<FileMeta>> {
    match fs::metadata(path) {
        Ok(m) => Ok(Some(FileMeta::from_metadata(&m))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("nie można odczytać {}", path.display())),
    }
}

pub fn ensure_dir(path: &Path, mode: u32) -> Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(path)
        .with_context(|| format!("nie można utworzyć katalogu {}", path.display()))
}

/// Katalog otwarty bez śledzenia dowiązania w ostatnim komponencie.
fn open_dir_nofollow(dir: &Path) -> Result<OwnedFd> {
    rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)
    .with_context(|| {
        format!(
            "nie można otworzyć katalogu {} (dowiązania symboliczne katalogów nie są śledzone)",
            dir.display()
        )
    })
}

/// Katalog, w którym nikt poza rootem (i nami) nie podmieni pliku:
/// właściciel root lub bieżący użytkownik, bez prawa zapisu dla grupy i innych.
fn trusted_dir(fd: &OwnedFd) -> Result<bool> {
    let st = rustix::fs::fstat(fd).map_err(io::Error::from)?;
    let owner_ok = st.st_uid == 0 || Some(st.st_uid) == effective_uid();
    Ok(owner_ok && st.st_mode & 0o022 == 0)
}

fn split_name(path: &Path) -> Result<(PathBuf, std::ffi::OsString)> {
    let name = match path.file_name() {
        Some(n)
            if path
                .components()
                .next_back()
                .is_some_and(|c| matches!(c, std::path::Component::Normal(_))) =>
        {
            n
        }
        _ => bail!("{} nie wskazuje pliku", path.display()),
    };
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    Ok((dir, name.to_os_string()))
}

/// Ustala katalog (otwarty) i nazwę pliku, do którego trafi zapis.
/// Dowiązanie symboliczne jest rozwiązywane o jeden poziom; jego cel musi
/// leżeć w zaufanym katalogu (patrz [`trusted_dir`]) i nie może być kolejnym
/// dowiązaniem – inaczej odmowa.
fn write_target(path: &Path) -> Result<(OwnedFd, std::ffi::OsString, PathBuf)> {
    let (dir, name) = split_name(path)?;
    let dfd = open_dir_nofollow(&dir)?;
    let st = match rustix::fs::statat(&dfd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => Some(st),
        Err(rustix::io::Errno::NOENT) => None,
        Err(e) => {
            return Err(io::Error::from(e)).with_context(|| format!("stat {}", path.display()));
        }
    };
    let is_link = st.is_some_and(|st| FileType::from_raw_mode(st.st_mode) == FileType::Symlink);
    if !is_link {
        return Ok((dfd, name, path.to_path_buf()));
    }
    let target = rustix::fs::readlinkat(&dfd, name.as_os_str(), Vec::new())
        .map_err(io::Error::from)
        .with_context(|| format!("readlink {}", path.display()))?;
    let target = PathBuf::from(std::ffi::OsStr::from_bytes(target.as_bytes()));
    let full = if target.is_absolute() {
        target
    } else {
        dir.join(target)
    };
    let (tdir, tname) = split_name(&full)?;
    let tfd = open_dir_nofollow(&tdir)?;
    if !trusted_dir(&tfd)? {
        bail!(
            "odmawiam zapisu: {} to dowiązanie do {}, a katalog {} nie należy do roota \
             albo mogą w nim pisać inni użytkownicy",
            path.display(),
            full.display(),
            tdir.display()
        );
    }
    if let Ok(st) = rustix::fs::statat(&tfd, tname.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
        && FileType::from_raw_mode(st.st_mode) == FileType::Symlink
    {
        bail!(
            "odmawiam zapisu: {} → {} to łańcuch dowiązań",
            path.display(),
            full.display()
        );
    }
    Ok((tfd, tname, full))
}

/// Zapisuje plik atomowo: plik tymczasowy w tym samym katalogu (`openat`
/// z `O_EXCL|O_NOFOLLOW` względem deskryptora katalogu) → `chown` → `chmod`
/// (po `chown`, bo ten kasuje bity setuid) → `fsync` → `renameat` w obrębie
/// tego samego deskryptora → `fsync` katalogu. Katalog nadrzędny jest
/// otwierany z `O_NOFOLLOW`, więc podmiana ścieżki w trakcie nie przekieruje
/// zapisu. Dowiązanie symboliczne nie jest nadpisywane – zapis trafia do
/// pliku, na który wskazuje, o ile ten leży w zaufanym katalogu.
pub fn atomic_write(
    path: &Path,
    content: &[u8],
    meta: Option<FileMeta>,
    default_mode: u32,
) -> Result<()> {
    let (dfd, name, shown) = write_target(path)?;
    let (tmp_name, fd) = (0..100u32)
        .find_map(|attempt| {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            let tmp = format!(".intencje-{}-{nanos:x}-{attempt}.tmp", std::process::id());
            match rustix::fs::openat(
                &dfd,
                tmp.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o600),
            ) {
                Ok(fd) => Some(Ok((tmp, fd))),
                Err(rustix::io::Errno::EXIST) => None,
                Err(e) => Some(Err(e)),
            }
        })
        .context("nie można wybrać nazwy pliku tymczasowego")?
        .map_err(io::Error::from)
        .with_context(|| {
            format!(
                "nie można utworzyć pliku tymczasowego dla {}",
                shown.display()
            )
        })?;
    let result = (|| -> Result<()> {
        let mut file = File::from(fd);
        file.write_all(content)?;
        if let Some(m) = meta {
            let cur = file.metadata()?;
            if cur.uid() != m.uid || cur.gid() != m.gid {
                std::os::unix::fs::fchown(&file, Some(m.uid), Some(m.gid)).with_context(|| {
                    format!("chown {}:{} dla {}", m.uid, m.gid, shown.display())
                })?;
            }
        }
        let mode = meta.map_or(default_mode, |m| m.mode);
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        rustix::fs::renameat(&dfd, tmp_name.as_str(), &dfd, name.as_os_str())
            .map_err(io::Error::from)
            .with_context(|| format!("nie można zapisać {}", shown.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = rustix::fs::unlinkat(&dfd, tmp_name.as_str(), AtFlags::empty());
        return result;
    }
    let _ = rustix::fs::fsync(&dfd);
    Ok(())
}

/// Blokada na czas modyfikacji – zwolniona przy zamknięciu pliku.
pub fn lock(paths: &Paths) -> Result<File> {
    let path = paths.host(LOCK_FILE);
    if let Some(parent) = path.parent() {
        ensure_dir(parent, 0o700)?;
    }
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("nie można otworzyć blokady {}", path.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(TryLockError::WouldBlock) => {
            bail!("inna instancja intencje już działa ({})", path.display())
        }
        Err(TryLockError::Error(e)) => Err(e).context("błąd blokady"),
    }
}

/// Efektywny UID procesu (właściciel `/proc/self`), bez `unsafe`.
pub fn effective_uid() -> Option<u32> {
    fs::metadata("/proc/self").ok().map(|m| m.uid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_preserves_mode_and_owner() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cfg");
        fs::write(&p, "old").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
        let meta = meta_of(&p).unwrap().unwrap();
        atomic_write(&p, b"new", Some(meta), 0o644).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(meta_of(&p).unwrap().unwrap(), meta);
        // Nie zostają pliki tymczasowe.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn atomic_write_new_file_uses_default_mode() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("n");
        atomic_write(&p, b"x", None, 0o600).unwrap();
        assert_eq!(meta_of(&p).unwrap().unwrap().mode, 0o600);
    }

    #[test]
    fn atomic_write_follows_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let link = dir.path().join("link");
        fs::write(&real, "a").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        atomic_write(&link, b"b", None, 0o644).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&real).unwrap(), "b");
    }

    /// Dowiązanie do katalogu, w którym może pisać ktoś inny (tu: 0777),
    /// nie jest celem zapisu – odmowa, plik docelowy nietknięty.
    #[test]
    fn refuses_symlink_into_untrusted_directory() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
        let real = shared.join("victim");
        fs::write(&real, "orig").unwrap();
        let link = dir.path().join("cfg");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = atomic_write(&link, b"evil", None, 0o644).unwrap_err();
        assert!(format!("{err:#}").contains("odmawiam"), "{err:#}");
        assert_eq!(fs::read_to_string(&real).unwrap(), "orig");
    }

    /// Katalog nadrzędny będący dowiązaniem nie jest śledzony (O_NOFOLLOW).
    #[test]
    fn refuses_symlinked_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("etc")).unwrap();
        assert!(atomic_write(&dir.path().join("etc/cfg"), b"x", None, 0o644).is_err());
        assert!(!elsewhere.join("cfg").exists());
    }

    /// Względne dowiązanie (jak /etc/os-release → ../usr/lib/os-release)
    /// do zaufanego katalogu działa; zostaje dowiązaniem.
    #[test]
    fn relative_symlink_into_trusted_directory_is_written() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("etc")).unwrap();
        fs::create_dir_all(dir.path().join("usr/lib")).unwrap();
        fs::write(dir.path().join("usr/lib/os-release"), "a").unwrap();
        let link = dir.path().join("etc/os-release");
        std::os::unix::fs::symlink("../usr/lib/os-release", &link).unwrap();
        atomic_write(&link, b"b", None, 0o644).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("usr/lib/os-release")).unwrap(),
            "b"
        );
        assert_eq!(fs::read_dir(dir.path().join("usr/lib")).unwrap().count(), 1);
    }

    #[test]
    fn lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let first = lock(&paths).unwrap();
        assert!(lock(&paths).is_err());
        drop(first);
        assert!(lock(&paths).is_ok());
    }
}
