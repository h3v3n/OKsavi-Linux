//! Ścieżki systemowe liczone względem `--root` – testy działają na
//! katalogach tymczasowych i nigdy nie dotykają `/usr` ani `/var/lib/pacman`.

use std::path::{Path, PathBuf};

pub const CONFIG: &str = "/etc/adopcja.toml";
pub const STATE_DIR: &str = "/var/lib/adopcja";
pub const PENDING: &str = "/var/lib/adopcja/pending.json";
pub const ADOPTED: &str = "/var/lib/adopcja/adopted.json";
pub const STATE_LOCK: &str = "/var/lib/adopcja/state.lock";
pub const PACKAGES_DIR: &str = "/var/lib/adopcja/packages";
pub const PACMAN_DB: &str = "/var/lib/pacman";
pub const PACMAN_DB_LOCK: &str = "/var/lib/pacman/db.lck";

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

    /// Ścieżka na dysku dla ścieżki logicznej (`/usr/bin/x` → `<root>/usr/bin/x`).
    pub fn host(&self, logical: impl AsRef<Path>) -> PathBuf {
        let logical = logical.as_ref();
        self.root.join(logical.strip_prefix("/").unwrap_or(logical))
    }

    /// Ścieżka logiczna dla ścieżki na dysku, o ile leży w `root`.
    pub fn logical(&self, host: &Path) -> Option<PathBuf> {
        host.strip_prefix(&self.root)
            .ok()
            .map(|rel| Path::new("/").join(rel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_paths() {
        let p = Paths::new("/tmp/r");
        assert_eq!(p.host("/usr/bin/x"), PathBuf::from("/tmp/r/usr/bin/x"));
        assert_eq!(
            p.logical(Path::new("/tmp/r/usr/bin/x")),
            Some(PathBuf::from("/usr/bin/x"))
        );
        assert_eq!(p.logical(Path::new("/etc")), None);
        assert!(Paths::new("/").is_system_root());
    }
}
