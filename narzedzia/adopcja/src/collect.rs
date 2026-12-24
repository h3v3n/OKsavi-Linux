//! Od zdarzeń do kandydatów.
//!
//! * [`Collector`] – logika daemona niezależna od fanotify: filtr ścieżek,
//!   ignorowanie pacmana (drzewo procesów pacmana z proc connector, a bez
//!   niego przodkowie w /proc), grupowanie w sesje i zapis kandydatów.
//!   Istnienie `db.lck` nie jest sprawdzane: ręczna instalacja w trakcie
//!   transakcji pacmana też jest ręczną instalacją.
//! * [`changed_since`] – tryb `run`: pliki o ctime nowszym niż znacznik.
//!   ctime zmienia się przy utworzeniu, zapisie, `rename` i `chmod`,
//!   a nie da się go ustawić przez `touch`, więc łapie też dowiązania
//!   i przeniesienia.
//! * [`sweep`] – siatka bezpieczeństwa daemona: po zamknięciu sesji
//!   przeglądamy katalogi, w których zapisywała, szukając świeżych pozycji
//!   (np. gdy kolejka fanotify się przepełniła).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use chrono::{DateTime, Utc};
use walkdir::WalkDir;

use crate::config::{Config, Filter};
use crate::naming;
use crate::pacdb::{self, OwnedIndex};
use crate::paths::Paths;
use crate::procinfo::{self, ProcSource};
use crate::session::{FileEvent, Session, Tracker};
use crate::state::{Candidate, Origin, Store};

/// Margines czasu dla przeglądu katalogów (zegar systemu plików jest zgrubny).
const SWEEP_MARGIN: Duration = Duration::from_secs(2);
/// Jak często daemon zapomina o usuniętych plikach (tylko gdy nic nie jest instalowane).
const FORGET_EVERY: Duration = Duration::from_secs(5);

/// Urządzenie, i-węzeł, mtime (s, ns) i rozmiar – `mv` tego nie zmienia.
type Identity = (u64, u64, i64, i64, u64);

/// Pozycje spoza pacmana, które były w obserwowanych katalogach **przed** instalacją.
/// Nie mogą trafić do paczki, bo `pacman -R` skasowałby je razem z nią.
#[derive(Debug, Default)]
pub struct Existing {
    paths: BTreeMap<PathBuf, Identity>,
    ids: HashSet<Identity>,
}

impl Existing {
    pub fn scan(paths: &Paths, filter: &Filter, owned: &OwnedIndex) -> Self {
        let mut out = Self::default();
        for l in changed_since(paths, filter, UNIX_EPOCH) {
            if !owned.owns(&l) {
                out.insert(paths, l);
            }
        }
        out
    }

    fn insert(&mut self, paths: &Paths, logical: PathBuf) {
        if let Ok(md) = fs::symlink_metadata(paths.host(&logical)) {
            let id = (md.dev(), md.ino(), md.mtime(), md.mtime_nsec(), md.len());
            self.ids.insert(id);
            self.paths.insert(logical, id);
        }
    }

    /// Ta sama ścieżka (także zastąpiona nowym plikiem) albo ten sam plik pod inną nazwą.
    pub fn contains(&self, paths: &Paths, logical: &Path) -> bool {
        self.paths.contains_key(logical)
            || fs::symlink_metadata(paths.host(logical)).is_ok_and(|md| {
                let id = (md.dev(), md.ino(), md.mtime(), md.mtime_nsec(), md.len());
                self.ids.contains(&id)
            })
    }

    fn forget_deleted(&mut self, paths: &Paths) {
        self.paths
            .retain(|l, _| fs::symlink_metadata(paths.host(l)).is_ok());
        self.ids = self.paths.values().copied().collect();
    }
}

pub fn ctime(md: &fs::Metadata) -> SystemTime {
    UNIX_EPOCH
        + Duration::new(
            md.ctime().max(0) as u64,
            md.ctime_nsec().clamp(0, 999_999_999) as u32,
        )
}

