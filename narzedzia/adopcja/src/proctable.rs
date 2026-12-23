//! Tablica procesów zasilana z proc connector (netlink `CN_PROC`).
//!
//! Zdarzenia fanotify są czytane z kolejki z opóźnieniem. Proces, który
//! zapisał plik (np. `install` wołany z `make`), często już nie istnieje,
//! gdy daemon je obsługuje, więc odczyt `/proc/<pid>` w chwili obsługi nie
//! daje ani polecenia, ani katalogu roboczego, ani przodków. Tablica
//! zapamiętuje te dane w chwili `fork`/`exec` i trzyma zakończone procesy
//! jeszcze przez [`EXITED_GRACE`].
//!
//! Tablica rozpoznaje też drzewo procesów menedżera pakietów: proces, który
//! wykonał `pacman` (lub inny z `ignore_processes`), i każdy jego potomek
//! dostają flagę dziedziczoną przy `fork`. Flaga zostaje, gdy potomek
//! (np. hak, który odłączył się jako demon) zostanie przepięty pod PID 1
//! i gdy pacman już się zakończył – czego nie da sprawdzanie `db.lck`
//! ani łańcucha przodków w chwili obsługi zdarzenia.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::procinfo::{self, ProcInfo, ProcSource};

/// Jak długo pamiętamy zakończony proces.
pub const EXITED_GRACE: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcEvent {
    /// Nowy proces (nie wątek): `child` jest potomkiem `parent` (TGID).
    Fork {
        parent: u32,
        child: u32,
    },
    Exec {
        pid: u32,
    },
    Exit {
        pid: u32,
    },
}

struct Entry {
    info: ProcInfo,
    exited: Option<Instant>,
    /// Proces z drzewa menedżera pakietów.
    ignored: bool,
}

pub struct ProcTable<'a> {
    live: &'a dyn ProcSource,
    ignore: Vec<String>,
    procs: RefCell<HashMap<u32, Entry>>,
}

impl<'a> ProcTable<'a> {
    pub fn new(live: &'a dyn ProcSource, ignore: &[String]) -> Self {
        Self {
            live,
            ignore: ignore.to_vec(),
            procs: RefCell::new(HashMap::new()),
        }
    }

    fn is_manager(&self, info: &ProcInfo) -> bool {
        procinfo::is_ignored(std::slice::from_ref(info), &self.ignore)
    }

    /// Wpis dla procesu nieznanego tablicy: flaga z łańcucha przodków w /proc.
    fn entry_from_live(&self, info: ProcInfo) -> Entry {
        let ignored = procinfo::is_ignored(&procinfo::chain(self.live, info.pid), &self.ignore);
        Entry {
            info,
            exited: None,
            ignored,
        }
    }

    pub fn apply(&self, ev: ProcEvent, now: Instant) {
        let mut procs = self.procs.borrow_mut();
        match ev {
            ProcEvent::Fork { parent, child } => {
                if !procs.contains_key(&parent)
                    && let Some(info) = self.live.info(parent)
                {
                    let e = self.entry_from_live(info);
                    procs.insert(parent, e);
                }
                let parent_entry = procs.get(&parent);
                let ignored = parent_entry.is_some_and(|e| e.ignored);
                // Po fork dziecko ma polecenie, katalog i grupę rodzica; jeśli
                // /proc dziecka jeszcze istnieje, jest dokładniejsze.
                let info = self.live.info(child).or_else(|| {
                    Some(ProcInfo {
                        pid: child,
                        ppid: parent,
                        ..parent_entry?.info.clone()
                    })
                });
                if let Some(mut info) = info {
                    info.ppid = parent;
                    let ignored = ignored || self.is_manager(&info);
                    procs.insert(
                        child,
                        Entry {
                            info,
                            exited: None,
                            ignored,
                        },
                    );
                }
            }
            ProcEvent::Exec { pid } => {
                // Nowe polecenie: odczyt od razu, póki proces żyje.
                if let Some(info) = self.live.info(pid) {
                    let entry = match procs.get(&pid) {
                        Some(old) => Entry {
                            ignored: old.ignored || self.is_manager(&info),
                            // Rodzic sprzed przepięcia pod PID 1 (łańcuch autorstwa).
                            info: ProcInfo {
                                ppid: if info.ppid == 1 {
                                    old.info.ppid
                                } else {
                                    info.ppid
                                },
                                ..info
                            },
                            exited: None,
                        },
                        None => self.entry_from_live(info),
                    };
                    procs.insert(pid, entry);
                }
            }
            ProcEvent::Exit { pid } => {
                if let Some(e) = procs.get_mut(&pid) {
                    e.exited = Some(now);
                }
            }
        }
    }

