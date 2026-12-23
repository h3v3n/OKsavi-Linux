//! Warstwa wywołań zewnętrznych. Każde polecenie systemowe (`btrfs`,
//! `systemd-nspawn`, `pacman`, `systemctl`, `journalctl`, …) przechodzi przez
//! [`Runner`]; w testach zastępuje go [`crate::testing::FakeRunner`].

use std::fmt;
use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use crate::shell;

/// Ile bajtów wyjścia (osobno stdout i stderr) zachowujemy.
pub const OUTPUT_CAP: usize = 16 << 20;
const POLL: Duration = Duration::from_millis(20);
const KILL_GRACE: Duration = Duration::from_secs(10);

/// Opis polecenia do uruchomienia.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CmdSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub timeout: Option<Duration>,
    /// Polecenie sprzątające: wykonuje się także po przerwaniu (Ctrl+C).
    pub cleanup: bool,
}

impl CmdSpec {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }

    pub fn arg(mut self, a: impl Into<String>) -> Self {
        self.args.push(a.into());
        self
    }

    pub fn args<I, S>(mut self, it: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(it.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }

    pub fn timeout(mut self, t: Duration) -> Self {
        self.timeout = Some(t);
        self
    }

    pub fn cleanup(mut self) -> Self {
        self.cleanup = true;
        self
    }

    /// Czytelna, zacytowana forma polecenia (do logów i dopasowań w testach).
    pub fn display(&self) -> String {
        let mut words = Vec::with_capacity(self.args.len() + 1);
        words.push(self.program.clone());
        words.extend(self.args.iter().cloned());
        shell::join(&words)
    }
}

/// Wynik zakończonego polecenia.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CmdOutput {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub elapsed: Duration,
}

impl CmdOutput {
    pub fn ok(stdout: impl Into<String>) -> Self {
        Self::exit(0, stdout, "")
    }

    pub fn exit(code: i32, stdout: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self {
            code: Some(code),
            stdout: stdout.into(),
            stderr: stderr.into(),
            ..Self::default()
        }
    }

    pub fn killed(signal: i32) -> Self {
        Self {
            signal: Some(signal),
            ..Self::default()
        }
    }

    pub fn success(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }

    pub fn status_text(&self) -> String {
        if self.timed_out {
            "przekroczony limit czasu".into()
        } else if let Some(s) = self.signal {
            format!("zabity sygnałem {s}")
        } else if let Some(c) = self.code {
            format!("kod wyjścia {c}")
        } else {
            "nieznany status".into()
        }
    }

    /// Błąd z końcówką stderr, jeśli polecenie się nie powiodło.
    pub fn check(self, spec: &CmdSpec) -> Result<Self> {
        if self.success() {
            return Ok(self);
        }
        let tail = tail_lines(&self.stderr, 8);
        let tail = if tail.is_empty() {
            tail_lines(&self.stdout, 8)
        } else {
            tail
        };
        bail!(
            "polecenie `{}` nie powiodło się ({}){}{}",
            spec.display(),
            self.status_text(),
            if tail.is_empty() { "" } else { ":\n" },
            tail
        )
    }
}

/// Uwaga systemd-nspawn (od wersji 262) wypisywana przy każdym uruchomieniu.
const NSPAWN_NOTE: &str = "Note: in a future version of systemd-nspawn";

/// Ostatnie `n` niepustych linii tekstu.
pub fn tail_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with(NSPAWN_NOTE))
        .collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Błąd oznaczający przerwanie przez użytkownika (SIGINT/SIGTERM).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupted;

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("przerwano (Ctrl+C / SIGTERM)")
    }
}

impl std::error::Error for Interrupted {}

pub fn is_interrupted(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<Interrupted>().is_some())
}

/// Wykonawca poleceń.
pub trait Runner {
    /// Uruchamia polecenie i czeka na koniec (z limitem czasu ze `spec`).
    fn run(&self, spec: &CmdSpec) -> Result<CmdOutput>;
    /// Uruchamia polecenie w tle (np. rozruch kontenera).
    fn spawn(&self, spec: &CmdSpec) -> Result<Box<dyn Background>>;
}

/// Proces działający w tle.
pub trait Background {
    fn is_running(&mut self) -> bool;
    /// Czeka najwyżej `timeout`; `None`, gdy proces dalej działa.
    fn wait_for(&mut self, timeout: Duration) -> Result<Option<CmdOutput>>;
    /// SIGTERM do grupy procesów, po `grace` SIGKILL; zwraca zebrane wyjście.
    fn terminate(&mut self, grace: Duration) -> Result<CmdOutput>;
}