pub fn rfc3339(t: SystemTime) -> String {
    DateTime::<Utc>::from(t).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn today() -> String {
    Utc::now().format("%Y%m%d").to_string()
}

/// Wszystko w obserwowanych katalogach o ctime ≥ `since`: pliki, dowiązania i katalogi,
/// także pasujące do wykluczeń ogólnych (wybiera [`select`]).
pub fn changed_since(paths: &Paths, filter: &Filter, since: SystemTime) -> Vec<PathBuf> {
    let mut out = BTreeSet::new();
    for w in filter.watch() {
        let host = paths.host(w);
        if !host.is_dir() {
            continue;
        }
        for e in WalkDir::new(&host)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
        {
            let Ok(md) = fs::symlink_metadata(e.path()) else {
                continue;
            };
            if ctime(&md) < since {
                continue;
            }
            if let Some(l) = paths.logical(e.path())
                && filter.allows(&l)
            {
                out.insert(l);
            }
        }
    }
    out.into_iter().collect()
}

/// Świeże pozycje (nie katalogi) w podanych katalogach logicznych.
pub fn sweep(
    paths: &Paths,
    filter: &Filter,
    dirs: &BTreeSet<PathBuf>,
    from: SystemTime,
    to: SystemTime,
) -> Vec<PathBuf> {
    let lo = from.checked_sub(SWEEP_MARGIN).unwrap_or(UNIX_EPOCH);
    let hi = to + SWEEP_MARGIN;
    let mut out = Vec::new();
    for d in dirs {
        let Ok(rd) = fs::read_dir(paths.host(d)) else {
            continue;
        };
        for e in rd.flatten() {
            let Ok(md) = fs::symlink_metadata(e.path()) else {
                continue;
            };
            let t = ctime(&md);
            if md.is_dir() || t < lo || t > hi {
                continue;
            }
            let l = d.join(e.file_name());
            if filter.accepts(&l) {
                out.push(l);
            }
        }
    }
    out
}

fn is_empty_dir(p: &Path) -> bool {
    fs::read_dir(p).is_ok_and(|mut d| d.next().is_none())
}

/// Najwyższy katalog nad `file`, który nie należy do żadnej paczki (i nie jest samym
/// obserwowanym katalogiem). Taki katalog założyła ręczna instalacja.
fn private_root(filter: &Filter, owned: &OwnedIndex, file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .take_while(|d| filter.watch().iter().any(|w| d.starts_with(w) && d != w))
        .take_while(|d| !owned.owns(d))
        .last()
        .map(Path::to_path_buf)
}

/// `dir/__pycache__/mod.cpython-314.pyc` → `dir/mod.py`.
fn python_source(pyc: &Path) -> Option<PathBuf> {
    let cache = pyc.parent()?;
    if cache.file_name()? != "__pycache__" || pyc.extension()? != "pyc" {
        return None;
    }
    let stem = pyc.file_name()?.to_str()?.split('.').next()?;
    Some(cache.parent()?.join(format!("{stem}.py")))
}

/// Ostateczny wybór spośród `seen`.
///
/// Trzon to pliki i dowiązania, które istnieją, przechodzą filtr i nie należą do paczki;
/// bez nich nie ma kandydata. Dochodzą pozostałości tej samej instalacji, żeby po
/// `pacman -R` nic nie zostało: pliki z wykluczeń ogólnych (`*.pyc`, `*.cache`…) leżące
/// w katalogach założonych przez instalację, bajtkod jej modułów i puste katalogi.
/// Katalogi instalacji są dodatkowo przeglądane w poszukiwaniu pozycji o ctime w `fresh`.
pub fn select(
    paths: &Paths,
    filter: &Filter,
    owned: &OwnedIndex,
    existing: &Existing,
    seen: impl IntoIterator<Item = PathBuf>,
    fresh: std::ops::RangeInclusive<SystemTime>,
) -> Vec<PathBuf> {
    let mut seen: BTreeSet<PathBuf> = seen
        .into_iter()
        .filter(|f| filter.allows(f) && !owned.owns(f) && !existing.contains(paths, f))
        .collect();
    let is_file = |f: &Path| fs::symlink_metadata(paths.host(f)).is_ok_and(|m| !m.is_dir());
    let mut out: BTreeSet<PathBuf> = seen
        .iter()
        .filter(|f| filter.accepts(f) && is_file(f))
        .cloned()
        .collect();
    if out.is_empty() {
        return Vec::new();
    }
    let roots: BTreeSet<PathBuf> = out
        .iter()
        .filter_map(|f| private_root(filter, owned, f))
        .collect();
    let caches: BTreeSet<PathBuf> = out
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "py"))
        .filter_map(|f| Some(f.parent()?.join("__pycache__")))
        .collect();
    for dir in roots.iter().chain(&caches) {
        for e in WalkDir::new(paths.host(dir)).into_iter().flatten() {
            if let Ok(md) = fs::symlink_metadata(e.path())
                && fresh.contains(&ctime(&md))
                && let Some(l) = paths.logical(e.path())
                && filter.allows(&l)
                && !owned.owns(&l)
                && !existing.contains(paths, &l)
            {
                seen.insert(l);
            }
        }
    }
    for f in seen {
        let ours = if is_file(&f) {
            f.ancestors().skip(1).any(|d| roots.contains(d))
                || python_source(&f).is_some_and(|src| out.contains(&src))
        } else {
            is_empty_dir(&paths.host(&f))
        };
        if ours {
            out.insert(f);
        }
    }
    out.into_iter().collect()
}

