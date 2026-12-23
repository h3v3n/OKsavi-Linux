//! Nazwy i wersje paczek: zgadywanie z katalogu roboczego procesu
//! (`~/src/foo-1.2` → `foo` `1.2`) oraz walidacja według reguł Arch Linuxa.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::paths::Paths;
use crate::state::Origin;

/// Katalogi budowania, z których bierzemy nazwę katalogu nadrzędnego.
const BUILD_DIRS: &[&str] = &[
    "build", "_build", "builddir", "out", "target", "src", "bin", "release",
];

/// Nazwa paczki: `[a-z0-9@._+-]`, nie zaczyna się od `-` ani `.`.
pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 255 {
        bail!("nazwa paczki musi mieć od 1 do 255 znaków");
    }
    if name.starts_with(['-', '.']) {
        bail!("nazwa paczki nie może zaczynać się od `-` ani `.`");
    }
    if let Some(c) = name
        .chars()
        .find(|c| !matches!(c, 'a'..='z' | '0'..='9' | '@' | '.' | '_' | '+' | '-'))
    {
        bail!("niedozwolony znak `{c}` w nazwie paczki (dozwolone: a-z 0-9 @ . _ + -)");
    }
    Ok(())
}

pub fn sanitize_name(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.to_lowercase().chars() {
        let c = if matches!(c, 'a'..='z' | '0'..='9' | '@' | '.' | '_' | '+') {
            c
        } else {
            '-'
        };
        if !(c == '-' && out.ends_with('-')) {
            out.push(c);
        }
    }
    let out = out
        .trim_start_matches(['-', '.'])
        .trim_end_matches('-')
        .to_string();
    if out.is_empty() {
        "nieznana".into()
    } else {
        out
    }
}

/// pkgver: litery, cyfry, `.`, `_`, `+` (bez `-` i `:`).
pub fn sanitize_version(raw: &str) -> String {
    let v: String = raw
        .trim_start_matches(['v', 'V'])
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+') {
                c
            } else {
                '.'
            }
        })
        .collect();
    let v = v.trim_matches('.').to_string();
    if v.is_empty() { "0".into() } else { v }
}

/// Wersja pełna `pkgver-pkgrel`. Podanie `1.2` daje `1.2-1`.
pub fn full_version(raw: &str) -> Result<String> {
    let (ver, rel) = match raw.rsplit_once('-') {
        Some((v, r)) => (v, r),
        None => (raw, "1"),
    };
    if ver.is_empty()
        || ver
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+')))
    {
        bail!("niepoprawna wersja `{raw}` (dozwolone: litery, cyfry, . _ +)");
    }
    if rel.is_empty()
        || rel
            .split('.')
            .any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()))
    {
        bail!("niepoprawny pkgrel `{rel}` w wersji `{raw}`");
    }
    Ok(format!("{ver}-{rel}"))
}

/// `foo-bar-1.2.3` → (`foo-bar`, Some(`1.2.3`)).
fn split_version(base: &str) -> (&str, Option<&str>) {
    for (i, c) in base.char_indices().rev() {
        if matches!(c, '-' | '_') {
            let rest = &base[i + 1..];
            let digits = rest.trim_start_matches(['v', 'V']);
            if digits.starts_with(|d: char| d.is_ascii_digit()) && i > 0 {
                return (&base[..i], Some(rest));
            }
        }
    }
    (base, None)
}

/// Nazwa i wersja z metadanych pip (`*.dist-info/METADATA`), jeśli kandydat je zawiera.
/// Przy kilku pakietach wygrywają te, o które proszono wprost (plik `REQUESTED`), a wśród nich
/// ten z największą liczbą plików modułu; zależności nie nadają nazwy.
pub fn from_pip(paths: &Paths, files: &[PathBuf]) -> Option<(String, String)> {
    let mut best: Option<(bool, usize, String, String)> = None;
    for meta in files {
        let Some(info) = meta.parent().filter(|d| {
            meta.file_name() == Some("METADATA".as_ref())
                && d.extension() == Some("dist-info".as_ref())
        }) else {
            continue;
        };
        let Some((name, version)) = read_metadata(&paths.host(meta)) else {
            continue;
        };
        let requested = files.contains(&info.join("REQUESTED"));
        // RECORD wymienia wszystkie pliki pakietu.
        let size =
            fs::read_to_string(paths.host(info.join("RECORD"))).map_or(0, |r| r.lines().count());
        if best
            .as_ref()
            .is_none_or(|(r, s, ..)| (requested, size) > (*r, *s))
        {
            best = Some((requested, size, name, version));
        }
    }
    best.map(|(_, _, name, version)| (sanitize_name(&name), sanitize_version(&version)))
}

