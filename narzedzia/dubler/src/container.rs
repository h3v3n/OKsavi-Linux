//! `systemd-nspawn`: wykonywanie poleceń w kopii i rozruch kontenera
//! (`-b`) z kontrolą jednostek, journala i czasu rozruchu.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::journal::{self, JournalEntry};
use crate::runner::{Background, CmdSpec, Runner, tail_lines};

const QUERY_TIMEOUT: Duration = Duration::from_secs(60);
const MACHINECTL_TIMEOUT: Duration = Duration::from_secs(30);
const CONSOLE_TAIL: usize = 40;

/// Opcje uruchamiania pojedynczego polecenia w kopii (bez rozruchu).
#[derive(Debug, Clone, Default)]
pub struct ExecOpts {
    pub binds: Vec<String>,
    pub overlays: Vec<String>,
    pub user: Option<String>,
    pub env: Vec<(String, String)>,
    pub private_network: bool,
    pub timeout: Option<Duration>,
    /// Zostań w jednostce, z której uruchomiono nspawn (scope od `systemd-run`), zamiast
    /// zakładać własną – inaczej zrzut pamięci dostaje inny `COREDUMP_UNIT`.
    pub keep_unit: bool,
}

pub fn exec_spec(root: &Path, opts: &ExecOpts, cmd: &[String]) -> CmdSpec {
    let mut s = CmdSpec::new("systemd-nspawn").args([
        "--quiet",
        "--pipe",
        "--register=no",
        "--as-pid2",
        "--link-journal=no",
    ]);
    if opts.keep_unit {
        s = s.arg("--keep-unit");
    }
    s = s.arg(format!("--directory={}", root.display()));
    for b in &opts.binds {
        s = s.arg(format!("--bind={b}"));
    }
    for o in &opts.overlays {
        s = s.arg(format!("--overlay={o}"));
    }
    if let Some(u) = &opts.user {
        s = s.arg(format!("--user={u}"));
    }
    for (k, v) in &opts.env {
        s = s.arg(format!("--setenv={k}={v}"));
    }
    if opts.private_network {
        s = s.arg("--private-network");
    } else {
        // Kopia jest jednorazowa, więc wolno podmienić jej /etc/resolv.conf na treść z hosta.
        s = s.arg("--resolv-conf=replace-host");
    }
    s = s.arg("--").args(cmd.iter().cloned());
    if let Some(t) = opts.timeout {
        s = s.timeout(t);
    }
    s
}

