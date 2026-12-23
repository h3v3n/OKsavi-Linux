//! Informacje o procesach z `/proc`: łańcuch przodków, grupa procesów,
//! wykrywanie menedżerów pakietów.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    /// Grupa procesów – powłoka nadaje ją każdemu zadaniu (np. `make install`).
    pub pgid: u32,
    pub comm: String,
    pub cmdline: String,
    pub cwd: Option<PathBuf>,
}

pub trait ProcSource {
    fn info(&self, pid: u32) -> Option<ProcInfo>;

    /// Czy proces należy do drzewa menedżera pakietów, jeśli źródło to
    /// śledzi (tablica z proc connector); `None` = nie wiadomo.
    fn in_ignored_tree(&self, _pid: u32) -> Option<bool> {
        None
    }
}

/// Prawdziwy `/proc` (katalog podmienialny w testach).
pub struct Procfs {
    base: PathBuf,
}

impl Procfs {
    pub fn new(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    pub fn system() -> Self {
        Self::new("/proc")
    }
}

/// `pid (comm) state ppid pgrp …` → `(comm, ppid, pgrp)`. `comm` może
/// zawierać spacje i nawiasy, więc szukamy ostatniego `)`.
pub fn parse_stat(stat: &str) -> Option<(String, u32, u32)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let comm = stat.get(open + 1..close)?.to_string();
    let mut rest = stat.get(close + 1..)?.split_whitespace();
    let _state = rest.next()?;
    let ppid = rest.next()?.parse().ok()?;
    let pgid = rest.next()?.parse().ok()?;
    Some((comm, ppid, pgid))
}

impl ProcSource for Procfs {
    fn info(&self, pid: u32) -> Option<ProcInfo> {
        let dir = self.base.join(pid.to_string());
        let (comm, ppid, pgid) = parse_stat(&fs::read_to_string(dir.join("stat")).ok()?)?;
        let cmdline = fs::read(dir.join("cmdline"))
            .map(|b| {
                b.split(|c| *c == 0)
                    .filter(|a| !a.is_empty())
                    .map(|a| String::from_utf8_lossy(a).into_owned())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let cwd = fs::read_link(dir.join("cwd")).ok();
        Some(ProcInfo {
            pid,
            ppid,
            pgid,
            comm,
            cmdline,
            cwd,
        })
    }
}

/// Proces i jego przodkowie (bez PID 0), od najbliższego.
pub fn chain(src: &dyn ProcSource, pid: u32) -> Vec<ProcInfo> {
    let mut out: Vec<ProcInfo> = Vec::new();
    let mut cur = pid;
    while cur != 0 && out.len() < 64 {
        let Some(info) = src.info(cur) else { break };
        let next = info.ppid;
        out.push(info);
        if next == cur || out.iter().any(|p| p.pid == next) {
            break;
        }
        cur = next;
    }
    out
}

/// Czy w łańcuchu jest menedżer pakietów (lub inny ignorowany proces).
pub fn is_ignored(chain: &[ProcInfo], names: &[String]) -> bool {
    chain.iter().any(|p| {
        let argv0 = p
            .cmdline
            .split_whitespace()
            .next()
            .and_then(|a| a.rsplit('/').next())
            .unwrap_or("");
        names.iter().any(|n| p.comm == *n || argv0 == n)
    })
}

/// „Lider” sesji: najwyższy przodek w tej samej grupie procesów co proces
/// sprawczy (np. `make` dla `install` wywołanego z reguły Makefile).
pub fn leader(chain: &[ProcInfo]) -> Option<&ProcInfo> {
    let first = chain.first()?;
    chain.iter().take_while(|p| p.pgid == first.pgid).last()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;

    pub struct FakeProcs(pub HashMap<u32, ProcInfo>);

    impl FakeProcs {
        pub fn new(list: &[(u32, u32, u32, &str)]) -> Self {
            Self(
                list.iter()
                    .map(|&(pid, ppid, pgid, comm)| {
                        (
                            pid,
                            ProcInfo {
                                pid,
                                ppid,
                                pgid,
                                comm: comm.into(),
                                cmdline: comm.into(),
                                cwd: Some(PathBuf::from(format!("/home/u/src/{comm}-1.0"))),
                            },
                        )
                    })
                    .collect(),
            )
        }
    }

    impl ProcSource for FakeProcs {
        fn info(&self, pid: u32) -> Option<ProcInfo> {
            self.0.get(&pid).cloned()
        }
    }

    #[test]
    fn parses_stat_with_tricky_comm() {
        let s = "1234 (my (weird) prog) S 99 1200 1200 0 -1 4194560 100";
        assert_eq!(parse_stat(s), Some(("my (weird) prog".into(), 99, 1200)));
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn reads_own_process_from_real_proc() {
        let me = Procfs::system().info(std::process::id()).unwrap();
        assert_eq!(me.pid, std::process::id());
        assert!(!me.comm.is_empty());
        assert!(me.cwd.is_some());
        assert!(chain(&Procfs::system(), me.pid).len() >= 2);
    }

    #[test]
    fn chain_leader_and_ignore() {
        // systemd(1) → bash(80, pg 80) → sudo(90, pg 90) → make(100, pg 100) → sh(110) → install(120)
        let p = FakeProcs::new(&[
            (1, 0, 1, "systemd"),
            (80, 1, 80, "bash"),
            (90, 80, 90, "sudo"),
            (100, 90, 100, "make"),
            (110, 100, 100, "sh"),
            (120, 110, 100, "install"),
        ]);
        let c = chain(&p, 120);
        assert_eq!(
            c.iter().map(|x| x.pid).collect::<Vec<_>>(),
            vec![120, 110, 100, 90, 80, 1]
        );
        assert_eq!(leader(&c).unwrap().comm, "make");
        let ignore = vec!["pacman".to_string(), "makepkg".to_string()];
        assert!(!is_ignored(&c, &ignore));

        let p = FakeProcs::new(&[
            (1, 0, 1, "systemd"),
            (50, 1, 50, "pacman"),
            (60, 50, 50, "ldconfig"),
        ]);
        assert!(is_ignored(&chain(&p, 60), &ignore), "potomek pacmana");
        assert!(chain(&p, 999).is_empty());
    }
}