    /// Zapomina procesy zakończone dawniej niż [`EXITED_GRACE`].
    pub fn purge(&self, now: Instant) {
        self.procs.borrow_mut().retain(|_, e| {
            e.exited
                .is_none_or(|t| now.saturating_duration_since(t) <= EXITED_GRACE)
        });
    }

    /// Wczytuje wszystkie procesy z `/proc` (start daemona, utrata zdarzeń).
    pub fn seed(&self, pids: impl IntoIterator<Item = u32>) {
        for pid in pids {
            if let Some(info) = self.live.info(pid) {
                let e = self.entry_from_live(info);
                self.procs.borrow_mut().insert(pid, e);
            }
        }
    }
}

impl ProcSource for ProcTable<'_> {
    fn info(&self, pid: u32) -> Option<ProcInfo> {
        if let Some(e) = self.procs.borrow().get(&pid) {
            return Some(e.info.clone());
        }
        let info = self.live.info(pid)?;
        let e = self.entry_from_live(info.clone());
        self.procs.borrow_mut().insert(pid, e);
        Some(info)
    }

    fn in_ignored_tree(&self, pid: u32) -> Option<bool> {
        self.info(pid)?;
        self.procs.borrow().get(&pid).map(|e| e.ignored)
    }
}

/// PID-y wszystkich procesów w `/proc`.
pub fn proc_pids() -> Vec<u32> {
    std::fs::read_dir("/proc")
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

const NLMSG_HDRLEN: usize = 16;
const CN_MSG_LEN: usize = 20;
const NLMSG_DONE: u16 = 3;
const CN_IDX_PROC: u32 = 1;
const CN_VAL_PROC: u32 = 1;
const PROC_CN_MCAST_LISTEN: u32 = 1;
const PROC_EVENT_FORK: u32 = 0x1;
const PROC_EVENT_EXEC: u32 = 0x2;
const PROC_EVENT_EXIT: u32 = 0x8000_0000;

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

/// Jedno `struct proc_event` (what, cpu, timestamp, unia od bajtu 16).
fn proc_event(ev: &[u8]) -> Option<ProcEvent> {
    let d = |i: usize| u32_at(ev, 16 + 4 * i);
    match u32_at(ev, 0)? {
        PROC_EVENT_FORK => {
            let (parent_tgid, child_pid, child_tgid) = (d(1)?, d(2)?, d(3)?);
            // child_pid != child_tgid: nowy wątek istniejącego procesu.
            (child_pid == child_tgid).then_some(ProcEvent::Fork {
                parent: parent_tgid,
                child: child_tgid,
            })
        }
        PROC_EVENT_EXEC => Some(ProcEvent::Exec { pid: d(1)? }),
        PROC_EVENT_EXIT => {
            let (pid, tgid) = (d(0)?, d(1)?);
            (pid == tgid).then_some(ProcEvent::Exit { pid: tgid })
        }
        _ => None,
    }
}

/// Wiadomości proc connector z bufora `recv` (może ich być kilka).
pub fn parse_cn_proc(buf: &[u8]) -> Vec<ProcEvent> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while let Some(len) = u32_at(buf, off).map(|l| l as usize) {
        if len < NLMSG_HDRLEN + CN_MSG_LEN || len > buf.len() - off {
            break;
        }
        let msg = &buf[off..off + len];
        let cn = &msg[NLMSG_HDRLEN..];
        let data_len = u16_at(cn, 16).unwrap_or(0) as usize;
        if u32_at(cn, 0) == Some(CN_IDX_PROC)
            && u32_at(cn, 4) == Some(CN_VAL_PROC)
            && let Some(ev) = cn.get(CN_MSG_LEN..CN_MSG_LEN + data_len)
            && let Some(ev) = proc_event(ev)
        {
            out.push(ev);
        }
        off += len.next_multiple_of(4);
    }
    out
}

/// Wiadomość `PROC_CN_MCAST_LISTEN` (subskrypcja zdarzeń).
pub fn subscribe_message(pid: u32) -> Vec<u8> {
    let mut m = Vec::with_capacity(NLMSG_HDRLEN + CN_MSG_LEN + 4);
    m.extend_from_slice(&((NLMSG_HDRLEN + CN_MSG_LEN + 4) as u32).to_ne_bytes());
    m.extend_from_slice(&NLMSG_DONE.to_ne_bytes());
    m.extend_from_slice(&0u16.to_ne_bytes()); // flags
    m.extend_from_slice(&0u32.to_ne_bytes()); // seq
    m.extend_from_slice(&pid.to_ne_bytes());
    m.extend_from_slice(&CN_IDX_PROC.to_ne_bytes());
    m.extend_from_slice(&CN_VAL_PROC.to_ne_bytes());
    m.extend_from_slice(&0u32.to_ne_bytes()); // seq
    m.extend_from_slice(&0u32.to_ne_bytes()); // ack
    m.extend_from_slice(&4u16.to_ne_bytes()); // len
    m.extend_from_slice(&0u16.to_ne_bytes()); // flags
    m.extend_from_slice(&PROC_CN_MCAST_LISTEN.to_ne_bytes());
    m
}

