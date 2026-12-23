//! Testy dymne aplikacji: wybór (konfiguracja + wykrywanie z historii
//! jednostek `app-*.scope`), budowa polecenia dla backendu bezgłowego,
//! uruchomienie w kopii i klasyfikacja wyniku.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{AppsCfg, Backend, matches_any};
use crate::container::{ExecOpts, exec_spec};
use crate::journal::field_str;
use crate::paths::Paths;
use crate::runner::{CmdOutput, CmdSpec, Runner};
use crate::shell;

/// Znacznik statusu wypisywany przez wrapper po zakończeniu aplikacji.
pub const STATUS_MARK: &str = "@@dubler-status ";
/// Kompozytor może zgłosić czas do pierwszej klatki tą linią na stderr.
pub const FIRST_FRAME_MARK: &str = "DUBLER_FIRST_FRAME_MS=";
pub const RUNTIME_DIR: &str = "/tmp/dubler-runtime";
const KILL_AFTER_S: u64 = 3;

const INIT_SH: &str = r#"mkdir -p -m 700 "$XDG_RUNTIME_DIR" 2>/dev/null; exec "$@""#;
const WRAP_SH: &str = r#""$@"; s=$?; printf '\n@@dubler-status %s\n' "$s" >&2; exit "$s""#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppSource {
    Config,
    Detected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSpec {
    pub name: String,
    pub command: Vec<String>,
    pub gui: bool,
    pub backend: Backend,
    pub timeout_s: u64,
    pub source: AppSource,
    /// Ile razy aplikację uruchomiono w badanym okresie (dla wykrytych).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launches: Option<usize>,
}

// ---------------------------------------------------------------- wykrywanie

/// Zapytanie o komunikaty menedżerów użytkownika (`Started app-….scope`).
pub fn detect_spec(paths: &Paths, days: u32) -> CmdSpec {
    let mut s = CmdSpec::new("journalctl");
    if !paths.is_system_root() {
        s = s.arg(format!("--root={}", paths.root().display()));
    }
    s.args([
        "--no-pager",
        "-q",
        "-o",
        "json",
        "--output-fields=USER_UNIT",
    ])
    .arg(format!("--since=-{days}d"))
    .arg("_SYSTEMD_USER_UNIT=init.scope")
    .timeout(Duration::from_secs(120))
}

/// Liczy uruchomienia aplikacji; wynik malejąco po liczbie.
pub fn parse_detection(json: &str) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for l in json.lines() {
        let Ok(v) = serde_json::from_str::<Value>(l.trim()) else {
            continue;
        };
        let Some(unit) = v.get("USER_UNIT").and_then(field_str) else {
            continue;
        };
        if let Some(id) = parse_scope(&unit) {
            *counts.entry(id).or_default() += 1;
        }
    }
    let mut v: Vec<(String, usize)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

/// `app[-<launcher>]-<ApplicationID>[-<RANDOM>|@<RANDOM>].scope` → ApplicationID.
/// Aplikacje Flatpaka pomijamy (nie pochodzą z paczek pacmana).
pub fn parse_scope(unit: &str) -> Option<String> {
    let s = unit.strip_prefix("app-")?.strip_suffix(".scope")?;
    let s = s.split_once('@').map_or(s, |(a, _)| a);
    let mut parts: Vec<&str> = s.split('-').collect();
    if parts.len() > 1 {
        let last = parts[parts.len() - 1];
        if !last.is_empty()
            && last.chars().all(|c| c.is_ascii_alphanumeric())
            && last.chars().any(|c| c.is_ascii_digit())
        {
            parts.pop();
        }
    }
    let id = match parts.as_slice() {
        [] => return None,
        [one] => one.to_string(),
        [launcher, rest @ ..] => {
            if *launcher == "flatpak" {
                return None;
            }
            rest.join("-")
        }
    };
    let id = unescape_unit(&id);
    (!id.is_empty()).then_some(id)
}

/// Odwraca escapowanie systemd (`\x2d` → `-`).
pub fn unescape_unit(s: &str) -> String {
    let b = s.as_bytes();
    let mut i = 0;
    let mut bytes = Vec::with_capacity(b.len());
    while i < b.len() {
        if b[i] == b'\\'
            && b.get(i + 1) == Some(&b'x')
            && let Some(hex) = s.get(i + 2..i + 4)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            bytes.push(v);
            i += 4;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    pub exec: Vec<String>,
    pub terminal: bool,
}

/// `[Desktop Entry]` → polecenie bez kodów pól (`%u`, `%F`, …).
pub fn parse_desktop(text: &str) -> Option<DesktopEntry> {
    let mut in_entry = false;
    let mut exec = None;
    let mut terminal = false;
    let mut hidden = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "Exec" => exec = Some(v.trim().to_string()),
            "Terminal" => terminal = v.trim() == "true",
            "Hidden" => hidden = v.trim() == "true",
            _ => {}
        }
    }
    if hidden {
        return None;
    }
    let words = shell::split(&unescape_desktop(&exec?)).ok()?;
    let exec: Vec<String> = words
        .into_iter()
        .filter_map(|w| strip_field_codes(&w))
        .collect();
    let first = exec.first()?;
    if first == "flatpak" || first.ends_with("/flatpak") {
        return None;
    }
    Some(DesktopEntry { exec, terminal })
}

