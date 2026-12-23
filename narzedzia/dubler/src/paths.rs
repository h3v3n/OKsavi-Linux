//! Ścieżki systemowe liczone względem `--root`. Dzięki temu testy działają na
//! katalogach tymczasowych i nie dotykają prawdziwego `/` ani `/etc`.

use std::path::{Path, PathBuf};

pub const CONFIG: &str = "/etc/dubler.toml";
pub const PACMAN_CONF: &str = "/etc/pacman.conf";
pub const PACMAN_DB_LOCK: &str = "/var/lib/pacman/db.lck";
pub const STATE_DIR: &str = "/var/lib/dubler";
pub const RUN_LOCK: &str = "/var/lib/dubler/run.lock";
pub const PASSWD: &str = "/etc/passwd";
pub const HOME: &str = "/home";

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

    /// Ścieżka na dysku dla ścieżki logicznej (`/etc/x` → `<root>/etc/x`).
    pub fn host(&self, logical: impl AsRef<Path>) -> PathBuf {
        under(&self.root, logical.as_ref())
    }
}

/// `base` + ścieżka logiczna (absolutna lub względna) bez gubienia `base`.
pub fn under(base: &Path, logical: &Path) -> PathBuf {
    base.join(logical.strip_prefix("/").unwrap_or(logical))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_paths() {
        let p = Paths::new("/tmp/r");
        assert_eq!(
            p.host("/etc/dubler.toml"),
            PathBuf::from("/tmp/r/etc/dubler.toml")
        );
        assert_eq!(p.host("var/x"), PathBuf::from("/tmp/r/var/x"));
        assert!(Paths::new("/").is_system_root());
        assert!(!p.is_system_root());
    }
}
