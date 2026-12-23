//! Daemon: nasłuch `fanotify` w trybie FID (`FAN_REPORT_DFID_NAME`) na
//! całych systemach plików obserwowanych katalogów (`/usr`, `/etc`, `/opt`).
//! Zdarzenia: `FAN_CREATE` (także dowiązania symboliczne), `FAN_MOVED_TO`,
//! `FAN_ATTRIB` i `FAN_CLOSE_WRITE`; katalog przeniesiony jednym `rename`
//! jest przeglądany w całości. Cała logika decyzji siedzi w
//! [`Collector`](crate::collect::Collector); tu jest tylko pętla zdarzeń.
//!
//! Uchwyt katalogu ze zdarzenia zamieniamy na ścieżkę przez
//! `open_by_handle_at` (crate `adopcja-fid`, jedyny kod `unsafe`).

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};

use anyhow::{Context, Result, bail};
use nix::errno::Errno;
use nix::fcntl::AT_FDCWD;
use nix::poll::{PollFd, PollFlags, poll};
use nix::sys::fanotify::{EventFFlags, Fanotify, InitFlags, MarkFlags, MaskFlags};
use walkdir::WalkDir;

use crate::collect::Collector;
use crate::config::Config;
use crate::fanevent::{self, FidEvent, Handle};
use crate::paths::Paths;
use crate::procinfo::Procfs;
use crate::proctable::{self, Connector, ProcTable};

/// Flagi `fanotify_init`: tryb FID z uchwytem katalogu i nazwą wpisu.
pub fn init_flags() -> InitFlags {
    InitFlags::FAN_CLASS_NOTIF
        | InitFlags::FAN_CLOEXEC
        | InitFlags::FAN_NONBLOCK
        | InitFlags::from_bits_retain(nix::libc::FAN_REPORT_DFID_NAME)
}

/// Maska znacznika systemu plików.
pub fn mark_mask() -> MaskFlags {
    MaskFlags::FAN_CREATE
        | MaskFlags::FAN_MOVED_TO
        | MaskFlags::FAN_ATTRIB
        | MaskFlags::FAN_CLOSE_WRITE
        | MaskFlags::FAN_ONDIR
}

/// Pliki, dowiązania i podkatalogi wewnątrz katalogu przeniesionego do obserwowanego
/// drzewa jednym `rename` – jądro zgłasza wtedy tylko sam katalog.
pub fn moved_dir_entries(paths: &Paths, logical_dir: &Path) -> Vec<PathBuf> {
    WalkDir::new(paths.host(logical_dir))
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter_map(|e| paths.logical(e.path()))
        .collect()
}

/// Deskryptor dowolnego katalogu na danym systemie plików – punkt
/// zaczepienia dla `open_by_handle_at`.
struct Mount {
    dir: fs::File,
    dev: u64,
}

/// Uchwyt katalogu → ścieżka.
struct Resolver {
    mounts: Vec<Mount>,
    by_fsid: HashMap<[u8; 8], usize>,
}

impl Resolver {
    fn try_mount(&self, idx: usize, h: &Handle) -> Option<PathBuf> {
        let m = &self.mounts[idx];
        let fd = adopcja_fid::open_by_handle_at(
            m.dir.as_fd(),
            h.handle_type,
            &h.bytes,
            nix::libc::O_PATH | nix::libc::O_DIRECTORY,
        )
        .ok()?;
        let file = fs::File::from(fd);
        // Uchwyt z innego systemu plików mógłby przypadkiem pasować – sprawdź urządzenie.
        if file.metadata().ok()?.dev() != m.dev {
            return None;
        }
        let path = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
        if path.to_string_lossy().ends_with(" (deleted)") {
            return None;
        }
        Some(path)
    }

    fn dir_path(&mut self, h: &Handle) -> Option<PathBuf> {
        if let Some(&idx) = self.by_fsid.get(&h.fsid)
            && let Some(p) = self.try_mount(idx, h)
        {
            return Some(p);
        }
        for idx in 0..self.mounts.len() {
            if let Some(p) = self.try_mount(idx, h) {
                self.by_fsid.insert(h.fsid, idx);
                return Some(p);
            }
        }
        None
    }
}

fn handle(col: &mut Collector, paths: &Paths, res: &mut Resolver, ev: &FidEvent, me: u32) {
    if ev.mask & MaskFlags::FAN_Q_OVERFLOW.bits() != 0 {
        eprintln!("adopcja: przepełnienie kolejki fanotify – część zdarzeń utracona");
        return;
    }
    let pid = u32::try_from(ev.pid).unwrap_or(0);
    if pid == me {
        return;
    }
    let (Some(dir), Some(name)) = (&ev.dir, &ev.name) else {
        return;
    };
    let Some(dir) = res.dir_path(dir) else { return };
    let Some(logical) = paths.logical(&dir.join(OsStr::from_bytes(name))) else {
        return;
    };
    let (now, wall) = (Instant::now(), SystemTime::now());
    if ev.mask & MaskFlags::FAN_ONDIR.bits() != 0 {
        if ev.mask & MaskFlags::FAN_MOVED_TO.bits() != 0 {
            for f in moved_dir_entries(paths, &logical) {
                col.ingest(f, pid, now, wall);
            }
        }
        // Sam katalog: jeśli zostanie pusty, też należy do instalacji.
        if ev.mask & (MaskFlags::FAN_MOVED_TO | MaskFlags::FAN_CREATE).bits() != 0 {
            col.ingest(logical, pid, now, wall);
        }
        return;
    }
    col.ingest(logical, pid, now, wall);
}

