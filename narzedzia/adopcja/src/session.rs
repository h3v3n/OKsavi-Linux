//! Grupowanie zapisów w sesje: jedna sesja = jedna grupa procesów
//! (zadanie powłoki, np. `sudo make install`), zamykana po okresie
//! bezczynności.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use crate::procinfo::{self, ProcInfo};

#[derive(Debug, Clone)]
pub struct FileEvent {
    /// Ścieżka logiczna.
    pub path: PathBuf,
    pub pid: u32,
    /// Łańcuch procesów (pusty, gdy proces zdążył się zakończyć).
    pub chain: Vec<ProcInfo>,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub key: u32,
    pub leader: Option<ProcInfo>,
    pub files: BTreeSet<PathBuf>,
    pub started: SystemTime,
    pub ended: SystemTime,
    last: Instant,
}

pub struct Tracker {
    idle: Duration,
    open: Vec<Session>,
}

impl Tracker {
    pub fn new(idle: Duration) -> Self {
        Self {
            idle,
            open: Vec::new(),
        }
    }

    pub fn open_sessions(&self) -> usize {
        self.open.len()
    }

    pub fn record(&mut self, ev: FileEvent, now: Instant, wall: SystemTime) {
        let key = ev.chain.first().map_or(ev.pid, |p| p.pgid);
        let leader = procinfo::leader(&ev.chain).cloned();
        let idle = self.idle;
        match self
            .open
            .iter_mut()
            .find(|s| s.key == key && now.saturating_duration_since(s.last) <= idle)
        {
            Some(s) => {
                s.files.insert(ev.path);
                s.last = now;
                s.ended = wall;
                if s.leader.is_none() {
                    s.leader = leader;
                }
            }
            None => self.open.push(Session {
                key,
                leader,
                files: BTreeSet::from([ev.path]),
                started: wall,
                ended: wall,
                last: now,
            }),
        }
    }

    /// Zamyka i zwraca sesje bezczynne dłużej niż limit.
    pub fn expire(&mut self, now: Instant) -> Vec<Session> {
        let idle = self.idle;
        let (done, open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.open)
            .into_iter()
            .partition(|s| now.saturating_duration_since(s.last) > idle);
        self.open = open;
        done
    }

    /// Zamyka wszystkie sesje (zatrzymanie daemona).
    pub fn drain(&mut self) -> Vec<Session> {
        std::mem::take(&mut self.open)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procinfo::chain;
    use crate::procinfo::tests::FakeProcs;

    fn procs() -> FakeProcs {
        FakeProcs::new(&[
            (1, 0, 1, "systemd"),
            (80, 1, 80, "bash"),
            (100, 80, 100, "make"),
            (110, 100, 100, "install"),
            (111, 100, 100, "cp"),
            (200, 80, 200, "install.sh"),
            (210, 200, 200, "cp"),
        ])
    }

    fn ev(p: &FakeProcs, pid: u32, path: &str) -> FileEvent {
        FileEvent {
            path: path.into(),
            pid,
            chain: chain(p, pid),
        }
    }

    #[test]
    fn groups_by_process_group_and_idle_window() {
        let p = procs();
        let t0 = Instant::now();
        let w = SystemTime::now();
        let mut t = Tracker::new(Duration::from_secs(10));
        t.record(ev(&p, 110, "/usr/local/bin/a"), t0, w);
        t.record(
            ev(&p, 111, "/usr/local/lib/b"),
            t0 + Duration::from_secs(3),
            w,
        );
        t.record(ev(&p, 210, "/opt/x/run"), t0 + Duration::from_secs(4), w);
        assert_eq!(t.open_sessions(), 2);

        assert!(
            t.expire(t0 + Duration::from_secs(12)).is_empty(),
            "make: ostatni zapis w t+3"
        );
        let done = t.expire(t0 + Duration::from_secs(15));
        assert_eq!(done.len(), 2);
        let make = done.iter().find(|s| s.key == 100).unwrap();
        assert_eq!(make.leader.as_ref().unwrap().comm, "make");
        assert_eq!(make.files.len(), 2);
        let script = done.iter().find(|s| s.key == 200).unwrap();
        assert_eq!(script.leader.as_ref().unwrap().comm, "install.sh");
        assert_eq!(t.open_sessions(), 0);
    }

    #[test]
    fn same_group_after_idle_starts_new_session() {
        let p = procs();
        let t0 = Instant::now();
        let mut t = Tracker::new(Duration::from_secs(10));
        t.record(ev(&p, 110, "/usr/local/bin/a"), t0, SystemTime::now());
        t.record(
            ev(&p, 110, "/usr/local/bin/b"),
            t0 + Duration::from_secs(30),
            SystemTime::now(),
        );
        assert_eq!(t.open_sessions(), 2);
        assert_eq!(t.expire(t0 + Duration::from_secs(35)).len(), 1);
        assert_eq!(t.drain().len(), 1);
    }

    #[test]
    fn vanished_process_groups_by_pid() {
        let mut t = Tracker::new(Duration::from_secs(10));
        let now = Instant::now();
        t.record(
            FileEvent {
                path: "/opt/a".into(),
                pid: 7,
                chain: vec![],
            },
            now,
            SystemTime::now(),
        );
        t.record(
            FileEvent {
                path: "/opt/b".into(),
                pid: 7,
                chain: vec![],
            },
            now,
            SystemTime::now(),
        );
        let s = t.drain();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].key, 7);
        assert!(s[0].leader.is_none());
    }
}
