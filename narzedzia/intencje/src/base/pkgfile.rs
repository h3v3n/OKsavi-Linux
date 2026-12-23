//! Wyszukiwanie paczek w cache'u i strumieniowe wyciąganie pojedynczego
//! pliku z `.pkg.tar.zst` (lub starszych `.pkg.tar.xz`).

use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

/// Górny limit rozmiaru wyciąganego pliku konfiguracyjnego.
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// Plik `nazwa-wersja-arch.pkg.tar.*` w katalogu `dir`.
pub fn find_cached(dir: &Path, pkg: &str, version: &str) -> Option<PathBuf> {
    let prefix = format!("{pkg}-{version}-");
    let mut hits: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix(&prefix)?;
            if name.ends_with(".sig") || name.ends_with(".part") {
                return None;
            }
            let arch = &rest[..rest.find(".pkg.tar")?];
            (!arch.is_empty() && !arch.contains('-')).then(|| e.path())
        })
        .collect();
    hits.sort();
    hits.into_iter().next()
}

fn decoder(path: &Path) -> Result<Box<dyn Read>> {
    let file =
        File::open(path).with_context(|| format!("nie można otworzyć {}", path.display()))?;
    let reader = BufReader::new(file);
    let name = path.to_string_lossy();
    if name.ends_with(".zst") {
        let dec = ruzstd::decoding::StreamingDecoder::new(reader)
            .map_err(|e| anyhow!("błąd zstd w {}: {e}", path.display()))?;
        Ok(Box::new(dec))
    } else if name.ends_with(".xz") {
        // lzma-rs nie ma dekodera strumieniowego; paczki .xz są historyczne.
        let mut out = Vec::new();
        let mut r = reader;
        lzma_rs::xz_decompress(&mut r, &mut out)
            .map_err(|e| anyhow!("błąd xz w {}: {e}", path.display()))?;
        Ok(Box::new(Cursor::new(out)))
    } else if name.ends_with(".tar") {
        Ok(Box::new(reader))
    } else {
        bail!("nieobsługiwany format paczki: {}", path.display())
    }
}

/// Wyciąga `inner` (ścieżka w paczce, np. `etc/pacman.conf`) jako tekst.
/// Archiwum jest czytane strumieniowo i przerywane po znalezieniu pliku.
pub fn extract_text(pkg: &Path, inner: &str) -> Result<Option<String>> {
    let mut archive = tar::Archive::new(decoder(pkg)?);
    let wanted = Path::new(inner.trim_start_matches('/'));
    for entry in archive.entries().context("uszkodzone archiwum tar")? {
        let entry = entry.context("uszkodzony wpis tar")?;
        let path = entry.path()?.into_owned();
        if path.strip_prefix("./").unwrap_or(&path) != wanted {
            continue;
        }
        let mut buf = Vec::new();
        entry.take(MAX_FILE).read_to_end(&mut buf)?;
        let text = String::from_utf8(buf)
            .map_err(|_| anyhow!("{inner} w {} nie jest tekstem UTF-8", pkg.display()))?;
        return Ok(Some(text));
    }
    Ok(None)
}

/// Pomocnik testowy: buduje `.pkg.tar.zst` z podanych plików.
#[doc(hidden)]
pub fn build_test_package(dest: &Path, files: &[(&str, &str)]) -> Result<()> {
    let mut tar = tar::Builder::new(Vec::new());
    for (name, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, name, content.as_bytes())?;
    }
    let data = tar.into_inner()?;
    let compressed =
        ruzstd::encoding::compress_to_vec(&data[..], ruzstd::encoding::CompressionLevel::Fastest);
    fs::write(dest, compressed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_package_in_cache() {
        let dir = tempfile::tempdir().unwrap();
        for f in [
            "pacman-7.0.0-1-x86_64.pkg.tar.zst",
            "pacman-7.0.0-1-x86_64.pkg.tar.zst.sig",
            "pacman-6.1.0-1-x86_64.pkg.tar.zst",
            "pacman-contrib-1.0-1-x86_64.pkg.tar.zst",
        ] {
            fs::write(dir.path().join(f), "").unwrap();
        }
        let hit = find_cached(dir.path(), "pacman", "6.1.0-1").unwrap();
        assert!(hit.ends_with("pacman-6.1.0-1-x86_64.pkg.tar.zst"));
        assert!(find_cached(dir.path(), "pacman", "5-1").is_none());
        assert!(find_cached(dir.path(), "pacman-contrib", "1.0-1").is_some());
    }

    #[test]
    fn extracts_file_from_zst_package() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("p-1-1-any.pkg.tar.zst");
        build_test_package(
            &pkg,
            &[(".PKGINFO", "pkgname = p\n"), ("etc/p.conf", "a = 1\n")],
        )
        .unwrap();
        assert_eq!(
            extract_text(&pkg, "etc/p.conf").unwrap().as_deref(),
            Some("a = 1\n")
        );
        assert_eq!(
            extract_text(&pkg, "/etc/p.conf").unwrap().as_deref(),
            Some("a = 1\n")
        );
        assert_eq!(extract_text(&pkg, "etc/missing").unwrap(), None);
    }

    #[test]
    fn corrupt_package_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("bad-1-1-any.pkg.tar.zst");
        fs::write(&pkg, b"not zstd").unwrap();
        assert!(extract_text(&pkg, "etc/x").is_err());
    }
}
