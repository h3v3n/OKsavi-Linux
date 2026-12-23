//! Zapisywalne snapshoty Btrfs `/` z automatycznym sprzątaniem (RAII):
//! snapshot znika po teście, także przy błędzie i po Ctrl+C.

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};

use crate::config::glob_match;
use crate::fsutil::atomic_write;
use crate::runner::{CmdSpec, Runner};

const BTRFS_TIMEOUT: Duration = Duration::from_secs(600);
/// Numer i-węzła katalogu głównego każdego subwolumenu Btrfs.
const BTRFS_SUBVOL_ROOT_INO: u64 = 256;
const NESTED_MAX_DEPTH: usize = 4;

/// Typ systemu plików według `stat -f -c %T`.
pub fn fs_type(runner: &dyn Runner, path: &Path) -> Result<String> {
    let spec = CmdSpec::new("stat")
        .args(["-f", "-c", "%T"])
        .arg(path.to_string_lossy())
        .timeout(Duration::from_secs(30));
    let out = runner.run(&spec)?.check(&spec)?;
    Ok(out.stdout.trim().to_string())
}

/// Wyraźny błąd, jeśli `path` nie leży na Btrfs.
pub fn ensure_btrfs(runner: &dyn Runner, path: &Path, label: &str) -> Result<()> {
    let t = fs_type(runner, path)?;
    if t != "btrfs" {
        bail!(
            "{label} ({}) nie leży na Btrfs (wykryto: {t}). dubler potrzebuje Btrfs, \
             żeby zrobić snapshot systemu — bez niego test aktualizacji jest niemożliwy",
            path.display()
        );
    }
    Ok(())
}

/// Identyfikator przebiegu: `RRRRMMDD-GGMMSS`, z przyrostkiem w razie kolizji.
pub fn new_id(now: DateTime<Local>, taken: impl Fn(&str) -> bool) -> String {
    let base = now.format("%Y%m%d-%H%M%S").to_string();
    if !taken(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !taken(id))
        .unwrap_or(base)
}

/// Bezpieczny identyfikator (bez `/` i `..`).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

pub fn machine_name(id: &str) -> String {
    format!("dubler-{id}")
}

/// Snapshot usuwany przy zniszczeniu obiektu, chyba że wywołano [`Snapshot::keep`].
pub struct Snapshot<'a> {
    runner: &'a dyn Runner,
    path: PathBuf,
    keep: bool,
    alive: bool,
}