fn unescape_desktop(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn strip_field_codes(w: &str) -> Option<String> {
    let mut out = String::with_capacity(w.len());
    let mut it = w.chars();
    let mut had_code = false;
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('%') => out.push('%'),
            Some(_) | None => had_code = true,
        }
    }
    (!(had_code && out.is_empty())).then_some(out)
}

/// Szuka polecenia dla ID aplikacji: plik `.desktop`, a w ostateczności binarka.
pub fn resolve_app(root: &Path, id: &str) -> Option<(Vec<String>, bool)> {
    if id.contains('/') || id.starts_with('.') {
        return None;
    }
    for dir in ["usr/share/applications", "usr/local/share/applications"] {
        for cand in [id.to_string(), id.to_lowercase()] {
            let p = root.join(dir).join(format!("{cand}.desktop"));
            if let Ok(text) = fs::read_to_string(&p) {
                return parse_desktop(&text).map(|d| (d.exec, !d.terminal));
            }
        }
    }
    ["usr/bin", "usr/local/bin"]
        .iter()
        .any(|d| root.join(d).join(id).is_file())
        .then(|| (vec![id.to_string()], true))
}

/// Uruchamia wykrywanie; błąd journalctl nie przerywa testu (zwraca ostrzeżenie).
pub fn detect(
    runner: &dyn Runner,
    paths: &Paths,
    cfg: &AppsCfg,
    app_timeout: u64,
) -> (Vec<AppSpec>, Option<String>) {
    let spec = detect_spec(paths, cfg.detect_days);
    let out = match runner.run(&spec).and_then(|o| o.check(&spec)) {
        Ok(o) => o,
        Err(e) => {
            return (
                Vec::new(),
                Some(format!("wykrywanie aplikacji nie powiodło się: {e:#}")),
            );
        }
    };
    let apps = parse_detection(&out.stdout)
        .into_iter()
        .filter_map(|(id, n)| {
            let (command, gui) = resolve_app(paths.root(), &id)?;
            Some(AppSpec {
                backend: if gui { cfg.backend } else { Backend::Direct },
                name: id,
                command,
                gui,
                timeout_s: app_timeout,
                source: AppSource::Detected,
                launches: Some(n),
            })
        })
        .collect();
    (apps, None)
}

/// Lista z konfiguracji + wykryte (bez wykluczonych i nadpisanych, max `max_auto`).
pub fn select(cfg: &AppsCfg, app_timeout: u64, detected: Vec<AppSpec>) -> Result<Vec<AppSpec>> {
    let mut out = Vec::new();
    for e in &cfg.list {
        if matches_any(&cfg.exclude, &e.name) {
            continue;
        }
        let command = shell::split(&e.command).with_context(|| format!("aplikacja {}", e.name))?;
        if command.is_empty() {
            bail!("aplikacja {}: puste polecenie", e.name);
        }
        out.push(AppSpec {
            name: e.name.clone(),
            command,
            gui: e.gui,
            backend: e
                .backend
                .unwrap_or(if e.gui { cfg.backend } else { Backend::Direct }),
            timeout_s: e.timeout.unwrap_or(app_timeout),
            source: AppSource::Config,
            launches: None,
        });
    }
    if cfg.auto_detect {
        let extra: Vec<AppSpec> = detected
            .into_iter()
            .filter(|d| !matches_any(&cfg.exclude, &d.name))
            .filter(|d| !cfg.list.iter().any(|e| e.name == d.name))
            .take(cfg.max_auto)
            .collect();
        out.extend(extra);
    }
    Ok(out)
}

/// Użytkownik w kontenerze: `None` = root.
pub fn resolve_user(setting: &str, passwd: &str) -> Result<Option<String>> {
    let entries: Vec<Vec<&str>> = passwd
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.split(':').collect::<Vec<_>>())
        .filter(|f| f.len() >= 7)
        .collect();
    match setting {
        "root" => Ok(None),
        "auto" => Ok(entries
            .iter()
            .find(|f| {
                let uid: u32 = f[2].parse().unwrap_or(0);
                (1000..60000).contains(&uid)
                    && f[5].starts_with("/home/")
                    && !f[6].ends_with("nologin")
                    && !f[6].ends_with("/false")
            })
            .map(|f| f[0].to_string())),
        name => {
            if entries.iter().any(|f| f[0] == name) {
                Ok(Some(name.to_string()))
            } else {
                bail!("użytkownik {name:?} z [apps].user nie istnieje w /etc/passwd")
            }
        }
    }
}