pub fn run(paths: &Paths, cfg: &Config) -> Result<()> {
    let fan = Fanotify::init(
        init_flags(),
        EventFFlags::O_RDONLY | EventFFlags::O_LARGEFILE | EventFFlags::O_CLOEXEC,
    )
    .context("fanotify_init w trybie FID (wymagany root i jądro ≥ 5.9)")?;

    let mut devices = HashSet::new();
    let mut mounts = Vec::new();
    for w in &cfg.watch {
        let host = paths.host(w);
        let Ok(md) = fs::metadata(&host) else {
            eprintln!("adopcja: pomijam {} – nie istnieje", w.display());
            continue;
        };
        if !devices.insert(md.dev()) {
            continue;
        }
        // Znacznik całego systemu plików (superblok), a nie montowania: unit
        // systemd z ProtectSystem/PrivateTmp działa we własnej przestrzeni
        // montowań i znacznik FAN_MARK_MOUNT nie widziałby zapisów z systemu.
        fan.mark(
            MarkFlags::FAN_MARK_ADD | MarkFlags::FAN_MARK_FILESYSTEM,
            mark_mask(),
            AT_FDCWD,
            Some(&host),
        )
        .with_context(|| format!("fanotify_mark {}", host.display()))?;
        mounts.push(Mount {
            dir: fs::File::open(&host).with_context(|| format!("open {}", host.display()))?,
            dev: md.dev(),
        });
        println!("adopcja: obserwuję system plików z {}", w.display());
    }
    if devices.is_empty() {
        bail!("żaden z obserwowanych katalogów nie istnieje");
    }
    let mut res = Resolver {
        mounts,
        by_fsid: HashMap::new(),
    };

    let term = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(sig, Arc::clone(&term))?;
    }
    // Tablica procesów: polecenie, katalog i przodkowie zapamiętane przy
    // fork/exec, więc zapis procesu, który już się zakończył, nadal ma autora.
    let procfs = Procfs::system();
    let table = ProcTable::new(&procfs, &cfg.ignore_processes);
    table.seed(proctable::proc_pids());
    let connector = match Connector::open() {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!(
                "adopcja: proc connector niedostępny ({e}) – autorstwo tylko z /proc w chwili obsługi"
            );
            None
        }
    };
    let mut col = Collector::new(paths.clone(), cfg, &table)?;
    let me = std::process::id();
    let mut buf = vec![0u8; 64 * 1024];
    let mut cn_buf = vec![0u8; 16 * 1024];
    let mut proc_events = Vec::new();

    while !term.load(Ordering::SeqCst) {
        let mut fds = vec![PollFd::new(fan.as_fd(), PollFlags::POLLIN)];
        if let Some(c) = &connector {
            fds.push(PollFd::new(c.fd(), PollFlags::POLLIN));
        }
        match poll(&mut fds, 1000u16) {
            Ok(_) | Err(Errno::EINTR) => {}
            Err(e) => return Err(e).context("poll"),
        }
        // Najpierw procesy: exec poprzedza zapisy, które po nim nastąpiły.
        if let Some(c) = &connector {
            proc_events.clear();
            let lost = c.drain(&mut cn_buf, &mut proc_events).is_err();
            let now = Instant::now();
            for ev in proc_events.drain(..) {
                table.apply(ev, now);
            }
            if lost {
                eprintln!("adopcja: utracone zdarzenia proc connector – ponowny odczyt /proc");
                table.seed(proctable::proc_pids());
            }
        }
        loop {
            match nix::unistd::read(fan.as_fd(), &mut buf) {
                Ok(0) | Err(Errno::EAGAIN | Errno::EINTR) => break,
                Ok(n) => {
                    for ev in fanevent::parse(&buf[..n]) {
                        handle(&mut col, paths, &mut res, &ev, me);
                    }
                }
                Err(e) => return Err(e).context("odczyt fanotify"),
            }
        }
        for id in col.flush_expired(Instant::now())? {
            println!("adopcja: nowy kandydat #{id} (adopcja inspect {id})");
        }
        table.purge(Instant::now());
    }
    for id in col.flush_all()? {
        println!("adopcja: nowy kandydat #{id}");
    }
    println!("adopcja: zatrzymano");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fid_mode_and_full_event_mask() {
        let raw = nix::libc::FAN_REPORT_DFID_NAME;
        assert_eq!(
            init_flags().bits() & raw,
            raw,
            "bez FAN_REPORT_DFID_NAME nie ma FAN_CREATE/FAN_MOVED_TO"
        );
        let m = mark_mask();
        for (flag, name) in [
            (MaskFlags::FAN_CREATE, "FAN_CREATE"),
            (MaskFlags::FAN_MOVED_TO, "FAN_MOVED_TO"),
            (MaskFlags::FAN_ATTRIB, "FAN_ATTRIB"),
            (MaskFlags::FAN_CLOSE_WRITE, "FAN_CLOSE_WRITE"),
            (MaskFlags::FAN_ONDIR, "FAN_ONDIR"),
        ] {
            assert!(m.contains(flag), "brak {name}");
        }
    }

    #[test]
    fn directory_moved_in_is_expanded() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let app = dir.path().join("opt/app");
        fs::create_dir_all(app.join("bin")).unwrap();
        fs::write(app.join("bin/app"), "x").unwrap();
        fs::write(app.join("README"), "x").unwrap();
        std::os::unix::fs::symlink("bin/app", app.join("run")).unwrap();
        let mut got = moved_dir_entries(&paths, Path::new("/opt/app"));
        got.sort();
        assert_eq!(
            got,
            [
                "/opt/app",
                "/opt/app/README",
                "/opt/app/bin",
                "/opt/app/bin/app",
                "/opt/app/run"
            ]
            .map(PathBuf::from)
            .to_vec()
        );
    }
}