impl<'a> Snapshot<'a> {
    pub fn create(runner: &'a dyn Runner, source: &Path, dir: &Path, id: &str) -> Result<Self> {
        let path = dir.join(id);
        if path.exists() {
            bail!("snapshot {} już istnieje", path.display());
        }
        let spec = CmdSpec::new("btrfs")
            .args(["subvolume", "snapshot"])
            .arg(source.to_string_lossy())
            .arg(path.to_string_lossy())
            .timeout(BTRFS_TIMEOUT);
        runner.run(&spec)?.check(&spec)?;
        Ok(Self {
            runner,
            path,
            keep: false,
            alive: true,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn keep(&mut self) {
        self.keep = true;
    }

    pub fn is_kept(&self) -> bool {
        self.keep
    }

    pub fn delete(&mut self) -> Result<()> {
        if self.alive {
            delete_subvolume(self.runner, &self.path)?;
            self.alive = false;
        }
        Ok(())
    }
}

impl Drop for Snapshot<'_> {
    fn drop(&mut self) {
        if self.alive
            && !self.keep
            && let Err(e) = self.delete()
        {
            eprintln!(
                "dubler: nie udało się usunąć snapshotu {}: {e:#}\n\
                 usuń go poleceniem `dubler clean`",
                self.path.display()
            );
        }
    }
}

/// Usuwa subwolumen razem z zagnieżdżonymi (np. `/var/lib/machines`, które
/// systemd-tmpfiles tworzy w kontenerze jako subwolumen).
pub fn delete_subvolume(runner: &dyn Runner, path: &Path) -> Result<()> {
    let mut nested = find_nested_subvolumes(path, NESTED_MAX_DEPTH);
    nested.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for p in nested.iter().chain(std::iter::once(&path.to_path_buf())) {
        let spec = CmdSpec::new("btrfs")
            .args(["subvolume", "delete"])
            .arg(p.to_string_lossy())
            .timeout(BTRFS_TIMEOUT)
            .cleanup();
        runner.run(&spec)?.check(&spec)?;
    }
    Ok(())
}

/// Zagnieżdżone subwolumeny: katalog z i-węzłem 256 na innym `st_dev` niż rodzic.
pub fn find_nested_subvolumes(root: &Path, max_depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(m) = fs::symlink_metadata(root) {
        walk(root, 1, max_depth, m.dev(), &mut out);
    }
    out
}

fn walk(dir: &Path, depth: usize, max_depth: usize, parent_dev: u64, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(m) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        if !m.is_dir() {
            continue;
        }
        let p = e.path();
        if m.ino() == BTRFS_SUBVOL_ROOT_INO && m.dev() != parent_dev {
            out.push(p.clone());
        }
        if depth < max_depth {
            walk(&p, depth + 1, max_depth, m.dev(), out);
        }
    }
}

/// Przygotowuje kopię do rozruchu w kontenerze: nowy machine-id, wyłączony
/// fstab (żadnego montowania dysków hosta), zamaskowane wybrane jednostki.
pub fn prepare(root: &Path, mask_units: &[String]) -> Result<()> {
    if !root.join("usr/bin/pacman").exists() || !root.join("var/lib/pacman/local").is_dir() {
        bail!(
            "snapshot {} nie zawiera /usr/bin/pacman lub /var/lib/pacman/local — \
             /usr albo /var/lib/pacman leżą na osobnym subwolumenie lub partycji; \
             dubler wymaga, żeby były częścią /",
            root.display()
        );
    }
    atomic_write(
        &root.join("etc/machine-id"),
        format!("{}\n", random_hex32()).as_bytes(),
        0o444,
    )?;
    let fstab = root.join("etc/fstab");
    if fstab.exists() {
        atomic_write(
            &fstab,
            b"# dubler: fstab wylaczony w kopii testowej\n",
            0o644,
        )?;
    }
    mask(root, mask_units)
}

fn mask(root: &Path, patterns: &[String]) -> Result<()> {
    let mut units: Vec<String> = patterns
        .iter()
        .filter(|p| !p.contains('*'))
        .cloned()
        .collect();
    let globs: Vec<&String> = patterns.iter().filter(|p| p.contains('*')).collect();
    if !globs.is_empty() {
        for dir in ["usr/lib/systemd/system", "etc/systemd/system"] {
            let Ok(rd) = fs::read_dir(root.join(dir)) else {
                continue;
            };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if globs.iter().any(|g| glob_match(g, &name)) && !units.contains(&name) {
                    units.push(name);
                }
            }
        }
    }
    let etc = root.join("etc/systemd/system");
    for unit in units {
        if unit.contains('/') || unit.starts_with('.') {
            continue;
        }
        fs::create_dir_all(&etc)?;
        let link = etc.join(&unit);
        if fs::symlink_metadata(&link).is_ok() {
            fs::remove_file(&link)
                .with_context(|| format!("nie można zamaskować {}", link.display()))?;
        }
        std::os::unix::fs::symlink("/dev/null", &link)
            .with_context(|| format!("nie można zamaskować {}", link.display()))?;
    }
    Ok(())
}

fn random_hex32() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mut s = String::with_capacity(32);
    for i in 0..2u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(nanos);
        h.write_u32(std::process::id());
        s.push_str(&format!("{:016x}", h.finish()));
    }
    s
}

