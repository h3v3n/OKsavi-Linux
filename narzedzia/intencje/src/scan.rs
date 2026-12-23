//! Wykrywanie plików `.pacnew` i `.pacsave`: z `pacman.log` (od ostatnio
//! przetworzonej pozycji), a przeszukiwanie `/etc` tylko awaryjnie.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::fsutil;
use crate::paths::{ETC, INTENTS_DIR, LOG_STATE, PACMAN_LOG, Paths};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pacnew,
    Pacsave,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Ścieżka logiczna pliku `.pacnew`/`.pacsave`.
    pub path: PathBuf,
    pub kind: Kind,
}

impl Found {
    /// Plik konfiguracyjny, którego dotyczy znalezisko.
    pub fn target(&self) -> PathBuf {
        strip_suffix(&self.path)
    }
}

pub fn strip_suffix(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    let s = s
        .strip_suffix(".pacnew")
        .or_else(|| s.strip_suffix(".pacsave"))
        .unwrap_or(&s);
    // `.pacsave.1`, `.pacsave.2`… – kolejne kopie pacmana.
    PathBuf::from(match s.find(".pacsave.") {
        Some(i) => &s[..i],
        None => s,
    })
}

fn classify(name: &str) -> Option<Kind> {
    if name.ends_with(".pacnew") {
        Some(Kind::Pacnew)
    } else if name.ends_with(".pacsave")
        || name
            .rsplit_once(".pacsave.")
            .is_some_and(|(_, n)| n.chars().all(|c| c.is_ascii_digit()))
    {
        Some(Kind::Pacsave)
    } else {
        None
    }
}