#[derive(Debug, Clone)]
pub struct BootOpts {
    pub machine: String,
    pub private_network: bool,
    pub boot_timeout: Duration,
    pub shutdown_timeout: Duration,
    /// Odstęp między próbami połączenia z jeszcze niezarejestrowaną maszyną.
    pub poll: Duration,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootResult {
    /// Stan z `systemctl is-system-running` (albo opis porażki).
    pub state: String,
    /// Czy system osiągnął `running` lub `degraded`.
    pub reached: bool,
    pub failed_units: Vec<String>,
    pub journal_errors: Vec<JournalEntry>,
    pub boot_time_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub console_tail: Vec<String>,
}

pub fn boot_spec(root: &Path, opts: &BootOpts) -> CmdSpec {
    let mut s = CmdSpec::new("systemd-nspawn")
        .args([
            "--quiet",
            "--boot",
            "--register=yes",
            "--link-journal=no",
            "--console=read-only",
        ])
        .arg(format!("--directory={}", root.display()))
        .arg(format!("--machine={}", opts.machine));
    if opts.private_network {
        s = s.arg("--private-network");
    }
    s
}

/// Uruchamia kopię, czeka na ustabilizowanie się systemu, zbiera wyniki
/// i zawsze zamyka kontener (także po błędzie i przerwaniu).
pub fn boot(runner: &dyn Runner, root: &Path, opts: &BootOpts) -> Result<BootResult> {
    let mut bg = runner.spawn(&boot_spec(root, opts))?;
    let observed = observe(runner, bg.as_mut(), opts);
    let console = shutdown(runner, bg.as_mut(), opts);
    let mut r = observed?;
    r.console_tail = tail_lines(&console, CONSOLE_TAIL)
        .lines()
        .map(str::to_string)
        .collect();
    Ok(r)
}

fn systemctl(machine: &str) -> CmdSpec {
    CmdSpec::new("systemctl").arg(format!("--machine={machine}"))
}

fn observe(runner: &dyn Runner, bg: &mut dyn Background, opts: &BootOpts) -> Result<BootResult> {
    let deadline = Instant::now() + opts.boot_timeout;
    let mut r = BootResult::default();
    loop {
        if !bg.is_running() {
            r.state = "kontener zakończył działanie podczas rozruchu".into();
            return Ok(r);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            if r.state.is_empty() {
                r.state = "brak odpowiedzi (limit czasu rozruchu)".into();
            }
            break;
        }
        let spec = systemctl(&opts.machine)
            .args(["is-system-running", "--wait"])
            .timeout(remaining);
        let out = runner.run(&spec)?;
        if let Some(st) = parse_state(&out.stdout) {
            r.state = st.to_string();
            if is_settled(st) {
                break;
            }
        }
        if out.timed_out {
            if r.state.is_empty() {
                r.state = "brak odpowiedzi (limit czasu rozruchu)".into();
            }
            break;
        }
        thread::sleep(opts.poll.min(remaining));
    }
    r.reached = matches!(r.state.as_str(), "running" | "degraded");

    let m = &opts.machine;
    let failed = systemctl(m)
        .args(["--failed", "--plain", "--no-legend", "--no-pager"])
        .timeout(QUERY_TIMEOUT);
    match runner.run(&failed)?.check(&failed) {
        Ok(o) => r.failed_units = parse_failed_units(&o.stdout),
        Err(e) if r.reached => r.notes.push(format!("lista nieudanych jednostek: {e:#}")),
        Err(_) => {}
    }
    let jspec = CmdSpec::new("journalctl")
        .arg(format!("--machine={m}"))
        .args(["-b", "-p", "err", "-o", "json", "--no-pager"])
        .timeout(QUERY_TIMEOUT);
    match runner.run(&jspec)?.check(&jspec) {
        Ok(o) => r.journal_errors = journal::parse_json_lines(&o.stdout),
        Err(e) if r.reached => r.notes.push(format!("journal: {e:#}")),
        Err(_) => {}
    }
    if r.reached {
        let aspec = CmdSpec::new("systemd-analyze")
            .arg(format!("--machine={m}"))
            .arg("time")
            .timeout(QUERY_TIMEOUT);
        let o = runner.run(&aspec)?;
        r.boot_time_ms = if o.success() {
            parse_analyze_time(&o.stdout)
        } else {
            None
        };
    }
    Ok(r)
}

/// Grzecznie (`machinectl poweroff`), potem siłowo; zwraca konsolę kontenera.
fn shutdown(runner: &dyn Runner, bg: &mut dyn Background, opts: &BootOpts) -> String {
    let text = |o: crate::runner::CmdOutput| format!("{}{}", o.stdout, o.stderr);
    if bg.is_running() {
        for (verb, wait) in [
            ("poweroff", opts.shutdown_timeout),
            ("terminate", Duration::from_secs(15)),
        ] {
            let spec = CmdSpec::new("machinectl")
                .args([verb, opts.machine.as_str()])
                .timeout(MACHINECTL_TIMEOUT)
                .cleanup();
            let _ = runner.run(&spec);
            if let Ok(Some(o)) = bg.wait_for(wait) {
                return text(o);
            }
        }
    }
    bg.terminate(Duration::from_secs(10))
        .map(text)
        .unwrap_or_default()
}

const STATES: [&str; 8] = [
    "initializing",
    "starting",
    "running",
    "degraded",
    "maintenance",
    "stopping",
    "offline",
    "unknown",
];

pub fn parse_state(stdout: &str) -> Option<&'static str> {
    let first = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    STATES.iter().copied().find(|s| *s == first)
}

fn is_settled(state: &str) -> bool {
    matches!(state, "running" | "degraded" | "maintenance" | "stopping")
}