pub fn candidate(
    paths: &Paths,
    source: &str,
    origin: Origin,
    detected: SystemTime,
    files: Vec<PathBuf>,
) -> Candidate {
    let (name_guess, version_guess) =
        naming::from_pip(paths, &files).unwrap_or_else(|| naming::guess(&origin, &today()));
    Candidate {
        id: 0,
        detected: rfc3339(detected),
        source: source.into(),
        origin,
        name_guess,
        version_guess,
        files,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Recorded,
    Filtered,
    PacmanProcess,
}

pub struct Collector<'a> {
    paths: Paths,
    filter: Filter,
    ignore: Vec<String>,
    procs: &'a dyn ProcSource,
    tracker: Tracker,
    owned: OwnedIndex,
    existing: Existing,
    forgot: Instant,
    stamp: Option<SystemTime>,
    store: Store,
}

impl<'a> Collector<'a> {
    pub fn new(paths: Paths, cfg: &Config, procs: &'a dyn ProcSource) -> Result<Self> {
        let filter = Filter::new(cfg)?;
        let owned = OwnedIndex::load(&paths)?;
        Ok(Self {
            existing: Existing::scan(&paths, &filter, &owned),
            forgot: Instant::now(),
            filter,
            ignore: cfg.ignore_processes.clone(),
            procs,
            tracker: Tracker::new(Duration::from_secs(cfg.idle_timeout_secs)),
            owned,
            stamp: pacdb::db_stamp(&paths),
            store: Store::new(paths.clone()),
            paths,
        })
    }

    pub fn open_sessions(&self) -> usize {
        self.tracker.open_sessions()
    }

    /// Przyjmuje zdarzenie zapisu pliku `logical` przez proces `pid`.
    pub fn ingest(
        &mut self,
        logical: PathBuf,
        pid: u32,
        now: Instant,
        wall: SystemTime,
    ) -> Verdict {
        if !self.filter.allows(&logical) {
            return Verdict::Filtered;
        }
        let chain = procinfo::chain(self.procs, pid);
        if self.procs.in_ignored_tree(pid) == Some(true)
            || procinfo::is_ignored(&chain, &self.ignore)
        {
            // To, co zapisał pacman (i jego hooki), później nie jest nową instalacją.
            self.existing.insert(&self.paths, logical);
            return Verdict::PacmanProcess;
        }
        self.tracker.record(
            FileEvent {
                path: logical,
                pid,
                chain,
            },
            now,
            wall,
        );
        Verdict::Recorded
    }

    pub fn flush_expired(&mut self, now: Instant) -> Result<Vec<u64>> {
        let done = self.tracker.expire(now);
        let ids = self.persist(done)?;
        if now.saturating_duration_since(self.forgot) >= FORGET_EVERY && self.open_sessions() == 0 {
            self.forget_deleted();
            self.forgot = now;
        }
        Ok(ids)
    }

    pub fn flush_all(&mut self) -> Result<Vec<u64>> {
        let done = self.tracker.drain();
        self.persist(done)
    }

    /// Usunięty plik zainstalowany później od nowa znów jest nowy.
    pub fn forget_deleted(&mut self) {
        self.existing.forget_deleted(&self.paths);
    }