/// Pola `Name` i `Version` z nagłówka METADATA (do pierwszej pustej linii).
fn read_metadata(path: &Path) -> Option<(String, String)> {
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let field = |key: &str| {
        text.lines()
            .take_while(|l| !l.is_empty())
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    Some((field("Name")?, field("Version")?))
}

/// Zgadnięta (nazwa, wersja) dla kandydata. `today` = `YYYYMMDD`.
pub fn guess(origin: &Origin, today: &str) -> (String, String) {
    let from_cwd = origin.cwd.as_deref().and_then(|cwd| {
        let name = cwd.file_name()?.to_str()?;
        let name = if BUILD_DIRS.contains(&name) {
            cwd.parent()?.file_name()?.to_str()?
        } else {
            name
        };
        let generic =
            cwd == Path::new("/") || cwd.starts_with("/root") && cwd.components().count() <= 2;
        (!generic && cwd.parent() != Some(Path::new("/home"))).then_some(name)
    });
    let base = from_cwd.unwrap_or(&origin.comm);
    let (name, version) = split_version(base);
    (
        sanitize_name(name),
        version.map_or_else(|| today.to_string(), sanitize_version),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(cwd: Option<&str>, comm: &str) -> Origin {
        Origin {
            comm: comm.into(),
            cmdline: comm.into(),
            cwd: cwd.map(PathBuf::from),
            pid: 1,
        }
    }

    #[test]
    fn guesses_from_cwd() {
        let g = |cwd: Option<&str>, comm| guess(&origin(cwd, comm), "20261220");
        assert_eq!(
            g(Some("/home/u/src/foo-1.2.3"), "make"),
            ("foo".into(), "1.2.3".into())
        );
        assert_eq!(
            g(Some("/home/u/src/Cool_App-v2.0/build"), "ninja"),
            ("cool_app".into(), "2.0".into())
        );
        assert_eq!(
            g(Some("/home/u/src/neovim"), "make"),
            ("neovim".into(), "20261220".into())
        );
        assert_eq!(
            g(Some("/home/u"), "install.sh"),
            ("install.sh".into(), "20261220".into())
        );
        assert_eq!(g(Some("/"), "cp"), ("cp".into(), "20261220".into()));
        assert_eq!(g(None, "My Tool"), ("my-tool".into(), "20261220".into()));
        assert_eq!(
            g(Some("/home/u/src/foo-bar-10"), "make"),
            ("foo-bar".into(), "10".into())
        );
    }

    #[test]
    fn validates_and_sanitizes() {
        assert!(validate_name("adopcja-foo").is_ok());
        assert!(validate_name("foo@bar.x+y_z").is_ok());
        assert!(validate_name("Foo").is_err());
        assert!(validate_name("-foo").is_err());
        assert!(validate_name("").is_err());
        assert!(validate_name("foo bar").is_err());
        assert_eq!(sanitize_name("  Hello World!! "), "hello-world");
        assert_eq!(sanitize_name("..."), "nieznana");
        assert_eq!(sanitize_version("v1.2-rc1"), "1.2.rc1");
        assert_eq!(full_version("1.2").unwrap(), "1.2-1");
        assert_eq!(full_version("1.2-3").unwrap(), "1.2-3");
        assert_eq!(full_version("1.2-3.1").unwrap(), "1.2-3.1");
        assert!(full_version("1:2").is_err());
        assert!(full_version("1.2-x").is_err());
        assert!(full_version("-1").is_err());
    }

    #[test]
    fn name_and_version_from_pip_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let site = "/usr/lib/python3.14/site-packages";
        let mut files = Vec::new();
        let mut put = |rel: &str, text: &str| {
            let logical = PathBuf::from(format!("{site}/{rel}"));
            let host = paths.host(&logical);
            fs::create_dir_all(host.parent().unwrap()).unwrap();
            fs::write(host, text).unwrap();
            files.push(logical);
        };
        // Zależność: więcej plików, ale bez REQUESTED.
        put(
            "dep-9.dist-info/METADATA",
            "Metadata-Version: 2.1\nName: dep\nVersion: 9\n",
        );
        put("dep-9.dist-info/RECORD", "a\nb\nc\nd\n");
        put(
            "Py_Figlet-1.0.post1.dist-info/METADATA",
            "Metadata-Version: 2.1\nName: Py_Figlet\nVersion: 1.0.post1\n\nName: opis\n",
        );
        put("Py_Figlet-1.0.post1.dist-info/RECORD", "a\n");
        put("Py_Figlet-1.0.post1.dist-info/REQUESTED", "");
        assert_eq!(
            from_pip(&paths, &files),
            Some(("py_figlet".into(), "1.0.post1".into()))
        );
        assert_eq!(from_pip(&paths, &["/usr/local/bin/x".into()]), None);
        // Uszkodzone metadane nie dają nazwy.
        fs::write(
            paths.host(format!("{site}/dep-9.dist-info/METADATA")),
            "śmieci",
        )
        .unwrap();
        assert_eq!(from_pip(&paths, &files[..1]), None);
    }
}