// ---------------------------------------------------------------- uruchamianie

/// Pełne polecenie uruchamiane w kontenerze.
pub fn app_command(app: &AppSpec, custom_wrapper: &[String]) -> Vec<String> {
    let mut v: Vec<String> = ["sh", "-c", INIT_SH, "dubler-init", "timeout", "-k"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    v.push(KILL_AFTER_S.to_string());
    v.push(app.timeout_s.to_string());
    let wrapper: Vec<String> = match app.backend {
        Backend::Direct => Vec::new(),
        Backend::XvfbRun => ["xvfb-run", "-a", "-s", "-screen 0 1280x800x24"]
            .map(String::from)
            .to_vec(),
        Backend::Weston => [
            "weston",
            "--backend=headless",
            "--socket=dubler-wayland",
            "--",
        ]
        .map(String::from)
        .to_vec(),
        Backend::Cage => ["cage", "--"].map(String::from).to_vec(),
        Backend::Custom => custom_wrapper.to_vec(),
    };
    v.extend(wrapper);
    v.extend(["sh", "-c", WRAP_SH, "dubler-app"].map(String::from));
    v.extend(app.command.iter().cloned());
    v
}

pub fn app_env(backend: Backend) -> Vec<(String, String)> {
    let mut env = vec![
        ("XDG_RUNTIME_DIR", RUNTIME_DIR),
        ("LANG", "C.UTF-8"),
        ("NO_AT_BRIDGE", "1"),
    ];
    if backend == Backend::Cage {
        env.extend([
            ("WLR_BACKENDS", "headless"),
            ("WLR_LIBINPUT_NO_DEVICES", "1"),
            ("WLR_RENDERER", "pixman"),
        ]);
    }
    env.into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppOutcome {
    /// Działała do końca limitu czasu (typowe dla GUI).
    Alive,
    /// Zakończyła się sama z kodem 0.
    ExitedOk,
    /// Zakończyła się z kodem błędu.
    Failed,
    /// Zabita sygnałem (SIGSEGV, SIGABRT, …) — crash/coredump.
    Crashed,
    /// Nie znaleziono polecenia (126/127).
    NotFound,
    /// Backend lub kontener nie wystartował.
    BackendFailed,
}

impl AppOutcome {
    pub fn is_ok(self) -> bool {
        matches!(self, AppOutcome::Alive | AppOutcome::ExitedOk)
    }

    pub fn label(self) -> &'static str {
        match self {
            AppOutcome::Alive => "działa",
            AppOutcome::ExitedOk => "zakończona poprawnie",
            AppOutcome::Failed => "kod błędu",
            AppOutcome::Crashed => "crash",
            AppOutcome::NotFound => "nie znaleziono",
            AppOutcome::BackendFailed => "backend nie wystartował",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppResult {
    pub name: String,
    pub command: String,
    pub backend: String,
    pub outcome: AppOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    pub elapsed_ms: u64,
    /// Czas do pierwszej klatki (jeśli kompozytor go zgłosił).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_frame_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stderr_errors: Vec<String>,
    /// Zrzuty pamięci procesów aplikacji (także potomnych) z coredumpctl.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coredumps: Vec<CoreDump>,
    /// Zrzutów nie dało się sprawdzić (błąd coredumpctl) – informacyjnie.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coredump_check: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreDump {
    pub pid: u32,
    pub sig: i32,
    pub exe: String,
}

impl AppResult {
    pub fn detail(&self) -> String {
        let base = match (self.outcome, self.signal, self.exit_code) {
            (AppOutcome::Crashed, Some(s), _) => format!("crash: {}", signal_name(s)),
            (_, _, Some(c)) if !self.outcome.is_ok() => format!("{} ({c})", self.outcome.label()),
            _ => self.outcome.label().to_string(),
        };
        if self.coredumps.is_empty() {
            return base;
        }
        let dumps: Vec<String> = self
            .coredumps
            .iter()
            .map(|d| format!("{} PID {} {}", d.exe, d.pid, signal_name(d.sig)))
            .collect();
        format!("{base} · zrzuty pamięci: {}", dumps.join(", "))
    }
}

pub fn signal_name(sig: i32) -> String {
    nix::sys::signal::Signal::try_from(sig)
        .map(|s| s.as_str().to_string())
        .unwrap_or_else(|_| format!("sygnał {sig}"))
}

fn parse_marker(stderr: &str) -> Option<i32> {
    stderr
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix(STATUS_MARK.trim_end()))
        .and_then(|s| s.trim().parse().ok())
}

pub fn parse_first_frame(text: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix(FIRST_FRAME_MARK))
        .and_then(|s| s.trim().parse().ok())
}

/// Wynik → (klasyfikacja, kod, sygnał).
pub fn classify(out: &CmdOutput) -> (AppOutcome, Option<i32>, Option<i32>) {
    let outer_timed_out = out.timed_out || matches!(out.code, Some(124 | 137));
    match parse_marker(&out.stderr) {
        Some(s) if s > 128 => {
            let sig = s - 128;
            if outer_timed_out && matches!(sig, 1 | 2 | 9 | 15) {
                (AppOutcome::Alive, None, None)
            } else {
                (AppOutcome::Crashed, None, Some(sig))
            }
        }
        Some(0) => (AppOutcome::ExitedOk, Some(0), None),
        Some(s @ (126 | 127)) => (AppOutcome::NotFound, Some(s), None),
        Some(s) => (AppOutcome::Failed, Some(s), None),
        None if outer_timed_out => (AppOutcome::Alive, None, None),
        None => match (out.code, out.signal) {
            (Some(0), _) => (AppOutcome::ExitedOk, Some(0), None),
            (Some(c @ (126 | 127)), _) => (AppOutcome::NotFound, Some(c), None),
            (code, sig) => (AppOutcome::BackendFailed, code, sig),
        },
    }
}

const ERROR_WORDS: [&str; 14] = [
    "error",
    "critical",
    "fatal",
    "panic",
    "segmentation fault",
    "assertion",
    "traceback",
    "exception",
    "failed to",
    "abort",
    "core dumped",
    "undefined symbol",
    "cannot open shared object",
    "symbol lookup",
];

/// Linie stderr wyglądające na błędy (bez znaczników dublera).
pub fn stderr_errors(stderr: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in stderr.lines().map(str::trim) {
        if l.is_empty() || l.starts_with(STATUS_MARK.trim_end()) || l.starts_with(FIRST_FRAME_MARK)
        {
            continue;
        }
        let low = l.to_lowercase();
        if !ERROR_WORDS.iter().any(|w| low.contains(w)) {
            continue;
        }
        let line: String = l.chars().take(300).collect();
        if !v.contains(&line) {
            v.push(line);
        }
        if v.len() >= 30 {
            break;
        }
    }
    v
}

/// Kontekst uruchamiania aplikacji w kopii.
pub struct AppRunner<'a> {
    pub runner: &'a dyn Runner,
    pub root: &'a Path,
    pub user: Option<String>,
    pub home_overlay: Option<String>,
    pub private_network: bool,
    pub custom_wrapper: Vec<String>,
    /// Prefiks nazwy transient scope (np. `dubler-<id>-po`), unikalny dla przebiegu.
    pub scope_prefix: String,
}

/// Nazwa jednostki bez znaków spoza `[A-Za-z0-9_-]`.
fn unit_part(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

const COREDUMP_TIMEOUT: Duration = Duration::from_secs(60);

/// `coredumpctl --json=short`: tablica obiektów (`pid`, `sig`, `exe`, …).
/// Kod 1 z „No coredumps found” = brak zrzutów; każdy inny błąd trafia do raportu.
pub fn parse_coredumps(out: &CmdOutput) -> Result<Vec<CoreDump>, String> {
    #[derive(Deserialize)]
    struct Raw {
        pid: u32,
        sig: i32,
        #[serde(default)]
        exe: Option<String>,
    }
    if out.stdout.trim().is_empty() {
        let none = out.code == Some(1) && out.stderr.contains("No coredumps found");
        return if out.success() || none {
            Ok(Vec::new())
        } else {
            let why = out.stderr.lines().next().unwrap_or_default();
            Err(format!("coredumpctl: {} {why}", out.status_text()))
        };
    }
    let raw: Vec<Raw> =
        serde_json::from_str(out.stdout.trim()).map_err(|e| format!("coredumpctl --json: {e}"))?;
    Ok(raw
        .into_iter()
        .map(|r| CoreDump {
            pid: r.pid,
            sig: r.sig,
            exe: r.exe.unwrap_or_default(),
        })
        .collect())
}

impl AppRunner<'_> {
    /// Transient scope, w którym działa cała aplikacja (z kontenerem): po nim
    /// systemd-coredump przypisuje zrzut (`COREDUMP_UNIT`) – po cgroup.
    pub fn scope_unit(&self, app: &AppSpec) -> Option<String> {
        (!self.scope_prefix.is_empty())
            .then(|| format!("{}-{}", self.scope_prefix, unit_part(&app.name)))
    }

    pub fn spec(&self, app: &AppSpec) -> CmdSpec {
        let opts = ExecOpts {
            keep_unit: self.scope_unit(app).is_some(),
            binds: Vec::new(),
            overlays: self.home_overlay.iter().cloned().collect(),
            user: self.user.clone(),
            env: app_env(app.backend),
            private_network: self.private_network,
            timeout: Some(Duration::from_secs(app.timeout_s + KILL_AFTER_S + 30)),
        };
        let inner = exec_spec(self.root, &opts, &app_command(app, &self.custom_wrapper));
        let Some(unit) = self.scope_unit(app) else {
            return inner;
        };
        let mut s = CmdSpec::new("systemd-run")
            .args(["--quiet", "--scope", "--collect"])
            .arg(format!("--unit={unit}"))
            .arg("--")
            .arg(inner.program)
            .args(inner.args);
        s.timeout = inner.timeout;
        s
    }

    /// Zrzuty pamięci z cgroup aplikacji od `since`.
    ///
    /// Aplikacje działają w `systemd-nspawn --as-pid2` – w kontenerze nie ma
    /// systemd ani systemd-coredump, więc jądro przekazuje zrzut do
    /// systemd-coredump hosta (nie przekierowuje go do kontenera bez systemd).
    /// Dlatego pytamy coredumpctl hosta, ale tylko o jednostkę-scope tej
    /// aplikacji: to obejmuje procesy potomne i wyklucza resztę systemu.
    fn coredumps(&self, unit: &str, since: &DateTime<Local>) -> Result<Vec<CoreDump>, String> {
        let spec = CmdSpec::new("coredumpctl")
            .args(["--json=short", "--no-pager"])
            .arg(format!("--since={}", since.format("%Y-%m-%d %H:%M:%S")))
            .arg("list")
            .arg(format!("COREDUMP_UNIT={unit}.scope"))
            .timeout(COREDUMP_TIMEOUT);
        let out = self.runner.run(&spec).map_err(|e| format!("{e:#}"))?;
        parse_coredumps(&out)
    }

    pub fn run(&self, app: &AppSpec) -> Result<AppResult> {
        let since = Local::now();
        let out = self.runner.run(&self.spec(app))?;
        let (mut outcome, exit_code, mut signal) = classify(&out);
        let (coredumps, coredump_check) = match self.scope_unit(app) {
            Some(unit) => match self.coredumps(&unit, &since) {
                Ok(d) => (d, None),
                Err(e) => (
                    Vec::new(),
                    Some(format!("nie sprawdzono zrzutów pamięci: {e}")),
                ),
            },
            None => (Vec::new(), None),
        };
        if let Some(first) = coredumps.first()
            && outcome.is_ok()
        {
            outcome = AppOutcome::Crashed;
            signal = Some(first.sig);
        }
        Ok(AppResult {
            name: app.name.clone(),
            command: shell::join(&app.command),
            backend: app.backend.name().to_string(),
            outcome,
            exit_code,
            signal,
            elapsed_ms: u64::try_from(out.elapsed.as_millis()).unwrap_or(u64::MAX),
            first_frame_ms: parse_first_frame(&out.stderr)
                .or_else(|| parse_first_frame(&out.stdout)),
            stderr_errors: stderr_errors(&out.stderr),
            coredumps,
            coredump_check,
        })
    }

    pub fn run_all(&self, apps: &[AppSpec]) -> Result<Vec<AppResult>> {
        apps.iter().map(|a| self.run(a)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppEntry;
    use crate::testing::FakeRunner;

    #[test]
    fn parses_scope_names() {
        let cases = [
            ("app-gnome-firefox-12345.scope", Some("firefox")),
            (
                "app-org.gnome.Terminal-12345.scope",
                Some("org.gnome.Terminal"),
            ),
            (
                "app-gnome-org.gnome.Nautilus-1234.scope",
                Some("org.gnome.Nautilus"),
            ),
            ("app-niri-foot-2342.scope", Some("foot")),
            ("app-gnome-google\\x2dchrome-9.scope", Some("google-chrome")),
            (
                "app-kde-org.kde.dolphin@0f5a9c.scope",
                Some("org.kde.dolphin"),
            ),
            ("app-firefox.scope", Some("firefox")),
            ("app-gnome-firefox.scope", Some("firefox")),
            ("app-flatpak-org.mozilla.firefox-1234.scope", None),
            ("app-gnome-firefox-1234.service", None),
            ("session-2.scope", None),
            ("app-.scope", None),
        ];
        for (unit, want) in cases {
            assert_eq!(parse_scope(unit).as_deref(), want, "{unit}");
        }
    }

    #[test]
    fn counts_detection() {
        let json = concat!(
            r#"{"USER_UNIT":"app-gnome-firefox-1.scope"}"#,
            "\n",
            r#"{"USER_UNIT":"app-gnome-firefox-2.scope"}"#,
            "\n",
            r#"{"USER_UNIT":"app-gnome-foot-3.scope"}"#,
            "\n",
            r#"{"USER_UNIT":"pipewire.service"}"#,
            "\n",
            r#"{"MESSAGE":"x"}"#,
            "\n",
        );
        assert_eq!(
            parse_detection(json),
            [("firefox".to_string(), 2), ("foot".to_string(), 1)]
        );
    }

    #[test]
    fn parses_desktop_files() {
        let d = parse_desktop(
            "[Desktop Entry]\nName=Firefox\nExec=/usr/lib/firefox/firefox %u --name \"My App\" --x=%f 100%%\n\
             Terminal=false\n[Desktop Action new]\nExec=firefox --new-window\n",
        )
        .unwrap();
        assert_eq!(
            d.exec,
            [
                "/usr/lib/firefox/firefox",
                "--name",
                "My App",
                "--x=",
                "100%"
            ]
        );
        assert!(!d.terminal);
        let t = parse_desktop("[Desktop Entry]\nExec=htop\nTerminal=true\n").unwrap();
        assert!(t.terminal);
        assert!(parse_desktop("[Desktop Entry]\nExec=flatpak run org.x.Y\n").is_none());
        assert!(parse_desktop("[Desktop Entry]\nExec=x\nHidden=true\n").is_none());
        assert!(parse_desktop("[Desktop Entry]\nName=x\n").is_none());
        let s = parse_desktop("[Desktop Entry]\nExec=a\\sb c\n").unwrap();
        assert_eq!(s.exec, ["a", "b", "c"]);
    }

    #[test]
    fn resolves_apps_from_root() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        fs::create_dir_all(r.join("usr/share/applications")).unwrap();
        fs::create_dir_all(r.join("usr/bin")).unwrap();
        fs::write(
            r.join("usr/share/applications/org.gnome.Nautilus.desktop"),
            "[Desktop Entry]\nExec=nautilus --new-window %U\n",
        )
        .unwrap();
        fs::write(r.join("usr/bin/foot"), "").unwrap();
        assert_eq!(
            resolve_app(r, "org.gnome.Nautilus"),
            Some((vec!["nautilus".into(), "--new-window".into()], true))
        );
        assert_eq!(resolve_app(r, "foot"), Some((vec!["foot".into()], true)));
        assert_eq!(resolve_app(r, "nope"), None);
        assert_eq!(resolve_app(r, "../etc"), None);
    }

    fn detected(name: &str, n: usize) -> AppSpec {
        AppSpec {
            name: name.into(),
            command: vec![name.into()],
            gui: true,
            backend: Backend::XvfbRun,
            timeout_s: 10,
            source: AppSource::Detected,
            launches: Some(n),
        }
    }

    #[test]
    fn selection_merges_overrides_and_limits() {
        let mut cfg = AppsCfg {
            max_auto: 2,
            exclude: vec!["xdg-*".into(), "gimp".into()],
            ..AppsCfg::default()
        };
        cfg.list = vec![
            AppEntry {
                name: "firefox".into(),
                command: "firefox --new-instance".into(),
                gui: true,
                backend: None,
                timeout: Some(20),
            },
            AppEntry {
                name: "rg".into(),
                command: "rg --version".into(),
                gui: false,
                backend: None,
                timeout: None,
            },
            AppEntry {
                name: "gimp".into(),
                command: "gimp".into(),
                gui: true,
                backend: None,
                timeout: None,
            },
        ];
        let det = vec![
            detected("firefox", 9),
            detected("xdg-user-dirs", 8),
            detected("foot", 5),
            detected("mpv", 3),
            detected("vlc", 1),
        ];
        let apps = select(&cfg, 10, det.clone()).unwrap();
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["firefox", "rg", "foot", "mpv"]);
        assert_eq!(apps[0].source, AppSource::Config);
        assert_eq!(apps[0].timeout_s, 20);
        assert_eq!(apps[0].command, ["firefox", "--new-instance"]);
        assert_eq!(apps[1].backend, Backend::Direct);
        assert_eq!(apps[1].timeout_s, 10);

        cfg.auto_detect = false;
        assert_eq!(select(&cfg, 10, det).unwrap().len(), 2);
        cfg.list.push(AppEntry {
            name: "bad".into(),
            command: "'x".into(),
            gui: true,
            backend: None,
            timeout: None,
        });
        assert!(select(&cfg, 10, Vec::new()).is_err());
    }

    #[test]
    fn detect_resolves_and_tolerates_failure() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("usr/bin")).unwrap();
        fs::write(t.path().join("usr/bin/foot"), "").unwrap();
        let paths = Paths::new(t.path());
        let f = FakeRunner::new();
        f.on(
            &["journalctl", "_SYSTEMD_USER_UNIT=init.scope"],
            CmdOutput::ok(concat!(
                r#"{"USER_UNIT":"app-sway-foot-1.scope"}"#,
                "\n",
                r#"{"USER_UNIT":"app-sway-ghost-1.scope"}"#,
                "\n",
            )),
        );
        let (apps, warn) = detect(&f, &paths, &AppsCfg::default(), 10);
        assert!(warn.is_none());
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].launches, Some(1));
        assert!(f.calls()[0].contains("--root="));
        assert!(f.calls()[0].contains("--since=-30d"));

        let f = FakeRunner::new();
        f.on(&["journalctl"], CmdOutput::exit(1, "", "No journal files"));
        let (apps, warn) = detect(&f, &paths, &AppsCfg::default(), 10);
        assert!(apps.is_empty());
        assert!(warn.unwrap().contains("No journal files"));
    }

    #[test]
    fn resolves_users() {
        let passwd = "root:x:0:0::/root:/bin/bash\nnobody:x:65534:65534::/:/usr/bin/nologin\n\
                      svc:x:1000:1000::/var/lib/svc:/usr/bin/nologin\nala:x:1001:1001::/home/ala:/bin/zsh\n";
        assert_eq!(
            resolve_user("auto", passwd).unwrap().as_deref(),
            Some("ala")
        );
        assert_eq!(resolve_user("root", passwd).unwrap(), None);
        assert_eq!(resolve_user("svc", passwd).unwrap().as_deref(), Some("svc"));
        assert!(resolve_user("olek", passwd).is_err());
        assert_eq!(
            resolve_user("auto", "root:x:0:0::/root:/bin/bash\n").unwrap(),
            None
        );
    }

    #[test]
    fn builds_backend_commands() {
        let mut app = detected("foot", 1);
        let cmd =
            |a: &AppSpec| shell::join(&app_command(a, &["oksavi-headless".into(), "--".into()]));
        let xvfb = cmd(&app);
        assert!(
            xvfb.contains("timeout -k 3 10 xvfb-run -a -s '-screen 0 1280x800x24' sh -c"),
            "{xvfb}"
        );
        assert!(xvfb.ends_with("dubler-app foot"));
        app.backend = Backend::Weston;
        assert!(cmd(&app).contains("weston --backend=headless --socket=dubler-wayland -- sh -c"));
        app.backend = Backend::Cage;
        assert!(cmd(&app).contains("cage -- sh -c"));
        assert!(app_env(Backend::Cage).contains(&("WLR_BACKENDS".into(), "headless".into())));
        app.backend = Backend::Custom;
        assert!(cmd(&app).contains("oksavi-headless -- sh -c"));
        app.backend = Backend::Direct;
        assert!(cmd(&app).contains("timeout -k 3 10 sh -c"));
    }

    fn out(code: Option<i32>, stderr: &str) -> CmdOutput {
        CmdOutput {
            code,
            stderr: stderr.into(),
            ..CmdOutput::default()
        }
    }

    #[test]
    fn classifies_outcomes() {
        let m = |s: i32| format!("x\n@@dubler-status {s}\n");
        assert_eq!(classify(&out(Some(124), "")).0, AppOutcome::Alive);
        assert_eq!(classify(&out(Some(137), "")).0, AppOutcome::Alive);
        assert_eq!(classify(&out(Some(124), &m(143))).0, AppOutcome::Alive);
        assert_eq!(
            classify(&out(Some(139), &m(139))),
            (AppOutcome::Crashed, None, Some(11))
        );
        assert_eq!(
            classify(&out(Some(124), &m(134))),
            (AppOutcome::Crashed, None, Some(6))
        );
        assert_eq!(classify(&out(Some(0), &m(0))).0, AppOutcome::ExitedOk);
        assert_eq!(
            classify(&out(Some(2), &m(2))),
            (AppOutcome::Failed, Some(2), None)
        );
        assert_eq!(classify(&out(Some(127), &m(127))).0, AppOutcome::NotFound);
        assert_eq!(
            classify(&out(Some(127), "xvfb-run: not found")).0,
            AppOutcome::NotFound
        );
        assert_eq!(
            classify(&out(Some(1), "Directory tree busy")),
            (AppOutcome::BackendFailed, Some(1), None)
        );
        assert_eq!(classify(&out(Some(0), "")).0, AppOutcome::ExitedOk);
        let timed = CmdOutput {
            timed_out: true,
            ..CmdOutput::default()
        };
        assert_eq!(classify(&timed).0, AppOutcome::Alive);
    }

    #[test]
    fn extracts_stderr_errors_and_first_frame() {
        let s = "Gtk-WARNING: theme\nERROR: cannot load module 42\n@@dubler-status 0\n\
                 DUBLER_FIRST_FRAME_MS=87\nsymbol lookup error: undefined symbol: foo\nERROR: cannot load module 42\n";
        assert_eq!(
            stderr_errors(s),
            [
                "ERROR: cannot load module 42",
                "symbol lookup error: undefined symbol: foo"
            ]
        );
        assert_eq!(parse_first_frame(s), Some(87));
        assert_eq!(parse_first_frame("none"), None);
    }

    #[test]
    fn runs_app_in_container() {
        let f = FakeRunner::new();
        f.on(
            &["systemd-nspawn", "dubler-app foot"],
            CmdOutput::exit(139, "", "Segmentation fault\n@@dubler-status 139\n"),
        );
        f.on(
            &["coredumpctl"],
            CmdOutput::exit(1, "", "No coredumps found.\n"),
        );
        let r = AppRunner {
            runner: &f,
            root: Path::new("/snap"),
            user: Some("ala".into()),
            home_overlay: Some("/home::/home".into()),
            private_network: true,
            custom_wrapper: Vec::new(),
            scope_prefix: "dubler-t-po".into(),
        };
        let res = r.run_all(&[detected("foot", 1)]).unwrap();
        assert_eq!(res[0].outcome, AppOutcome::Crashed);
        assert_eq!(res[0].detail(), "crash: SIGSEGV");
        assert_eq!(res[0].stderr_errors, ["Segmentation fault"]);
        let call = &f.calls()[0];
        assert!(call.contains("--user=ala") && call.contains("--overlay=/home::/home"));
        assert!(call.contains("--setenv=XDG_RUNTIME_DIR=/tmp/dubler-runtime"));
        assert_eq!(f.specs()[0].timeout, Some(Duration::from_secs(43)));
    }

    /// Proces potomny (np. proces treści przeglądarki) pada z SIGSEGV, a okno
    /// główne żyje do końca limitu: bez zrzutów z coredumpctl wynik byłby „działa”.
    #[test]
    fn coredump_of_a_child_process_marks_the_app_as_crashed() {
        let f = FakeRunner::new();
        f.on(
            &["systemd-nspawn", "dubler-app firefox"],
            CmdOutput::exit(124, "", "@@dubler-status 143\n"),
        );
        f.on(
            &["coredumpctl", "COREDUMP_UNIT=dubler-t-po-firefox.scope"],
            CmdOutput::ok(
                r#"[{"time":1766221200000000,"pid":4242,"uid":1000,"gid":1000,"sig":11,"corefile":"present","exe":"/usr/lib/firefox/firefox-bin","size":123}]"#,
            ),
        );
        let r = AppRunner {
            runner: &f,
            root: Path::new("/snap"),
            user: None,
            home_overlay: None,
            private_network: true,
            custom_wrapper: Vec::new(),
            scope_prefix: "dubler-t-po".into(),
        };
        let res = r.run(&detected("firefox", 1)).unwrap();
        assert_eq!(res.outcome, AppOutcome::Crashed, "{res:?}");
        assert_eq!(res.coredumps.len(), 1);
        assert_eq!(res.coredumps[0].exe, "/usr/lib/firefox/firefox-bin");
        assert!(res.detail().contains("SIGSEGV"), "{}", res.detail());
        let calls = f.calls();
        assert!(
            calls[0].starts_with("systemd-run")
                && calls[0].contains("--scope")
                && calls[0].contains("--unit=dubler-t-po-firefox"),
            "aplikacja w osobnym scope: {}",
            calls[0]
        );
        // Bez tego nspawn zakłada własny scope i zrzut ma inną jednostkę niż ta, o którą pytamy.
        assert!(calls[0].contains("--keep-unit"), "{}", calls[0]);
        assert!(calls[1].contains("--json=short") && calls[1].contains("--since="));
        // Bez `list` coredumpctl traktuje filtr jako nieznane polecenie.
        assert!(calls[1].contains(" list COREDUMP_UNIT="), "{}", calls[1]);
    }

    #[test]
    fn no_coredumps_keeps_the_outcome() {
        let f = FakeRunner::new();
        f.on(
            &["systemd-nspawn", "dubler-app foot"],
            CmdOutput::exit(124, "", "@@dubler-status 143\n"),
        );
        f.on(
            &["coredumpctl"],
            CmdOutput::exit(1, "", "No coredumps found.\n"),
        );
        let r = AppRunner {
            runner: &f,
            root: Path::new("/snap"),
            user: None,
            home_overlay: None,
            private_network: true,
            custom_wrapper: Vec::new(),
            scope_prefix: "dubler-t-przed".into(),
        };
        let res = r.run(&detected("foot", 1)).unwrap();
        assert_eq!(res.outcome, AppOutcome::Alive);
        assert!(res.coredumps.is_empty());
    }

    /// Kod 1 to zarówno „brak zrzutów”, jak i błąd użycia – błędu nie wolno przemilczeć.
    #[test]
    fn coredumpctl_failure_is_not_taken_for_no_dumps() {
        let none = CmdOutput::exit(1, "", "No coredumps found.\n");
        assert_eq!(parse_coredumps(&none).unwrap().len(), 0);
        let bad = CmdOutput::exit(1, "", "Unknown command verb 'COREDUMP_UNIT=x'.\n");
        assert!(
            parse_coredumps(&bad)
                .unwrap_err()
                .contains("Unknown command verb")
        );
    }
}