/// `systemctl --failed --plain --no-legend`: pierwsza kolumna to nazwa jednostki.
pub fn parse_failed_units(stdout: &str) -> Vec<String> {
    let mut v: Vec<String> = stdout
        .lines()
        .filter_map(|l| {
            let l = l.trim().trim_start_matches(['●', '*', '×']).trim_start();
            let unit = l.split_whitespace().next()?;
            unit.contains('.').then(|| unit.to_string())
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Czas rozruchu z `systemd-analyze time` w milisekundach.
pub fn parse_analyze_time(stdout: &str) -> Option<u64> {
    let line = stdout.lines().find(|l| l.contains("Startup finished in"))?;
    let part = match line.rfind(" = ") {
        Some(i) => &line[i + 3..],
        None => {
            let rest = &line[line.find("finished in ")? + "finished in ".len()..];
            rest.split(" (").next().unwrap_or(rest)
        }
    };
    parse_duration_ms(part)
}

/// Czas w formacie systemd, np. `1min 2.345s`, `523ms`, `1h 2min`.
pub fn parse_duration_ms(s: &str) -> Option<u64> {
    let mut total = 0f64;
    let mut any = false;
    for tok in s.split_whitespace() {
        let tok = tok.trim_end_matches('.');
        let split = tok
            .find(|c: char| c.is_ascii_alphabetic())
            .unwrap_or(tok.len());
        let (num, unit) = tok.split_at(split);
        let Ok(n) = num.parse::<f64>() else { break };
        let mult = match unit {
            "us" | "µs" => 0.001,
            "ms" => 1.0,
            "s" | "" => 1000.0,
            "min" => 60_000.0,
            "h" => 3_600_000.0,
            "d" => 86_400_000.0,
            _ => break,
        };
        total += n * mult;
        any = true;
    }
    any.then(|| total.round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::CmdOutput;
    use crate::testing::{FakeRunner, FakeSpawn};
    use std::path::PathBuf;

    fn opts() -> BootOpts {
        BootOpts {
            machine: "dubler-1".into(),
            private_network: true,
            boot_timeout: Duration::from_secs(5),
            shutdown_timeout: Duration::from_secs(5),
            poll: Duration::from_millis(1),
        }
    }

    /// `passive` nie podpina konsoli – wyjście kontenera ginie i ogon konsoli
    /// w raporcie jest pusty. `read-only` przekazuje wyjście, a nie daje
    /// kontenerowi wejścia z terminala hosta.
    #[test]
    fn boot_console_is_read_only() {
        let s = boot_spec(&PathBuf::from("/snap/1"), &opts());
        assert!(
            s.args.iter().any(|a| a == "--console=read-only"),
            "{}",
            s.display()
        );
        assert!(!s.display().contains("--console=passive"));
    }

    /// Na systemie z systemd-resolved `/etc/resolv.conf` kopii to dowiązanie do pustego
    /// `/run`, więc bez tej opcji `pacman -Sy` w kopii nie rozwiązuje żadnej nazwy.
    #[test]
    fn pacman_in_the_copy_gets_working_dns() {
        let cmd = ["pacman".to_string(), "-Sy".to_string()];
        let net = exec_spec(Path::new("/snap/1"), &ExecOpts::default(), &cmd);
        assert!(
            net.display().contains("--resolv-conf=replace-host"),
            "{}",
            net.display()
        );
        let offline = ExecOpts {
            private_network: true,
            ..Default::default()
        };
        let s = exec_spec(Path::new("/snap/1"), &offline, &cmd);
        assert!(!s.display().contains("--resolv-conf"));
    }

    #[test]
    fn exec_spec_layout() {
        let o = ExecOpts {
            binds: vec!["/var/cache/pacman/pkg".into()],
            overlays: vec!["/home::/home".into()],
            user: Some("ala".into()),
            env: vec![("LANG".into(), "C.UTF-8".into())],
            private_network: true,
            timeout: Some(Duration::from_secs(3)),
            keep_unit: false,
        };
        let s = exec_spec(
            &PathBuf::from("/snap/1"),
            &o,
            &["pacman".into(), "-Q".into()],
        );
        assert_eq!(
            s.display(),
            "systemd-nspawn --quiet --pipe --register=no --as-pid2 --link-journal=no \
             --directory=/snap/1 --bind=/var/cache/pacman/pkg --overlay=/home::/home \
             --user=ala --setenv=LANG=C.UTF-8 --private-network -- pacman -Q"
        );
        assert_eq!(s.timeout, Some(Duration::from_secs(3)));
    }

    fn healthy(f: &FakeRunner) {
        f.on_spawn(&["--boot"], FakeSpawn::alive());
        f.on(&["is-system-running"], CmdOutput::exit(1, "degraded\n", ""));
        f.on(
            &["--failed"],
            CmdOutput::ok("foo.service loaded failed failed Foo\n"),
        );
        f.on(
            &["journalctl"],
            CmdOutput::ok(r#"{"PRIORITY":"3","SYSLOG_IDENTIFIER":"foo","MESSAGE":"bad"}"#),
        );
        f.on(
            &["systemd-analyze"],
            CmdOutput::ok("Startup finished in 1.5s (userspace)\n"),
        );
        f.on(&["machinectl", "poweroff"], CmdOutput::ok(""));
    }

    #[test]
    fn boot_collects_results_and_powers_off() {
        let f = FakeRunner::new();
        healthy(&f);
        f.once(
            &["is-system-running"],
            CmdOutput::exit(
                1,
                "",
                "Failed to connect to machine dubler-1: No such machine",
            ),
        );
        let r = boot(&f, Path::new("/snap/1"), &opts()).unwrap();
        assert!(r.reached);
        assert_eq!(r.state, "degraded");
        assert_eq!(r.failed_units, ["foo.service"]);
        assert_eq!(r.journal_errors.len(), 1);
        assert_eq!(r.boot_time_ms, Some(1500));
        assert_eq!(f.count(&["is-system-running"]), 2);
        assert!(f.called(&["machinectl poweroff dubler-1"]));
        assert!(!f.called(&["machinectl terminate"]));
        let calls = f.calls();
        assert!(calls[0].contains("--boot") && calls[0].contains("--machine=dubler-1"));
        assert!(calls[0].contains("--private-network"));
    }

    #[test]
    fn boot_detects_early_exit() {
        let f = FakeRunner::new();
        f.on_spawn(
            &["--boot"],
            FakeSpawn::dead(CmdOutput::exit(1, "", "Failed to mount\n")),
        );
        f.on(&["--failed"], CmdOutput::exit(1, "", "no machine"));
        f.on(&["journalctl"], CmdOutput::exit(1, "", "no machine"));
        let r = boot(&f, Path::new("/s"), &opts()).unwrap();
        assert!(!r.reached);
        assert!(r.state.contains("zakończył"));
        assert_eq!(r.console_tail, ["Failed to mount"]);
        assert!(r.notes.is_empty());
        assert!(!f.called(&["machinectl"]));
    }

    #[test]
    fn hanging_container_is_terminated() {
        let f = FakeRunner::new();
        healthy(&f);
        f.on_spawn(
            &["--boot"],
            FakeSpawn {
                alive: true,
                hang: true,
                output: CmdOutput::ok(""),
            },
        );
        f.on(&["machinectl", "terminate"], CmdOutput::ok(""));
        let r = boot(&f, Path::new("/s"), &opts()).unwrap();
        assert!(r.reached);
        assert!(f.called(&["machinectl terminate dubler-1"]));
    }

    #[test]
    fn interrupted_boot_still_shuts_down() {
        let f = FakeRunner::new();
        healthy(&f);
        f.on_fn(&["is-system-running"], |_| {
            Err(crate::runner::Interrupted.into())
        });
        let e = boot(&f, Path::new("/s"), &opts()).unwrap_err();
        assert!(crate::runner::is_interrupted(&e));
        assert!(f.called(&["machinectl poweroff"]));
    }

    #[test]
    fn boot_timeout_is_reported() {
        let f = FakeRunner::new();
        healthy(&f);
        f.on_fn(&["is-system-running"], |_| {
            Ok(CmdOutput {
                timed_out: true,
                stdout: "starting\n".into(),
                ..CmdOutput::default()
            })
        });
        let r = boot(&f, Path::new("/s"), &opts()).unwrap();
        assert!(!r.reached);
        assert_eq!(r.state, "starting");
        assert_eq!(r.failed_units, ["foo.service"]);
        assert!(!f.called(&["systemd-analyze"]));
    }

    #[test]
    fn parses_states_and_units() {
        assert_eq!(parse_state("running\n"), Some("running"));
        assert_eq!(parse_state("\n degraded \n"), Some("degraded"));
        assert_eq!(parse_state("Failed to connect"), None);
        assert_eq!(parse_state(""), None);
        let units = parse_failed_units(
            "● b.service loaded failed failed B\n\
             a.mount     loaded failed failed A\n\
             \n\
             b.service loaded failed failed B\n\
             garbage\n",
        );
        assert_eq!(units, ["a.mount", "b.service"]);
    }

    #[test]
    fn parses_boot_time() {
        assert_eq!(
            parse_analyze_time("Startup finished in 523ms (userspace)\n"),
            Some(523)
        );
        assert_eq!(
            parse_analyze_time(
                "Startup finished in 2.040s (kernel) + 1min 3.002s (userspace) = 1min 5.042s\n\
                 graphical.target reached after 1min 3s in userspace."
            ),
            Some(65_042)
        );
        assert_eq!(parse_analyze_time("Bootup is not yet finished"), None);
        assert_eq!(parse_duration_ms("1h 2min"), Some(3_720_000));
        assert_eq!(parse_duration_ms("450us"), Some(0));
        assert_eq!(parse_duration_ms("abc"), None);
    }
}