/// Prawdziwy wykonawca. Dzieci dostają własną grupę procesów, żeby Ctrl+C
/// z terminala nie zabijało ich po cichu — przerwanie obsługujemy sami.
#[derive(Debug, Clone)]
pub struct SystemRunner {
    interrupt: Arc<AtomicBool>,
}

impl SystemRunner {
    pub fn new(interrupt: Arc<AtomicBool>) -> Self {
        Self { interrupt }
    }

    fn interrupted(&self) -> bool {
        self.interrupt.load(Ordering::SeqCst)
    }
}

impl Runner for SystemRunner {
    fn run(&self, spec: &CmdSpec) -> Result<CmdOutput> {
        if !spec.cleanup && self.interrupted() {
            return Err(Interrupted.into());
        }
        let mut p = Proc::start(spec)?;
        let deadline = spec.timeout.map(|t| p.start + t);
        loop {
            if let Some(st) = p.child.try_wait()? {
                return Ok(p.collect(st, false));
            }
            if !spec.cleanup && self.interrupted() {
                let st = p.kill(KILL_GRACE)?;
                let _ = p.collect(st, false);
                return Err(Interrupted.into());
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                let st = p.kill(KILL_GRACE)?;
                return Ok(p.collect(st, true));
            }
            thread::sleep(POLL);
        }
    }

    fn spawn(&self, spec: &CmdSpec) -> Result<Box<dyn Background>> {
        if !spec.cleanup && self.interrupted() {
            return Err(Interrupted.into());
        }
        Ok(Box::new(SystemBackground {
            proc: Proc::start(spec)?,
            status: None,
        }))
    }
}

struct Proc {
    child: Child,
    start: Instant,
    out: Arc<Mutex<Vec<u8>>>,
    err: Arc<Mutex<Vec<u8>>>,
    readers: Vec<JoinHandle<()>>,
}

fn reader(mut r: impl Read + Send + 'static, buf: Arc<Mutex<Vec<u8>>>) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
                    let room = OUTPUT_CAP.saturating_sub(b.len());
                    b.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
    })
}

fn take(buf: &Arc<Mutex<Vec<u8>>>) -> String {
    let b = buf.lock().unwrap_or_else(|e| e.into_inner());
    String::from_utf8_lossy(&b).into_owned()
}

impl Proc {
    fn start(spec: &CmdSpec) -> Result<Self> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("nie można uruchomić `{}`", spec.program))?;
        let out = Arc::new(Mutex::new(Vec::new()));
        let err = Arc::new(Mutex::new(Vec::new()));
        let mut readers = Vec::new();
        if let Some(s) = child.stdout.take() {
            readers.push(reader(s, out.clone()));
        }
        if let Some(s) = child.stderr.take() {
            readers.push(reader(s, err.clone()));
        }
        Ok(Self {
            child,
            start: Instant::now(),
            out,
            err,
            readers,
        })
    }

    fn signal_group(&self, sig: Signal) {
        if let Ok(pid) = i32::try_from(self.child.id()) {
            let _ = killpg(Pid::from_raw(pid), sig);
        }
    }

    fn kill(&mut self, grace: Duration) -> Result<ExitStatus> {
        self.signal_group(Signal::SIGTERM);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if let Some(st) = self.child.try_wait()? {
                self.signal_group(Signal::SIGKILL);
                return Ok(st);
            }
            thread::sleep(POLL);
        }
        self.signal_group(Signal::SIGKILL);
        let _ = self.child.kill();
        Ok(self.child.wait()?)
    }

    /// Zbiera wyjście; na czytelników czeka krótko, bo potomek-sierota mógł
    /// odziedziczyć potoki.
    fn collect(&mut self, st: ExitStatus, timed_out: bool) -> CmdOutput {
        let deadline = Instant::now() + Duration::from_secs(2);
        for h in self.readers.drain(..) {
            while !h.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
        CmdOutput {
            code: st.code(),
            signal: st.signal(),
            stdout: take(&self.out),
            stderr: take(&self.err),
            timed_out,
            elapsed: self.start.elapsed(),
        }
    }
}

struct SystemBackground {
    proc: Proc,
    status: Option<ExitStatus>,
}

impl SystemBackground {
    fn poll(&mut self) -> Result<Option<ExitStatus>> {
        if self.status.is_none() {
            self.status = self.proc.child.try_wait()?;
        }
        Ok(self.status)
    }
}