    fn persist(&mut self, sessions: Vec<Session>) -> Result<Vec<u64>> {
        if sessions.is_empty() {
            return Ok(Vec::new());
        }
        let stamp = pacdb::db_stamp(&self.paths);
        if stamp != self.stamp {
            self.owned = OwnedIndex::load(&self.paths)?;
            self.stamp = stamp;
        }
        let mut ids = Vec::new();
        let mut now_existing = Vec::new();
        for s in sessions {
            let dirs: BTreeSet<PathBuf> = s
                .files
                .iter()
                .filter_map(|f| f.parent().map(Path::to_path_buf))
                .collect();
            let swept = sweep(&self.paths, &self.filter, &dirs, s.started, s.ended);
            now_existing.extend(s.files.iter().cloned());
            now_existing.extend(swept.iter().cloned());
            let files = select(
                &self.paths,
                &self.filter,
                &self.owned,
                &self.existing,
                s.files.iter().cloned().chain(swept),
                s.started.checked_sub(SWEEP_MARGIN).unwrap_or(UNIX_EPOCH)..=s.ended + SWEEP_MARGIN,
            );
            if files.is_empty() {
                continue;
            }
            let origin = match &s.leader {
                Some(l) => Origin {
                    comm: l.comm.clone(),
                    cmdline: l.cmdline.clone(),
                    cwd: l.cwd.clone(),
                    pid: l.pid,
                },
                None => Origin {
                    comm: format!("pid-{}", s.key),
                    cmdline: String::new(),
                    cwd: None,
                    pid: s.key,
                },
            };
            now_existing.extend(files.iter().cloned());
            ids.push(
                self.store
                    .add(candidate(&self.paths, "daemon", origin, s.started, files))?,
            );
        }
        // Dopiero po wszystkich sesjach: te pliki są już „sprzed” następnej instalacji.
        for f in now_existing {
            self.existing.insert(&self.paths, f);
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procinfo::tests::FakeProcs;

    fn setup() -> (tempfile::TempDir, Paths, Config) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        for d in [
            "usr/local/bin",
            "usr/local/lib",
            "opt/app",
            "var/lib/pacman/local/owner-1-1",
        ] {
            fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        fs::write(
            dir.path().join("var/lib/pacman/local/owner-1-1/desc"),
            "%NAME%\nowner\n\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("var/lib/pacman/local/owner-1-1/files"),
            "%FILES%\nusr/\nusr/local/\nusr/local/bin/\nusr/local/lib/\nopt/\nusr/local/bin/owned\n\n",
        )
        .unwrap();
        (dir, paths, Config::default())
    }

    fn procs() -> FakeProcs {
        FakeProcs::new(&[
            (1, 0, 1, "systemd"),
            (80, 1, 80, "bash"),
            (100, 80, 100, "make"),
            (110, 100, 100, "install"),
            (300, 1, 300, "pacman"),
            (310, 300, 300, "ldconfig"),
        ])
    }

    fn touch(dir: &Path, rel: &str) -> PathBuf {
        fs::write(dir.join(rel), "x").unwrap();
        PathBuf::from("/").join(rel)
    }

    #[test]
    fn collector_filters_groups_and_persists() {
        let (dir, paths, cfg) = setup();
        let p = procs();
        let mut c = Collector::new(paths.clone(), &cfg, &p).unwrap();
        let t0 = Instant::now();
        let w = SystemTime::now();

        let a = touch(dir.path(), "usr/local/bin/foo");
        let b = touch(dir.path(), "usr/local/lib/libfoo.so.1");
        std::os::unix::fs::symlink("libfoo.so.1", dir.path().join("usr/local/lib/libfoo.so"))
            .unwrap();
        let owned = touch(dir.path(), "usr/local/bin/owned");
        let tmp = touch(dir.path(), "usr/local/bin/x.tmp");

        assert_eq!(c.ingest(a, 110, t0, w), Verdict::Recorded);
        assert_eq!(c.ingest(b, 110, t0, w), Verdict::Recorded);
        assert_eq!(
            c.ingest(owned, 110, t0, w),
            Verdict::Recorded,
            "posiadane odrzucamy przy zapisie"
        );
        assert_eq!(
            c.ingest(tmp, 110, t0, w),
            Verdict::Recorded,
            "plik tymczasowy we wspólnym katalogu odrzucamy przy zapisie"
        );
        assert_eq!(c.ingest("/home/u/x".into(), 110, t0, w), Verdict::Filtered);
        let by_pacman = touch(dir.path(), "opt/app/hooked");
        assert_eq!(
            c.ingest(by_pacman.clone(), 310, t0, w),
            Verdict::PacmanProcess
        );

        assert!(
            c.flush_expired(t0 + Duration::from_secs(5))
                .unwrap()
                .is_empty()
        );
        let ids = c.flush_expired(t0 + Duration::from_secs(11)).unwrap();
        assert_eq!(ids, vec![1]);
        assert_eq!(c.open_sessions(), 0);

        let cand = Store::new(paths).get(1).unwrap();
        assert_eq!(cand.source, "daemon");
        assert_eq!(cand.origin.comm, "make");
        assert_eq!(
            (cand.name_guess.as_str(), cand.version_guess.as_str()),
            ("make", "1.0")
        );
        let files: Vec<String> = cand.files.iter().map(|f| f.display().to_string()).collect();
        assert_eq!(
            files,
            vec![
                "/usr/local/bin/foo",
                "/usr/local/lib/libfoo.so",
                "/usr/local/lib/libfoo.so.1"
            ],
            "dowiązanie znalezione przeglądem katalogu, plik pacmana pominięty"
        );
    }

    /// O tym, czy zapis pochodzi od pacmana, decyduje drzewo procesów pacmana
    /// (proc connector), a nie istnienie `db.lck` w chwili obsługi zdarzenia.
    #[test]
    fn pacman_tree_not_lock_file_decides() {
        use crate::proctable::{ProcEvent, ProcTable};
        let (dir, paths, cfg) = setup();
        let live = std::cell::RefCell::new(procs());
        struct Live<'a>(&'a std::cell::RefCell<FakeProcs>);
        impl ProcSource for Live<'_> {
            fn info(&self, pid: u32) -> Option<procinfo::ProcInfo> {
                self.0.borrow().info(pid)
            }
        }
        let src = Live(&live);
        let table = ProcTable::new(&src, &cfg.ignore_processes);
        let t0 = Instant::now();
        let w = SystemTime::now();
        table.seed([1, 80, 100, 110, 300]);
        // pacman (300) uruchamia hak, który odłącza się jako demon (320).
        live.borrow_mut().0.insert(
            320,
            procinfo::ProcInfo {
                pid: 320,
                ppid: 300,
                pgid: 320,
                comm: "sh".into(),
                cmdline: "sh -c daemonize".into(),
                cwd: None,
            },
        );
        table.apply(
            ProcEvent::Fork {
                parent: 300,
                child: 320,
            },
            t0,
        );
        // pacman kończy pracę (blokada znika), demon zostaje przepięty pod PID 1.
        live.borrow_mut().0.remove(&300);
        table.apply(ProcEvent::Exit { pid: 300 }, t0);
        live.borrow_mut().0.get_mut(&320).unwrap().ppid = 1;
        table.apply(ProcEvent::Exec { pid: 320 }, t0);

        let mut c = Collector::new(paths.clone(), &cfg, &table).unwrap();
        let hooked = touch(dir.path(), "opt/app/generated-by-hook");
        assert_eq!(
            c.ingest(hooked, 320, t0, w),
            Verdict::PacmanProcess,
            "potomek pacmana pozostaje jego potomkiem po przepięciu"
        );

        // Ręczna instalacja w trakcie transakcji pacmana nie może zginąć.
        fs::write(dir.path().join("var/lib/pacman/db.lck"), "").unwrap();
        let manual = touch(dir.path(), "usr/local/bin/manual");
        assert_eq!(c.ingest(manual, 110, t0, w), Verdict::Recorded);
    }

