//! Ścieżki systemowe. Wszystko jest liczone względem `--root`, dzięki czemu
//! testy działają na katalogach tymczasowych i nigdy nie dotykają `/etc`.

use std::path::{Path, PathBuf};

pub const ETC: &str = "/etc";
pub const INTENTS_DIR: &str = "/etc/oksavi/intents";
pub const STATE_DIR: &str = "/var/lib/oksavi";
pub const BACKUP_DIR: &str = "/var/lib/oksavi/backups";
pub const BASE_STORE_DIR: &str = "/var/lib/oksavi/base";
pub const LOCK_FILE: &str = "/var/lib/oksavi/intencje.lock";
/// Pozycja w pacman.log, do której zdarzenia są już przetworzone.
pub const LOG_STATE: &str = "/var/lib/oksavi/pacman-log.json";
pub const PACMAN_LOG: &str = "/var/log/pacman.log";
pub const PACMAN_CONF: &str = "/etc/pacman.conf";
pub const PACMAN_DB: &str = "/var/lib/pacman";
pub const DEFAULT_PKG_CACHE: &str = "/var/cache/pacman/pkg";
pub const DOWNLOAD_DIR: &str = "/var/cache/oksavi/pkg";
pub const HOOK_FILE: &str = "/etc/pacman.d/hooks/90-oksavi-intencje.hook";
pub const DEFAULT_ARCHIVE_URL: &str = "https://archive.archlinux.org/packages";

/// Odwzorowanie ścieżek logicznych (`/etc/pacman.conf`) na ścieżki na dysku
/// (`<root>/etc/pacman.conf`).
#[derive(Debug, Clone)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_system_root(&self) -> bool {
        self.root == Path::new("/")
    }

    /// Ścieżka na dysku dla ścieżki logicznej.
    pub fn host(&self, logical: impl AsRef<Path>) -> PathBuf {
        let logical = logical.as_ref();
        self.root.join(logical.strip_prefix("/").unwrap_or(logical))
    }

    /// Ścieżka logiczna dla ścieżki na dysku (o ile leży w `root`).
    pub fn logical(&self, host: &Path) -> Option<PathBuf> {
        host.strip_prefix(&self.root)
            .ok()
            .map(|rel| Path::new("/").join(rel))
    }
}

/// Ścieżka względna (bez wiodącego `/`) – do budowania ścieżek w magazynach.
pub fn relative(logical: &Path) -> &Path {
    logical.strip_prefix("/").unwrap_or(logical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_between_logical_and_host() {
        let p = Paths::new("/tmp/root");
        assert_eq!(
            p.host("/etc/pacman.conf"),
            PathBuf::from("/tmp/root/etc/pacman.conf")
        );
        assert_eq!(
            p.logical(Path::new("/tmp/root/etc/pacman.conf")),
            Some(PathBuf::from("/etc/pacman.conf"))
        );
        assert!(p.logical(Path::new("/etc/x")).is_none());
        assert!(Paths::new("/").is_system_root());
        assert_eq!(Paths::new("/").host("/etc/x"), PathBuf::from("/etc/x"));
    }
}
