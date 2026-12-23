//! Odtwarzanie wersji bazowej pliku (stary plik domyślny, z którego
//! użytkownik zaczynał edycję).
//!
//! Kolejność źródeł:
//! 1. paczka poprzedniej wersji w cache'u pacmana (dokładna baza),
//! 2. magazyn baz `/var/lib/oksavi/base` (`.pacnew` z poprzedniego scalenia),
//! 3. Arch Linux Archive (pobranie i weryfikacja podpisu).

pub mod archive;
pub mod pacman;
pub mod pkgfile;
pub mod store;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::formats::{self, Format};
use crate::paths::{self, DEFAULT_PKG_CACHE, DOWNLOAD_DIR, PACMAN_CONF, PACMAN_LOG, Paths};

pub use archive::Archive;
pub use pacman::PackageDb;

#[derive(Debug, Clone)]
pub struct BaseFound {
    pub content: String,
    /// Opis źródła do komunikatów.
    pub source: String,
}

pub struct BaseResolver<'a> {
    pub paths: &'a Paths,
    pub db: &'a dyn PackageDb,
    pub archive: Option<&'a Archive>,
}

/// Katalogi cache'u pakietów (`CacheDir` z pacman.conf) jako ścieżki na dysku.
pub fn cache_dirs(paths: &Paths) -> Vec<PathBuf> {
    let mut dirs: Vec<String> = Vec::new();
    if let Ok(text) = fs::read_to_string(paths.host(PACMAN_CONF))
        && let Ok(doc) = formats::parse(Format::Ini, &text)
        && let Some(v) = doc
            .entries()
            .get(&vec!["options".to_string(), "CacheDir".to_string()])
    {
        dirs.extend(
            v.norm
                .iter()
                .flat_map(|n| n.split_whitespace().map(str::to_string)),
        );
    }
    if dirs.is_empty() {
        dirs.push(DEFAULT_PKG_CACHE.into());
    }
    dirs.push(DOWNLOAD_DIR.into());
    dirs.iter().map(|d| paths.host(d)).collect()
}

impl BaseResolver<'_> {
    pub fn resolve(
        &self,
        target: &Path,
        note: &mut dyn FnMut(String),
    ) -> Result<Option<BaseFound>> {
        let inner = paths::relative(target).to_string_lossy().into_owned();
        let mut previous: Option<(String, String)> = None;

        match self.db.owner(target)? {
            Some(pkg) => {
                let current = self.db.version(&pkg)?;
                let log = fs::read_to_string(self.paths.host(PACMAN_LOG)).unwrap_or_default();
                match pacman::previous_version(&log, &pkg, current.as_deref()) {
                    Some(old) => {
                        for dir in cache_dirs(self.paths) {
                            let Some(file) = pkgfile::find_cached(&dir, &pkg, &old) else {
                                continue;
                            };
                            match pkgfile::extract_text(&file, &inner) {
                                Ok(Some(content)) => {
                                    return Ok(Some(BaseFound {
                                        content,
                                        source: format!("cache: {}", file.display()),
                                    }));
                                }
                                Ok(None) => note(format!("{} nie zawiera {inner}", file.display())),
                                Err(e) => note(format!("{e:#}")),
                            }
                        }
                        previous = Some((pkg, old));
                    }
                    None => note(format!("brak wpisu o aktualizacji {pkg} w pacman.log")),
                }
            }
            None => note(format!(
                "nie ustalono pakietu właściciela {}",
                target.display()
            )),
        }

        if let Some(content) = store::get(self.paths, target)? {
            return Ok(Some(BaseFound {
                content,
                source: "magazyn baz intencje".into(),
            }));
        }

        if let (Some((pkg, old)), Some(archive)) = (&previous, self.archive) {
            let arch = self.db.arch(pkg)?;
            match archive.fetch_package(pkg, old, arch.as_deref()) {
                Ok(file) => match pkgfile::extract_text(&file, &inner) {
                    Ok(Some(content)) => {
                        return Ok(Some(BaseFound {
                            content,
                            source: format!("Arch Linux Archive: {pkg}-{old}"),
                        }));
                    }
                    Ok(None) => note(format!("{pkg}-{old} z archiwum nie zawiera {inner}")),
                    Err(e) => note(format!("{e:#}")),
                },
                Err(e) => note(format!("{e:#}")),
            }
        }
        Ok(None)
    }
}
