//! Pobieranie starych wersji paczek z Arch Linux Archive
//! (`https://archive.archlinux.org/packages/<litera>/<nazwa>/<plik>`),
//! z weryfikacją podpisu przez `pacman-key` przed użyciem pliku.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::fsutil;

pub trait Fetcher {
    fn fetch(&self, url: &str, dest: &Path) -> Result<()>;
}

/// Pobieranie przez `curl` (zależność `pacman`, więc zawsze obecny).
pub struct Curl;

impl Fetcher for Curl {
    fn fetch(&self, url: &str, dest: &Path) -> Result<()> {
        let status = Command::new("curl")
            .args(["--fail", "--location", "--silent", "--show-error"])
            .args([
                "--proto-redir",
                "=https",
                "--retry",
                "2",
                "--connect-timeout",
                "20",
            ])
            .arg("--output")
            .arg(dest)
            .arg(url)
            .status()
            .context("nie można uruchomić curl")?;
        if !status.success() {
            bail!("curl: {status}");
        }
        Ok(())
    }
}

pub trait Verifier {
    fn verify(&self, file: &Path, sig: &Path) -> Result<()>;
}

/// Weryfikacja podpisu kluczami z keyringu pacmana.
pub struct PacmanKey;

impl Verifier for PacmanKey {
    fn verify(&self, file: &Path, sig: &Path) -> Result<()> {
        let out = Command::new("pacman-key")
            .arg("--verify")
            .arg(sig)
            .arg(file)
            .output()
            .context("nie można uruchomić pacman-key")?;
        if !out.status.success() {
            bail!(
                "weryfikacja podpisu nie powiodła się: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    }
}

pub struct Archive {
    pub base_url: String,
    /// Katalog na pobrane paczki (ścieżka na dysku).
    pub dir: PathBuf,
    pub fetcher: Box<dyn Fetcher>,
    /// `None` = bez weryfikacji podpisu (`--no-verify`).
    pub verifier: Option<Box<dyn Verifier>>,
}

impl Archive {
    pub fn url_for(&self, file: &str, pkg: &str) -> String {
        let first = pkg.chars().next().unwrap_or('_');
        format!(
            "{}/{first}/{pkg}/{}",
            self.base_url.trim_end_matches('/'),
            file.replace(':', "%3A")
        )
    }

    /// Pobiera `pkg-version` (próbując kolejnych architektur i rozszerzeń)
    /// i zwraca ścieżkę do zweryfikowanego pliku.
    pub fn fetch_package(&self, pkg: &str, version: &str, arch: Option<&str>) -> Result<PathBuf> {
        fsutil::ensure_dir(&self.dir, 0o755)?;
        let mut arches: Vec<&str> = arch.into_iter().collect();
        for a in ["x86_64", "any"] {
            if !arches.contains(&a) {
                arches.push(a);
            }
        }
        let mut errors = Vec::new();
        for a in arches {
            for ext in [".pkg.tar.zst", ".pkg.tar.xz"] {
                let file = format!("{pkg}-{version}-{a}{ext}");
                let dest = self.dir.join(&file);
                if dest.is_file() {
                    return Ok(dest);
                }
                let url = self.url_for(&file, pkg);
                match self.download(&url, &dest) {
                    Ok(()) => return Ok(dest),
                    Err(e) => errors.push(format!("{url}: {e:#}")),
                }
            }
        }
        bail!(
            "nie znaleziono {pkg}-{version} w archiwum:\n    {}",
            errors.join("\n    ")
        )
    }

    /// Pobranie do plików `.part`, weryfikacja i dopiero potem `rename`,
    /// więc w katalogu nigdy nie leży niezweryfikowana paczka.
    fn download(&self, url: &str, dest: &Path) -> Result<()> {
        let part = dest.with_extension("part");
        let sig_part = dest.with_extension("sig.part");
        let cleanup = || {
            let _ = fs::remove_file(&part);
            let _ = fs::remove_file(&sig_part);
        };
        let result = (|| {
            self.fetcher.fetch(url, &part)?;
            if let Some(v) = &self.verifier {
                self.fetcher.fetch(&format!("{url}.sig"), &sig_part)?;
                v.verify(&part, &sig_part)?;
                fs::rename(&sig_part, format!("{}.sig", dest.display()))?;
            }
            fs::rename(&part, dest)?;
            Ok(())
        })();
        if result.is_err() {
            cleanup();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct FakeFetcher {
        files: Vec<(String, Vec<u8>)>,
        calls: RefCell<Vec<String>>,
    }

    impl Fetcher for FakeFetcher {
        fn fetch(&self, url: &str, dest: &Path) -> Result<()> {
            self.calls.borrow_mut().push(url.to_string());
            match self.files.iter().find(|(u, _)| u == url) {
                Some((_, data)) => Ok(fs::write(dest, data)?),
                None => bail!("404"),
            }
        }
    }

    struct Reject;
    impl Verifier for Reject {
        fn verify(&self, _: &Path, _: &Path) -> Result<()> {
            bail!("zły podpis")
        }
    }

    fn archive(
        dir: &Path,
        files: Vec<(String, Vec<u8>)>,
        verifier: Option<Box<dyn Verifier>>,
    ) -> Archive {
        Archive {
            base_url: "https://ala.test/packages/".into(),
            dir: dir.to_path_buf(),
            fetcher: Box::new(FakeFetcher {
                files,
                calls: RefCell::new(vec![]),
            }),
            verifier,
        }
    }

    #[test]
    fn builds_ala_urls() {
        let dir = tempfile::tempdir().unwrap();
        let a = archive(dir.path(), vec![], None);
        assert_eq!(
            a.url_for("vim-1:9.0-1-x86_64.pkg.tar.zst", "vim"),
            "https://ala.test/packages/v/vim/vim-1%3A9.0-1-x86_64.pkg.tar.zst"
        );
    }

    #[test]
    fn falls_back_to_any_arch() {
        let dir = tempfile::tempdir().unwrap();
        let url = "https://ala.test/packages/f/foo/foo-1-1-any.pkg.tar.zst".to_string();
        let a = archive(dir.path(), vec![(url, b"pkg".to_vec())], None);
        let p = a.fetch_package("foo", "1-1", Some("x86_64")).unwrap();
        assert!(p.ends_with("foo-1-1-any.pkg.tar.zst"));
        assert_eq!(fs::read(&p).unwrap(), b"pkg");
    }

    #[test]
    fn bad_signature_leaves_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let url = "https://ala.test/packages/f/foo/foo-1-1-x86_64.pkg.tar.zst".to_string();
        let files = vec![
            (url.clone(), b"pkg".to_vec()),
            (format!("{url}.sig"), b"sig".to_vec()),
        ];
        let a = archive(dir.path(), files, Some(Box::new(Reject)));
        let err = a.fetch_package("foo", "1-1", None).unwrap_err();
        assert!(format!("{err:#}").contains("zły podpis"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