/// Przeszukuje `<root>/etc` (bez podążania za dowiązaniami, z pominięciem
/// niedostępnych katalogów i magazynu intencji).
pub fn scan(paths: &Paths) -> Vec<Found> {
    let etc = paths.host(ETC);
    let skip = paths.host(INTENTS_DIR);
    let mut out: Vec<Found> = WalkDir::new(&etc)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && !e.path().starts_with(&skip))
        .filter_map(|e| {
            let kind = classify(&e.file_name().to_string_lossy())?;
            Some(Found {
                path: paths.logical(e.path())?,
                kind,
            })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Wynik wykrywania.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub found: Vec<Found>,
    /// `true` – z pacman.log; `false` – awaryjne przeszukanie /etc.
    pub from_log: bool,
}

/// Stan czytania pacman.log między uruchomieniami.
#[derive(Debug, Default, Serialize, Deserialize)]
struct LogState {
    /// Bajt, do którego log jest przetworzony (zawsze koniec pełnej linii).
    offset: u64,
    /// i-węzeł logu – inny oznacza rotację.
    inode: u64,
    /// Znalezione wcześniej i jeszcze nierozstrzygnięte pliki.
    known: Vec<PathBuf>,
}

/// Ścieżka `.pacnew`/`.pacsave` z linii pacman.log:
/// `warning: /etc/x installed as /etc/x.pacnew` / `warning: /etc/x saved as /etc/x.pacsave`.
fn path_from_log_line(line: &str) -> Option<&str> {
    let rest = line.split_once(" warning: ")?.1;
    let p = rest
        .split_once(" installed as ")
        .or_else(|| rest.split_once(" saved as "))?
        .1
        .trim();
    classify(p).map(|_| p)
}

/// Nowe pełne linie logu od `start`; zwraca ścieżki i nową pozycję.
fn read_log_since(file: &mut File, start: u64) -> Result<(Vec<String>, u64)> {
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    // Niedokończona ostatnia linia (pacman właśnie pisze) – przeczytamy ją następnym razem.
    let complete = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let text = String::from_utf8_lossy(&buf[..complete]);
    let found = text
        .lines()
        .filter_map(path_from_log_line)
        .map(str::to_string)
        .collect();
    Ok((found, start + complete as u64))
}

/// Wykrywa pliki `.pacnew`/`.pacsave`. Źródłem jest `pacman.log` od ostatnio
/// przetworzonej pozycji (plus wcześniej znalezione, nierozstrzygnięte pliki).
/// Przeszukanie `/etc` jest tylko awaryjne: bez logu albo przy pierwszym
/// uruchomieniu (brak zapisanej pozycji). Z `save` zapisuje nowy stan.
pub fn detect(paths: &Paths, save: bool) -> Result<Detection> {
    let log_path = paths.host(PACMAN_LOG);
    let Ok(mut log) = File::open(&log_path) else {
        return Ok(Detection {
            found: scan(paths),
            from_log: false,
        });
    };
    let md = log.metadata()?;
    let state: Option<LogState> = fs::read(paths.host(LOG_STATE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let (found, from_log, offset) = match state {
        None => {
            // Pierwsze uruchomienie: pliki sprzed instalacji narzędzia są tylko w /etc.
            (scan(paths), false, md.len())
        }
        Some(st) => {
            let start = if st.inode == md.ino() && st.offset <= md.len() {
                st.offset
            } else {
                0
            };
            let (logged, offset) = read_log_since(&mut log, start)
                .with_context(|| format!("odczyt {}", log_path.display()))?;
            let skip = Path::new(INTENTS_DIR);
            let candidates: BTreeSet<PathBuf> = st
                .known
                .into_iter()
                .chain(logged.into_iter().map(|p| {
                    let p = PathBuf::from(p);
                    // pacman z --root zapisuje ścieżki z prefiksem katalogu głównego.
                    if paths.is_system_root() {
                        p
                    } else {
                        paths.logical(&p).unwrap_or(p)
                    }
                }))
                .filter(|p| p.is_absolute() && !p.starts_with(skip))
                .collect();
            let found = candidates
                .into_iter()
                .filter(|p| paths.host(p).is_file())
                .filter_map(|p| {
                    let kind = classify(&p.file_name()?.to_string_lossy())?;
                    Some(Found { path: p, kind })
                })
                .collect();
            (found, true, offset)
        }
    };
    if save {
        let state = LogState {
            offset,
            inode: md.ino(),
            known: found.iter().map(|f: &Found| f.path.clone()).collect(),
        };
        let out = paths.host(LOG_STATE);
        if let Some(dir) = out.parent() {
            fsutil::ensure_dir(dir, 0o755)?;
        }
        fsutil::atomic_write(&out, &serde_json::to_vec_pretty(&state)?, None, 0o644)?;
    }
    Ok(Detection { found, from_log })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn names(d: &Detection) -> Vec<String> {
        d.found
            .iter()
            .map(|f| f.path.to_string_lossy().into_owned())
            .collect()
    }

    fn put(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "").unwrap();
    }

    fn log_line(root: &Path, line: &str) {
        let p = root.join("var/log/pacman.log");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .unwrap();
        writeln!(f, "[2026-12-20T10:00:00+0100] {line}").unwrap();
    }

    #[test]
    fn detects_from_pacman_log_since_last_offset() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = Paths::new(root);
        // Stary .pacnew sprzed ostatniego przebiegu i plik, o którym log milczy.
        put(root, "etc/old.conf.pacnew");
        log_line(
            root,
            "[ALPM] warning: /etc/old.conf installed as /etc/old.conf.pacnew",
        );
        // Pierwszy przebieg (brak stanu): awaryjnie /etc, zapamiętuje koniec logu.
        let first = detect(&paths, true).unwrap();
        assert!(!first.from_log);
        assert_eq!(names(&first), ["/etc/old.conf.pacnew"]);
        fs::remove_file(root.join("etc/old.conf.pacnew")).unwrap();

        put(root, "etc/stray.pacnew");
        put(root, "etc/a.conf.pacnew");
        log_line(root, "[ALPM] upgraded foo (1-1 -> 2-1)");
        log_line(
            root,
            "[ALPM] warning: /etc/a.conf installed as /etc/a.conf.pacnew",
        );
        let d = detect(&paths, true).unwrap();
        assert!(d.from_log);
        assert_eq!(
            names(&d),
            ["/etc/a.conf.pacnew"],
            "stray.pacnew nie ma w logu"
        );

        // Nierozstrzygnięty plik zostaje, nowy dochodzi z logu.
        put(root, "etc/b.conf.pacsave");
        log_line(
            root,
            "[ALPM] warning: /etc/b.conf saved as /etc/b.conf.pacsave",
        );
        let d = detect(&paths, true).unwrap();
        assert_eq!(names(&d), ["/etc/a.conf.pacnew", "/etc/b.conf.pacsave"]);
        assert_eq!(d.found[1].kind, Kind::Pacsave);

        // Scalony (usunięty) plik znika z listy.
        fs::remove_file(root.join("etc/a.conf.pacnew")).unwrap();
        assert_eq!(
            names(&detect(&paths, true).unwrap()),
            ["/etc/b.conf.pacsave"]
        );

        // Bez `save` pozycja się nie zmienia.
        put(root, "etc/c.conf.pacnew");
        log_line(
            root,
            "[ALPM] warning: /etc/c.conf installed as /etc/c.conf.pacnew",
        );
        assert_eq!(detect(&paths, false).unwrap().found.len(), 2);
        assert_eq!(detect(&paths, false).unwrap().found.len(), 2);
    }

    #[test]
    fn rotated_log_is_read_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = Paths::new(root);
        for i in 0..20 {
            log_line(root, &format!("[ALPM] installed pkg{i} (1-1)"));
        }
        detect(&paths, true).unwrap();
        // logrotate: nowy, krótszy plik.
        let log = root.join("var/log/pacman.log");
        fs::remove_file(&log).unwrap();
        put(root, "etc/r.conf.pacnew");
        log_line(
            root,
            "[ALPM] warning: /etc/r.conf installed as /etc/r.conf.pacnew",
        );
        let d = detect(&paths, true).unwrap();
        assert!(d.from_log);
        assert_eq!(names(&d), ["/etc/r.conf.pacnew"]);
    }

    #[test]
    fn without_log_falls_back_to_etc_walk() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        put(dir.path(), "etc/x.conf.pacnew");
        let d = detect(&paths, true).unwrap();
        assert!(!d.from_log);
        assert_eq!(names(&d), ["/etc/x.conf.pacnew"]);
    }

    #[test]
    fn finds_pacnew_and_pacsave() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        for f in [
            "etc/a.conf.pacnew",
            "etc/ssh/sshd_config.pacnew",
            "etc/b.pacsave",
            "etc/c.pacsave.1",
            "etc/d.conf",
            "etc/oksavi/intents/x.pacnew",
        ] {
            let p = dir.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "").unwrap();
        }
        let found = scan(&paths);
        let names: Vec<_> = found
            .iter()
            .map(|f| (f.path.to_string_lossy().into_owned(), f.kind))
            .collect();
        assert_eq!(
            names,
            vec![
                ("/etc/a.conf.pacnew".to_string(), Kind::Pacnew),
                ("/etc/b.pacsave".to_string(), Kind::Pacsave),
                ("/etc/c.pacsave.1".to_string(), Kind::Pacsave),
                ("/etc/ssh/sshd_config.pacnew".to_string(), Kind::Pacnew),
            ]
        );
        assert_eq!(found[0].target(), PathBuf::from("/etc/a.conf"));
        assert_eq!(found[2].target(), PathBuf::from("/etc/c"));
    }
}
