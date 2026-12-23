//! Zapytania do bazy pacmana i analiza `/var/log/pacman.log`.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::paths::{PACMAN_DB, Paths};

/// Źródło informacji o zainstalowanych pakietach (podmieniane w testach).
pub trait PackageDb {
    /// Pakiet, do którego należy plik (ścieżka logiczna).
    fn owner(&self, path: &Path) -> Result<Option<String>>;
    /// Zainstalowana wersja pakietu.
    fn version(&self, pkg: &str) -> Result<Option<String>>;
    /// Architektura pakietu (`x86_64`, `any`…).
    fn arch(&self, pkg: &str) -> Result<Option<String>>;
}

/// Implementacja przez wywołanie `pacman`.
pub struct PacmanCli {
    bin: PathBuf,
    paths: Paths,
}

impl PacmanCli {
    pub fn new(bin: impl Into<PathBuf>, paths: Paths) -> Self {
        Self {
            bin: bin.into(),
            paths,
        }
    }

    fn query(&self, args: &[&OsStr]) -> Result<Option<String>> {
        let mut cmd = Command::new(&self.bin);
        cmd.env("LC_ALL", "C");
        if !self.paths.is_system_root() {
            cmd.arg("--root").arg(self.paths.root());
            cmd.arg("--dbpath").arg(self.paths.host(PACMAN_DB));
        }
        cmd.args(args);
        let out = match cmd.output() {
            Ok(o) => o,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("nie można uruchomić {}", self.bin.display()));
            }
        };
        if !out.status.success() {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()))
    }
}

impl PackageDb for PacmanCli {
    fn owner(&self, path: &Path) -> Result<Option<String>> {
        let target = if self.paths.is_system_root() {
            path.to_path_buf()
        } else {
            self.paths.host(path)
        };
        Ok(self
            .query(&["-Qoq".as_ref(), target.as_os_str()])?
            .and_then(|o| o.lines().next().map(|l| l.trim().to_string()))
            .filter(|s| !s.is_empty()))
    }

    fn version(&self, pkg: &str) -> Result<Option<String>> {
        Ok(self
            .query(&["-Q".as_ref(), pkg.as_ref()])?
            .and_then(|o| o.split_whitespace().nth(1).map(str::to_string)))
    }

    fn arch(&self, pkg: &str) -> Result<Option<String>> {
        Ok(self.query(&["-Qi".as_ref(), pkg.as_ref()])?.and_then(|o| {
            o.lines()
                .find(|l| l.starts_with("Architecture"))
                .and_then(|l| l.split_once(':'))
                .map(|(_, v)| v.trim().to_string())
        }))
    }
}

/// Wersja sprzed ostatniej aktualizacji pakietu `pkg` do wersji `current`
/// (np. `[ALPM] upgraded pacman (6.1.0-3 -> 7.0.0-1)` → `6.1.0-3`).
pub fn previous_version(log: &str, pkg: &str, current: Option<&str>) -> Option<String> {
    for line in log.lines().rev() {
        let Some(idx) = line.find("[ALPM] ") else {
            continue;
        };
        let rest = &line[idx + 7..];
        let Some(rest) = rest
            .strip_prefix("upgraded ")
            .or_else(|| rest.strip_prefix("downgraded "))
        else {
            continue;
        };
        let Some((name, versions)) = rest.split_once(' ') else {
            continue;
        };
        if name != pkg {
            continue;
        }
        let Some((old, new)) = versions
            .trim()
            .strip_prefix('(')
            .and_then(|v| v.strip_suffix(')'))
            .and_then(|v| v.split_once(" -> "))
        else {
            continue;
        };
        if current.is_none_or(|c| c == new) {
            return Some(old.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "\
[2026-01-01T10:00:00+0100] [ALPM] upgraded pacman (6.0.0-1 -> 6.1.0-1)
[2026-01-01T10:00:01+0100] [ALPM] warning: /etc/pacman.conf installed as /etc/pacman.conf.pacnew
[2026-02-01T10:00:00+0100] [ALPM] upgraded pacman-mirrorlist (1-1 -> 2-1)
[2026-03-01T10:00:00+0100] [ALPM] upgraded pacman (6.1.0-1 -> 7.0.0-1)
[2026-03-01T10:00:00+0100] [PACMAN] Running 'pacman -Syu'
";

    #[test]
    fn finds_previous_version() {
        assert_eq!(
            previous_version(LOG, "pacman", Some("7.0.0-1")).as_deref(),
            Some("6.1.0-1")
        );
        assert_eq!(
            previous_version(LOG, "pacman", None).as_deref(),
            Some("6.1.0-1")
        );
        assert_eq!(
            previous_version(LOG, "pacman", Some("6.1.0-1")).as_deref(),
            Some("6.0.0-1")
        );
        assert_eq!(
            previous_version(LOG, "pacman-mirrorlist", None).as_deref(),
            Some("1-1")
        );
        assert_eq!(previous_version(LOG, "pacman", Some("9-1")), None);
        assert_eq!(previous_version(LOG, "glibc", None), None);
    }

    #[test]
    fn missing_pacman_binary_is_not_fatal() {
        let db = PacmanCli::new("/nonexistent/pacman", Paths::new("/"));
        assert_eq!(db.owner(Path::new("/etc/x")).unwrap(), None);
    }
}