    #[test]
    fn sessions_of_deleted_files_are_dropped() {
        let (dir, paths, cfg) = setup();
        let p = procs();
        let mut c = Collector::new(paths.clone(), &cfg, &p).unwrap();
        let a = touch(dir.path(), "opt/app/build.log");
        c.ingest(a, 110, Instant::now(), SystemTime::now());
        fs::remove_file(dir.path().join("opt/app/build.log")).unwrap();
        assert!(c.flush_all().unwrap().is_empty());
        assert!(Store::new(paths).pending().unwrap().candidates.is_empty());
    }

    #[test]
    fn changed_since_uses_ctime() {
        let (dir, paths, cfg) = setup();
        let filter = Filter::new(&cfg).unwrap();
        touch(dir.path(), "usr/local/bin/old");
        std::thread::sleep(Duration::from_millis(50));
        let marker = dir.path().join("marker");
        fs::write(&marker, "").unwrap();
        let since = ctime(&fs::metadata(&marker).unwrap());
        touch(dir.path(), "usr/local/bin/new");
        touch(dir.path(), "opt/app/new.tmp");
        std::os::unix::fs::symlink("new", dir.path().join("usr/local/bin/new-link")).unwrap();
        let owned = OwnedIndex::load(&paths).unwrap();
        let seen = changed_since(&paths, &filter, since);
        assert!(!seen.contains(&PathBuf::from("/usr/local/bin/old")));
        let got = select(
            &paths,
            &filter,
            &owned,
            &Existing::default(),
            seen,
            since..=SystemTime::now(),
        );
        assert_eq!(
            got,
            vec![
                PathBuf::from("/usr/local/bin/new"),
                PathBuf::from("/usr/local/bin/new-link")
            ]
        );
    }