impl Background for SystemBackground {
    fn is_running(&mut self) -> bool {
        matches!(self.poll(), Ok(None))
    }

    fn wait_for(&mut self, timeout: Duration) -> Result<Option<CmdOutput>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(st) = self.poll()? {
                return Ok(Some(self.proc.collect(st, false)));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            thread::sleep(POLL);
        }
    }

    fn terminate(&mut self, grace: Duration) -> Result<CmdOutput> {
        let st = match self.poll()? {
            Some(st) => st,
            None => {
                let st = self.proc.kill(grace)?;
                self.status = Some(st);
                st
            }
        };
        Ok(self.proc.collect(st, false))
    }
}

impl Drop for SystemBackground {
    fn drop(&mut self) {
        if matches!(self.poll(), Ok(None)) {
            let _ = self.proc.kill(Duration::from_secs(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner() -> (SystemRunner, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        (SystemRunner::new(flag.clone()), flag)
    }

    fn sh(script: &str) -> CmdSpec {
        CmdSpec::new("sh").arg("-c").arg(script)
    }

    #[test]
    fn captures_output_and_code() {
        let (r, _) = runner();
        let o = r.run(&sh("echo hi; echo err >&2; exit 3")).unwrap();
        assert_eq!(o.code, Some(3));
        assert_eq!(o.stdout, "hi\n");
        assert_eq!(o.stderr, "err\n");
        assert!(!o.success());
        let e = o.check(&sh("x")).unwrap_err().to_string();
        assert!(e.contains("kod wyjścia 3") && e.contains("err"), "{e}");
    }

    #[test]
    fn env_is_passed() {
        let (r, _) = runner();
        let o = r
            .run(&sh("printf %s \"$DUBLER_X\"").env("DUBLER_X", "42"))
            .unwrap();
        assert_eq!(o.stdout, "42");
    }

    #[test]
    fn reports_signal() {
        let (r, _) = runner();
        // SIGUSR1 kończy proces bez zrzutu pamięci (bez wpisów coredump na hoście).
        let o = r.run(&sh("kill -USR1 $$")).unwrap();
        assert_eq!(o.signal, Some(10));
        assert_eq!(o.code, None);
        assert!(o.status_text().contains("10"));
    }

    #[test]
    fn enforces_timeout() {
        let (r, _) = runner();
        let start = Instant::now();
        let o = r
            .run(&sh("sleep 30").timeout(Duration::from_millis(200)))
            .unwrap();
        assert!(o.timed_out);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn interrupt_aborts_but_cleanup_runs() {
        let (r, flag) = runner();
        flag.store(true, Ordering::SeqCst);
        let e = r.run(&sh("true")).unwrap_err();
        assert!(is_interrupted(&e));
        assert!(r.spawn(&sh("true")).is_err());
        let o = r.run(&sh("echo ok").cleanup()).unwrap();
        assert_eq!(o.stdout, "ok\n");
    }

    #[test]
    fn interrupt_kills_running_process() {
        let (r, flag) = runner();
        let f2 = flag.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            f2.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        let e = r.run(&sh("sleep 30")).unwrap_err();
        t.join().unwrap();
        assert!(is_interrupted(&e));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn background_wait_and_terminate() {
        let (r, _) = runner();
        let mut bg = r.spawn(&sh("echo start; exec sleep 30")).unwrap();
        assert!(bg.is_running());
        assert!(bg.wait_for(Duration::from_millis(100)).unwrap().is_none());
        let o = bg.terminate(Duration::from_secs(2)).unwrap();
        assert_eq!(o.signal, Some(15));
        assert_eq!(o.stdout, "start\n");
        assert!(!bg.is_running());

        let mut done = r.spawn(&sh("exit 4")).unwrap();
        let o = done.wait_for(Duration::from_secs(5)).unwrap().unwrap();
        assert_eq!(o.code, Some(4));
    }

    #[test]
    fn missing_program_is_error() {
        let (r, _) = runner();
        assert!(r.run(&CmdSpec::new("/nonexistent/dubler-x")).is_err());
    }

    #[test]
    fn display_quotes() {
        let s = CmdSpec::new("pacman").args(["-S", "a b"]);
        assert_eq!(s.display(), "pacman -S 'a b'");
    }

    #[test]
    fn nspawn_deprecation_note_is_not_quoted() {
        let s = "Note: in a future version of systemd-nspawn the default set …\nerror: prawdziwy błąd\n";
        assert_eq!(tail_lines(s, 5), "error: prawdziwy błąd");
    }
}