/// Gniazdo proc connector (wymaga roota / `CAP_NET_ADMIN`).
pub struct Connector {
    fd: std::os::fd::OwnedFd,
}

impl Connector {
    pub fn open() -> std::io::Result<Self> {
        use rustix::net::{
            AddressFamily, SendFlags, SocketFlags, SocketType, netlink, send, socket_with,
        };
        let fd = socket_with(
            AddressFamily::NETLINK,
            SocketType::DGRAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            Some(netlink::CONNECTOR),
        )?;
        let pid = std::process::id();
        rustix::net::bind(&fd, &netlink::SocketAddrNetlink::new(pid, CN_IDX_PROC))?;
        send(&fd, &subscribe_message(pid), SendFlags::empty())?;
        Ok(Self { fd })
    }

    pub fn fd(&self) -> std::os::fd::BorrowedFd<'_> {
        use std::os::fd::AsFd;
        self.fd.as_fd()
    }

    /// Odbiera wszystkie oczekujące zdarzenia. `Err(ENOBUFS)` = utrata zdarzeń.
    pub fn drain(&self, buf: &mut [u8], out: &mut Vec<ProcEvent>) -> std::io::Result<()> {
        use rustix::io::Errno;
        use rustix::net::{RecvFlags, recv};
        loop {
            match recv(&self.fd, &mut *buf, RecvFlags::empty()) {
                Ok((0, _)) => return Ok(()),
                Ok((n, _)) => out.extend(parse_cn_proc(&buf[..n.min(buf.len())])),
                Err(Errno::AGAIN | Errno::INTR) => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procinfo::tests::FakeProcs;
    use crate::procinfo::{chain, leader};

    /// Prawdziwy /proc, z którego procesy znikają.
    struct Vanishing(RefCell<FakeProcs>);

    impl ProcSource for Vanishing {
        fn info(&self, pid: u32) -> Option<ProcInfo> {
            self.0.borrow().info(pid)
        }
    }

    fn tree() -> Vanishing {
        Vanishing(RefCell::new(FakeProcs::new(&[
            (1, 0, 1, "systemd"),
            (80, 1, 80, "bash"),
            (100, 80, 100, "make"),
            (120, 100, 100, "install"),
        ])))
    }

    #[test]
    fn exited_writer_is_still_attributed() {
        let live = tree();
        let table = ProcTable::new(&live, &[]);
        let t0 = Instant::now();
        for pid in [1, 80, 100] {
            table.apply(ProcEvent::Exec { pid }, t0);
        }
        table.apply(
            ProcEvent::Fork {
                parent: 100,
                child: 120,
            },
            t0,
        );
        table.apply(ProcEvent::Exec { pid: 120 }, t0);
        // `install` i `make` kończą się, zanim daemon odczyta zdarzenie fanotify.
        live.0.borrow_mut().0.remove(&120);
        live.0.borrow_mut().0.remove(&100);
        table.apply(ProcEvent::Exit { pid: 120 }, t0);
        table.apply(ProcEvent::Exit { pid: 100 }, t0);

        let c = chain(&table, 120);
        assert_eq!(
            c.iter().map(|p| p.comm.as_str()).collect::<Vec<_>>(),
            ["install", "make", "bash", "systemd"]
        );
        assert_eq!(leader(&c).unwrap().comm, "make");
        assert!(leader(&c).unwrap().cwd.is_some());

        table.purge(t0 + EXITED_GRACE + Duration::from_secs(1));
        assert!(
            table.info(120).is_none(),
            "zakończone procesy są w końcu zapominane"
        );
        assert!(table.info(80).is_some(), "żyjące zostają");
    }

    #[test]
    fn fork_copies_parent_until_exec() {
        let live = tree();
        let table = ProcTable::new(&live, &[]);
        let t0 = Instant::now();
        table.apply(ProcEvent::Exec { pid: 100 }, t0);
        // Dziecko znika, zanim ktokolwiek przeczyta jego /proc.
        live.0.borrow_mut().0.remove(&120);
        table.apply(
            ProcEvent::Fork {
                parent: 100,
                child: 120,
            },
            t0,
        );
        let child = table.info(120).expect("dziecko z danych rodzica");
        assert_eq!((child.pid, child.ppid, child.pgid), (120, 100, 100));
        assert_eq!(child.comm, "make");
    }

    fn cn_msg(what: u32, data: &[u32]) -> Vec<u8> {
        let mut ev = Vec::new();
        ev.extend_from_slice(&what.to_ne_bytes());
        ev.extend_from_slice(&0u32.to_ne_bytes()); // cpu
        ev.extend_from_slice(&0u64.to_ne_bytes()); // timestamp
        for d in data {
            ev.extend_from_slice(&d.to_ne_bytes());
        }
        let mut cn = Vec::new();
        cn.extend_from_slice(&1u32.to_ne_bytes()); // CN_IDX_PROC
        cn.extend_from_slice(&1u32.to_ne_bytes()); // CN_VAL_PROC
        cn.extend_from_slice(&0u32.to_ne_bytes());
        cn.extend_from_slice(&0u32.to_ne_bytes());
        cn.extend_from_slice(&(ev.len() as u16).to_ne_bytes());
        cn.extend_from_slice(&0u16.to_ne_bytes());
        cn.extend(ev);
        let mut nl = Vec::new();
        nl.extend_from_slice(&((16 + cn.len()) as u32).to_ne_bytes());
        nl.extend_from_slice(&3u16.to_ne_bytes()); // NLMSG_DONE
        nl.extend_from_slice(&0u16.to_ne_bytes());
        nl.extend_from_slice(&0u32.to_ne_bytes());
        nl.extend_from_slice(&0u32.to_ne_bytes());
        nl.extend(cn);
        while nl.len() % 4 != 0 {
            nl.push(0);
        }
        nl
    }

    #[test]
    fn parses_fork_exec_exit_and_skips_threads() {
        let mut buf = cn_msg(1, &[100, 100, 120, 120]); // fork procesu
        buf.extend(cn_msg(1, &[100, 100, 121, 100])); // nowy wątek – pomijamy
        buf.extend(cn_msg(2, &[120, 120])); // exec
        buf.extend(cn_msg(0x8000_0000, &[121, 100, 0, 0, 0, 0])); // koniec wątku
        buf.extend(cn_msg(0x8000_0000, &[120, 120, 0, 17, 100, 100])); // koniec procesu
        buf.extend(cn_msg(0x4, &[1, 1, 0, 0])); // PROC_EVENT_UID – nieistotne
        assert_eq!(
            parse_cn_proc(&buf),
            [
                ProcEvent::Fork {
                    parent: 100,
                    child: 120
                },
                ProcEvent::Exec { pid: 120 },
                ProcEvent::Exit { pid: 120 },
            ]
        );
        assert!(parse_cn_proc(&buf[..20]).is_empty(), "ucięta wiadomość");
    }

    /// Prawdziwy proc connector: widać exec procesu potomnego.
    #[test]
    #[ignore = "wymaga roota (proc connector, CAP_NET_ADMIN) – patrz TESTY-VM.md"]
    fn real_connector_reports_exec_of_a_child() {
        let c = Connector::open().expect("Connector::open (root?)");
        let child = std::process::Command::new("/bin/true").spawn().unwrap();
        let pid = child.id();
        let mut child = child;
        child.wait().unwrap();
        let mut buf = vec![0u8; 16 * 1024];
        let mut evs = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !evs.contains(&ProcEvent::Exit { pid }) {
            c.drain(&mut buf, &mut evs).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(evs.contains(&ProcEvent::Exec { pid }), "{evs:?}");
        assert!(evs.contains(&ProcEvent::Exit { pid }), "{evs:?}");
    }

    #[test]
    fn subscription_message_layout() {
        let m = subscribe_message(42);
        assert_eq!(m.len(), 16 + 20 + 4);
        assert_eq!(u32::from_ne_bytes(m[0..4].try_into().unwrap()), 40);
        assert_eq!(u16::from_ne_bytes(m[4..6].try_into().unwrap()), 3);
        assert_eq!(u32::from_ne_bytes(m[12..16].try_into().unwrap()), 42);
        assert_eq!(u32::from_ne_bytes(m[16..20].try_into().unwrap()), 1);
        assert_eq!(u32::from_ne_bytes(m[20..24].try_into().unwrap()), 1);
        assert_eq!(u16::from_ne_bytes(m[32..34].try_into().unwrap()), 4);
        assert_eq!(u32::from_ne_bytes(m[36..40].try_into().unwrap()), 1);
    }
}