    /// To samo co w trybie `run`: bajtkod i puste katalogi należą do instalacji.
    #[test]
    fn collector_adds_leftovers_of_the_session() {
        let (dir, paths, cfg) = setup();
        let db = dir.path().join("var/lib/pacman/local/owner-1-1/files");
        fs::write(db, "%FILES%\nusr/\nusr/local/\nusr/local/lib/\nopt/\n\n").unwrap();
        let p = procs();
        let mut c = Collector::new(paths.clone(), &cfg, &p).unwrap();
        let (t0, w) = (Instant::now(), SystemTime::now());
        fs::create_dir_all(dir.path().join("usr/local/lib/mod/__pycache__")).unwrap();
        fs::create_dir_all(dir.path().join("opt/pusty")).unwrap();
        let py = touch(dir.path(), "usr/local/lib/mod/a.py");
        touch(
            dir.path(),
            "usr/local/lib/mod/__pycache__/a.cpython-314.pyc",
        );
        c.ingest(py, 110, t0, w);
        c.ingest("/opt/pusty".into(), 110, t0, w);
        c.flush_all().unwrap();
        let files = Store::new(paths).get(1).unwrap().files;
        let files: Vec<_> = files.iter().map(|f| f.to_str().unwrap()).collect();
        assert_eq!(
            files,
            [
                "/opt/pusty",
                "/usr/local/lib/mod/__pycache__/a.cpython-314.pyc",
                "/usr/local/lib/mod/a.py"
            ]
        );
    }

    #[test]
    fn daemon_skips_files_that_existed_before() {
        let (dir, paths, cfg) = setup();
        let old = touch(dir.path(), "opt/app/stary.conf");
        let p = procs();
        let mut c = Collector::new(paths.clone(), &cfg, &p).unwrap();
        let store = Store::new(paths.clone());
        let session = |c: &mut Collector, rel: &[&str]| {
            std::thread::sleep(Duration::from_millis(20));
            let (t0, w) = (Instant::now(), SystemTime::now());
            for r in rel {
                c.ingest(touch(dir.path(), r), 110, t0, w);
            }
            c.flush_all().unwrap();
        };

        session(&mut c, &["opt/app/stary.conf", "opt/app/nowy"]);
        assert_eq!(
            store.pending().unwrap().candidates[0].files,
            [PathBuf::from("/opt/app/nowy")]
        );
        // Zmiana pliku z poprzedniej sesji to już nie instalacja.
        session(&mut c, &["opt/app/nowy"]);
        assert_eq!(store.pending().unwrap().candidates.len(), 1);
        // Usunięty i zainstalowany od nowa: znowu jest nowy.
        fs::remove_file(dir.path().join("opt/app/nowy")).unwrap();
        c.forget_deleted();
        session(&mut c, &["opt/app/nowy"]);
        assert_eq!(store.pending().unwrap().candidates.len(), 2);
        assert!(dir.path().join(old.strip_prefix("/").unwrap()).exists());
    }
}