/// Pozostałości w katalogu snapshotów (np. po twardym zabiciu procesu).
pub fn list(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::CmdOutput;
    use crate::testing::FakeRunner;
    use chrono::TimeZone;

    fn fake_btrfs(f: &FakeRunner) {
        f.on_fn(&["btrfs", "subvolume", "snapshot"], |s| {
            fs::create_dir_all(&s.args[3])?;
            Ok(CmdOutput::ok(""))
        });
        f.on_fn(&["btrfs", "subvolume", "delete"], |s| {
            fs::remove_dir_all(&s.args[2])?;
            Ok(CmdOutput::ok(""))
        });
    }

    #[test]
    fn detects_btrfs() {
        let f = FakeRunner::new();
        f.on(&["stat", "-f"], CmdOutput::ok("btrfs\n"));
        ensure_btrfs(&f, Path::new("/"), "/").unwrap();
        assert_eq!(f.calls(), ["stat -f -c %T /"]);
    }

    #[test]
    fn rejects_other_filesystems_clearly() {
        let f = FakeRunner::new();
        f.on(&["stat", "-f"], CmdOutput::ok("ext2/ext3\n"));
        let e = ensure_btrfs(&f, Path::new("/"), "/")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("nie leży na Btrfs") && e.contains("ext2/ext3"),
            "{e}"
        );
    }

    #[test]
    fn snapshot_deleted_on_drop_unless_kept() {
        let t = tempfile::tempdir().unwrap();
        let f = FakeRunner::new();
        fake_btrfs(&f);
        let p = {
            let s = Snapshot::create(&f, Path::new("/"), t.path(), "a").unwrap();
            assert!(s.path().is_dir());
            s.path().to_path_buf()
        };
        assert!(!p.exists());
        assert!(f.called(&["btrfs subvolume snapshot / "]));
        assert_eq!(f.count(&["btrfs subvolume delete"]), 1);

        let p = {
            let mut s = Snapshot::create(&f, Path::new("/"), t.path(), "b").unwrap();
            s.keep();
            assert!(s.is_kept());
            s.path().to_path_buf()
        };
        assert!(p.is_dir());
        assert_eq!(list(t.path()), [p]);
    }

    #[test]
    fn explicit_delete_is_idempotent() {
        let t = tempfile::tempdir().unwrap();
        let f = FakeRunner::new();
        fake_btrfs(&f);
        let mut s = Snapshot::create(&f, Path::new("/"), t.path(), "a").unwrap();
        s.delete().unwrap();
        s.delete().unwrap();
        drop(s);
        assert_eq!(f.count(&["btrfs subvolume delete"]), 1);
    }

    #[test]
    fn existing_snapshot_is_refused_and_failures_reported() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("x")).unwrap();
        let f = FakeRunner::new();
        assert!(Snapshot::create(&f, Path::new("/"), t.path(), "x").is_err());
        f.on(
            &["btrfs"],
            CmdOutput::exit(1, "", "ERROR: not a btrfs filesystem"),
        );
        let e = Snapshot::create(&f, Path::new("/"), t.path(), "y")
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("not a btrfs filesystem"), "{e}");
    }

    #[test]
    fn no_nested_subvolumes_on_regular_fs() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("var/lib/machines")).unwrap();
        assert!(find_nested_subvolumes(t.path(), 4).is_empty());
    }

    #[test]
    fn prepare_sets_machine_id_fstab_and_masks() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        fs::create_dir_all(r.join("usr/bin")).unwrap();
        fs::write(r.join("usr/bin/pacman"), "").unwrap();
        fs::create_dir_all(r.join("var/lib/pacman/local")).unwrap();
        fs::create_dir_all(r.join("etc/systemd/system")).unwrap();
        fs::create_dir_all(r.join("usr/lib/systemd/system")).unwrap();
        fs::write(r.join("usr/lib/systemd/system/snapper-timeline.timer"), "").unwrap();
        fs::write(r.join("etc/fstab"), "UUID=x / btrfs defaults 0 0\n").unwrap();
        fs::write(r.join("etc/machine-id"), "0123\n").unwrap();
        fs::write(r.join("etc/systemd/system/dubler.timer"), "[Timer]\n").unwrap();

        prepare(
            r,
            &["dubler.timer".into(), "snapper-*".into(), "../evil".into()],
        )
        .unwrap();

        let id = fs::read_to_string(r.join("etc/machine-id")).unwrap();
        assert_eq!(id.trim().len(), 32);
        assert!(id.trim().chars().all(|c| c.is_ascii_hexdigit()));
        assert!(
            !fs::read_to_string(r.join("etc/fstab"))
                .unwrap()
                .contains("UUID")
        );
        for u in ["dubler.timer", "snapper-timeline.timer"] {
            let l = fs::read_link(r.join("etc/systemd/system").join(u)).unwrap();
            assert_eq!(l, Path::new("/dev/null"));
        }
        assert!(!r.join("etc/evil").exists());
    }

    #[test]
    fn prepare_requires_pacman_db_in_snapshot() {
        let t = tempfile::tempdir().unwrap();
        let e = prepare(t.path(), &[]).unwrap_err().to_string();
        assert!(e.contains("osobnym subwolumenie"), "{e}");
    }

    #[test]
    fn ids() {
        let now = Local.with_ymd_and_hms(2026, 12, 20, 3, 15, 0).unwrap();
        assert_eq!(new_id(now, |_| false), "20261220-031500");
        assert_eq!(
            new_id(now, |s| s == "20261220-031500" || s == "20261220-031500-2"),
            "20261220-031500-3"
        );
        assert!(valid_id("20261220-031500-2"));
        assert!(!valid_id("../x"));
        assert!(!valid_id(""));
        assert_eq!(machine_name("1"), "dubler-1");
    }
}
