//! Magazyn baz: po każdym scaleniu `.pacnew` zostaje zapamiętany jako baza
//! na przyszłość. Dzięki temu kolejne aktualizacje nie potrzebują ani
//! starej paczki w cache'u, ani dostępu do sieci.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::paths::{self, BASE_STORE_DIR, Paths};

/// Ścieżka logiczna bazy dla pliku `target`.
pub fn logical(target: &Path) -> PathBuf {
    Path::new(BASE_STORE_DIR).join(paths::relative(target))
}

pub fn get(paths: &Paths, target: &Path) -> Result<Option<String>> {
    let p = paths.host(logical(target));
    match fs::read_to_string(&p) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("nie można odczytać {}", p.display())),
    }
}
