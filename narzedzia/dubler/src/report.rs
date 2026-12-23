//! Raport przebiegu: JSON w `/var/lib/dubler/reports/<id>.json` i czytelne
//! podsumowanie w terminalu.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, FixedOffset, Local};
use serde::{Deserialize, Serialize};

use crate::apps::AppResult;
use crate::container::BootResult;
use crate::fsutil::atomic_write;
use crate::holds::Hold;
use crate::pkgs::{PkgChange, Upgrade};
use crate::snapshot::valid_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Green,
    Warn,
    Red,
    NothingToDo,
    Error,
    Interrupted,
    /// Aktualizacja wymaga decyzji człowieka (konflikt, pytanie pacmana).
    NeedsDecision,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Green => "ZIELONE ŚWIATŁO",
            Verdict::Warn => "OSTRZEŻENIA",
            Verdict::Red => "REGRESJE",
            Verdict::NothingToDo => "AKTUALNY",
            Verdict::Error => "BŁĄD TESTU",
            Verdict::Interrupted => "PRZERWANY",
            Verdict::NeedsDecision => "WYMAGA DECYZJI",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Verdict::Green | Verdict::NothingToDo => "✔",
            Verdict::Warn | Verdict::Interrupted | Verdict::NeedsDecision => "⚠",
            Verdict::Red | Verdict::Error => "✘",
        }
    }

    /// Kod wyjścia `dubler run`: 0 = można aktualizować, 2 = regresje, 1 = błąd,
    /// 3 = aktualizacja wymaga decyzji.
    pub fn exit_code(self) -> u8 {
        match self {
            Verdict::Green | Verdict::Warn | Verdict::NothingToDo => 0,
            Verdict::Red => 2,
            Verdict::Error => 1,
            Verdict::Interrupted => 130,
            Verdict::NeedsDecision => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Red,
    Warn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RegressionKind {
    UpdateFailed,
    BootFailed,
    FailedUnit,
    JournalError,
    BootSlower,
    AppCrashed,
    AppFailed,
    AppStderr,
    AppSlower,
}

impl RegressionKind {
    fn tag(self) -> &'static str {
        match self {
            RegressionKind::UpdateFailed => "pacman",
            RegressionKind::BootFailed => "rozruch",
            RegressionKind::FailedUnit => "jednostka",
            RegressionKind::JournalError => "journal",
            RegressionKind::BootSlower => "czas rozruchu",
            RegressionKind::AppCrashed | RegressionKind::AppFailed => "aplikacja",
            RegressionKind::AppStderr => "stderr",
            RegressionKind::AppSlower => "start aplikacji",
        }
    }
}

/// Odnośnik do pliku/jednostki, z którego `blame` wyprowadza paczki.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ref {
    Unit(String),
    Exe(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Regression {
    pub kind: RegressionKind,
    pub severity: Severity,
    pub subject: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suspects: Vec<String>,
    #[serde(skip)]
    pub refs: Vec<Ref>,
}

impl Regression {
    pub fn new(
        kind: RegressionKind,
        severity: Severity,
        subject: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            severity,
            subject: subject.into(),
            detail: detail.into(),
            suspects: Vec::new(),
            refs: Vec::new(),
        }
    }

    pub fn with_refs(mut self, refs: Vec<Ref>) -> Self {
        self.refs = refs;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phase {
    pub boot: Option<BootResult>,
    #[serde(default)]
    pub apps: Vec<AppResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suspect {
    pub pkg: String,
    pub change: String,
    pub regressions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub id: String,
    pub started: DateTime<FixedOffset>,
    pub finished: Option<DateTime<FixedOffset>>,
    pub verdict: Verdict,
    pub summary: String,
    #[serde(default)]
    pub pending: Vec<Upgrade>,
    #[serde(default)]
    pub packages: Vec<PkgChange>,
    #[serde(default)]
    pub holds: Vec<Hold>,
    pub baseline: Option<Phase>,
    pub after: Option<Phase>,
    #[serde(default)]
    pub regressions: Vec<Regression>,
    #[serde(default)]
    pub suspects: Vec<Suspect>,
    #[serde(default)]
    pub notes: Vec<String>,
    pub error: Option<String>,
    /// Czego dotyczy decyzja (werdykt [`Verdict::NeedsDecision`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    pub snapshot: Option<PathBuf>,
    #[serde(default)]
    pub snapshot_kept: bool,
    #[serde(default)]
    pub apps_tested: bool,
}

impl Report {
    pub fn new(id: impl Into<String>, started: DateTime<Local>) -> Self {
        Self {
            id: id.into(),
            started: started.fixed_offset(),
            finished: None,
            verdict: Verdict::Error,
            summary: String::new(),
            pending: Vec::new(),
            packages: Vec::new(),
            holds: Vec::new(),
            baseline: None,
            after: None,
            regressions: Vec::new(),
            suspects: Vec::new(),
            notes: Vec::new(),
            error: None,
            decision: None,
            snapshot: None,
            snapshot_kept: false,
            apps_tested: false,
        }
    }

    pub fn count(&self, sev: Severity) -> usize {
        self.regressions
            .iter()
            .filter(|r| r.severity == sev)
            .count()
    }
}

/// Werdykt z listy regresji.
pub fn verdict_for(regs: &[Regression]) -> Verdict {
    if regs.iter().any(|r| r.severity == Severity::Red) {
        Verdict::Red
    } else if regs.is_empty() {
        Verdict::Green
    } else {
        Verdict::Warn
    }
}

/// Paczka do automatycznego wstrzymania: tylko przy werdykcie REGRESJE
/// i dokładnie jednym podejrzanym (wskazanie jednoznaczne).
pub fn auto_hold_target(r: &Report) -> Option<&str> {
    match (r.verdict, r.suspects.as_slice()) {
        (Verdict::Red, [only]) => Some(only.pkg.as_str()),
        _ => None,
    }
}

/// Polska odmiana: 1 paczka, 2–4 paczki (poza 12–14), 5+ paczek.
pub fn plural<'a>(n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    if n == 1 {
        one
    } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
        few
    } else {
        many
    }
}

fn tested(n: usize) -> String {
    format!(
        "{n} {}",
        plural(
            n,
            "paczka przetestowana",
            "paczki przetestowane",
            "paczek przetestowanych"
        )
    )
}

pub fn summary(r: &Report) -> String {
    let n = r
        .packages
        .len()
        .max(r.pending.iter().filter(|u| !u.ignored).count());
    match r.verdict {
        Verdict::NothingToDo => "System jest aktualny — nie ma czego testować.".into(),
        Verdict::Green => {
            // Aplikacja, która nie działała już przed aktualizacją, niczego nie dowodzi.
            let apps = r.after.as_ref().map_or(&[][..], |p| p.apps.as_slice());
            let dead: Vec<&str> = apps
                .iter()
                .filter(|a| !a.outcome.is_ok())
                .map(|a| a.name.as_str())
                .collect();
            if dead.is_empty() {
                format!("{}: zero problemów, aktualizuj spokojnie.", tested(n))
            } else {
                format!(
                    "{}: brak nowych problemów, ale nie sprawdzono {} z {} aplikacji: {} \
                     (nie działały już przed aktualizacją).",
                    tested(n),
                    dead.len(),
                    apps.len(),
                    dead.join(", ")
                )
            }
        }
        Verdict::Warn => {
            let w = r.count(Severity::Warn);
            format!(
                "{}: bez krytycznych regresji, {w} {} — przejrzyj przed aktualizacją.",
                tested(n),
                plural(w, "ostrzeżenie", "ostrzeżenia", "ostrzeżeń")
            )
        }
        Verdict::Red => {
            let c = r.count(Severity::Red);
            format!(
                "Wykryto {c} {} po aktualizacji {n} {} — wstrzymaj aktualizację.",
                plural(c, "regresję", "regresje", "regresji"),
                plural(n, "paczki", "paczek", "paczek")
            )
        }
        Verdict::Error => format!(
            "Test nie powiódł się: {}",
            r.error.as_deref().unwrap_or("nieznany błąd")
        ),
        Verdict::Interrupted => "Test przerwany — snapshot posprzątany.".into(),
        Verdict::NeedsDecision => format!(
            "Aktualizacja wymaga Twojej decyzji (to nie jest regresja paczki): {} \
             — rozstrzygnij ręcznie i uruchom test ponownie.",
            r.decision.as_deref().unwrap_or("pacman zadał pytanie")
        ),
    }
}

fn secs(ms: u64) -> String {
    format!("{:.1} s", ms as f64 / 1000.0)
}

fn boot_line(label: &str, b: &BootResult) -> String {
    let mut s = format!("  {label}: {}", b.state);
    if let Some(ms) = b.boot_time_ms {
        let _ = write!(s, " · {}", secs(ms));
    }
    let _ = write!(
        s,
        " · nieudane jednostki: {} · błędy journala: {}",
        b.failed_units.len(),
        b.journal_errors.len()
    );
    s
}

/// Podsumowanie dla człowieka.
pub fn render(r: &Report, report_path: Option<&Path>) -> String {
    let mut s = String::new();
    let when = r.started.with_timezone(&Local).format("%Y-%m-%d %H:%M");
    let _ = writeln!(s, "dubler · przebieg {} · {when}", r.id);
    let _ = writeln!(
        s,
        "{} {} — {}",
        r.verdict.icon(),
        r.verdict.label(),
        r.summary
    );

    if !r.packages.is_empty() {
        let _ = writeln!(s, "\nPaczki ({}):", r.packages.len());
        for p in r.packages.iter().take(15) {
            let _ = writeln!(s, "  {p}");
        }
        if r.packages.len() > 15 {
            let _ = writeln!(s, "  … i {} kolejnych", r.packages.len() - 15);
        }
    }

    if !r.regressions.is_empty() {
        let _ = writeln!(s, "\nRegresje:");
        let mut regs: Vec<&Regression> = r.regressions.iter().collect();
        regs.sort_by_key(|x| x.severity);
        for g in regs {
            let icon = if g.severity == Severity::Red {
                "✘"
            } else {
                "⚠"
            };
            let _ = writeln!(s, "  {icon} [{}] {}: {}", g.kind.tag(), g.subject, g.detail);
            if !g.suspects.is_empty() {
                let _ = writeln!(s, "      podejrzane: {}", g.suspects.join(", "));
            }
        }
    }

    let boots = [
        ("przed", r.baseline.as_ref().and_then(|p| p.boot.as_ref())),
        ("po", r.after.as_ref().and_then(|p| p.boot.as_ref())),
    ];
    if boots.iter().any(|(_, b)| b.is_some()) {
        let _ = writeln!(s, "\nRozruch kopii:");
        for (label, b) in boots {
            if let Some(b) = b {
                let _ = writeln!(s, "{}", boot_line(label, b));
            }
        }
    }

    if let Some(after) = r.after.as_ref().filter(|p| !p.apps.is_empty()) {
        let _ = writeln!(s, "\nAplikacje (po aktualizacji):");
        for a in &after.apps {
            let icon = if a.outcome.is_ok() { "✔" } else { "✘" };
            let mut line = format!(
                "  {icon} {} [{}] {} · {}",
                a.name,
                a.backend,
                a.detail(),
                secs(a.elapsed_ms)
            );
            if let Some(ff) = a.first_frame_ms {
                let _ = write!(line, " · pierwsza klatka {ff} ms");
            }
            let _ = writeln!(s, "{line}");
        }
    } else if r.verdict != Verdict::NothingToDo && !r.apps_tested {
        let _ = writeln!(s, "\nAplikacje: nie testowano");
    }

    if !r.suspects.is_empty() {
        let _ = writeln!(s, "\nPodejrzane paczki:");
        for x in &r.suspects {
            let _ = writeln!(
                s,
                "  {} ({}) — {} {}",
                x.pkg,
                x.change,
                x.regressions,
                plural(x.regressions, "regresja", "regresje", "regresji")
            );
        }
        let _ = writeln!(
            s,
            "  Wstrzymaj np.: dubler hold {} --days 7",
            r.suspects[0].pkg
        );
    }

    if !r.notes.is_empty() {
        let _ = writeln!(s, "\nUwagi:");
        for n in &r.notes {
            let _ = writeln!(s, "  • {n}");
        }
    }

    if !r.holds.is_empty() {
        let list: Vec<String> = r
            .holds
            .iter()
            .map(|h| format!("{} (do: {})", h.pkg, h.until_text()))
            .collect();
        let _ = writeln!(s, "\nWstrzymane: {}", list.join(", "));
    }
    if r.snapshot_kept
        && let Some(p) = &r.snapshot
    {
        let _ = writeln!(
            s,
            "\nSnapshot zachowany: {} (usuń: dubler clean)",
            p.display()
        );
    }
    if let Some(p) = report_path {
        let _ = writeln!(s, "\nRaport: {}", p.display());
    }
    s
}

/// Katalog raportów.
pub struct ReportStore {
    dir: PathBuf,
}

impl ReportStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn save(&self, r: &Report) -> Result<PathBuf> {
        let p = self.path(&r.id);
        let mut json = serde_json::to_vec_pretty(r)?;
        json.push(b'\n');
        atomic_write(&p, &json, 0o644)?;
        Ok(p)
    }

    pub fn load(&self, id: &str) -> Result<Report> {
        if !valid_id(id) {
            bail!("nieprawidłowy identyfikator raportu: {id:?}");
        }
        let p = self.path(id);
        let s = fs::read_to_string(&p).with_context(|| format!("brak raportu {}", p.display()))?;
        serde_json::from_str(&s).with_context(|| format!("uszkodzony raport {}", p.display()))
    }

    /// Identyfikatory od najstarszego do najnowszego.
    pub fn ids(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(&self.dir)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        n.strip_suffix(".json")
                            .filter(|id| valid_id(id))
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default();
        v.sort_by_key(|a| id_key(a));
        v
    }

    pub fn latest(&self) -> Result<Option<Report>> {
        match self.ids().last() {
            Some(id) => self.load(id).map(Some),
            None => Ok(None),
        }
    }
}

/// `20261220-031500-10` sortuje się po `-9`.
fn id_key(id: &str) -> (String, u32) {
    let mut parts = id.splitn(3, '-');
    let base = format!(
        "{}-{}",
        parts.next().unwrap_or(""),
        parts.next().unwrap_or("")
    );
    let n = parts.next().and_then(|n| n.parse().ok()).unwrap_or(1);
    (base, n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::AppOutcome;
    use chrono::TimeZone;

    fn report(n: usize) -> Report {
        let mut r = Report::new(
            "20261220-031500",
            Local.with_ymd_and_hms(2026, 12, 20, 3, 15, 0).unwrap(),
        );
        r.packages = (0..n)
            .map(|i| PkgChange {
                name: format!("p{i}"),
                old: Some("1".into()),
                new: Some("2".into()),
            })
            .collect();
        r
    }

    #[test]
    fn polish_plurals() {
        let p = |n| plural(n, "paczka", "paczki", "paczek");
        assert_eq!(p(1), "paczka");
        assert_eq!(p(2), "paczki");
        assert_eq!(p(4), "paczki");
        assert_eq!(p(5), "paczek");
        assert_eq!(p(12), "paczek");
        assert_eq!(p(22), "paczki");
        assert_eq!(p(214), "paczek");
        assert_eq!(p(0), "paczek");
    }

    #[test]
    fn summaries() {
        let mut r = report(214);
        r.verdict = Verdict::Green;
        assert_eq!(
            summary(&r),
            "214 paczek przetestowanych: zero problemów, aktualizuj spokojnie."
        );
        r.regressions.push(Regression::new(
            RegressionKind::AppCrashed,
            Severity::Red,
            "mpv",
            "crash: SIGSEGV",
        ));
        r.regressions.push(Regression::new(
            RegressionKind::BootSlower,
            Severity::Warn,
            "rozruch",
            "wolniej",
        ));
        r.verdict = verdict_for(&r.regressions);
        assert_eq!(r.verdict, Verdict::Red);
        assert_eq!(
            summary(&r),
            "Wykryto 1 regresję po aktualizacji 214 paczek — wstrzymaj aktualizację."
        );
        r.regressions.remove(0);
        r.verdict = verdict_for(&r.regressions);
        assert_eq!(
            summary(&r),
            "214 paczek przetestowanych: bez krytycznych regresji, 1 ostrzeżenie — przejrzyj przed aktualizacją."
        );
        let mut one = report(1);
        one.verdict = Verdict::Green;
        assert!(summary(&one).starts_with("1 paczka przetestowana:"));
        one.verdict = Verdict::Error;
        one.error = Some("brak Btrfs".into());
        assert_eq!(summary(&one), "Test nie powiódł się: brak Btrfs");
        assert_eq!(verdict_for(&[]), Verdict::Green);
        assert_eq!(Verdict::Red.exit_code(), 2);
        assert_eq!(Verdict::Warn.exit_code(), 0);
    }

    #[test]
    fn renders_terminal_summary() {
        let mut r = report(20);
        let mut reg = Regression::new(
            RegressionKind::FailedUnit,
            Severity::Red,
            "foo.service",
            "nowa awaria jednostki",
        );
        reg.suspects = vec!["foo 1 → 2".into()];
        r.regressions.push(reg);
        r.verdict = Verdict::Red;
        r.summary = summary(&r);
        r.suspects.push(Suspect {
            pkg: "foo".into(),
            change: "1 → 2".into(),
            regressions: 1,
        });
        r.after = Some(Phase {
            boot: Some(BootResult {
                state: "degraded".into(),
                reached: true,
                boot_time_ms: Some(1500),
                failed_units: vec!["foo.service".into()],
                ..BootResult::default()
            }),
            apps: vec![AppResult {
                name: "mpv".into(),
                command: "mpv".into(),
                backend: "xvfb-run".into(),
                outcome: AppOutcome::Alive,
                exit_code: None,
                signal: None,
                elapsed_ms: 10_240,
                first_frame_ms: Some(80),
                stderr_errors: vec![],
                coredumps: vec![],
                coredump_check: None,
            }],
        });
        let text = render(&r, Some(Path::new("/var/lib/dubler/reports/x.json")));
        for want in [
            "✘ REGRESJE — Wykryto 1 regresję",
            "… i 5 kolejnych",
            "✘ [jednostka] foo.service: nowa awaria jednostki",
            "podejrzane: foo 1 → 2",
            "po: degraded · 1.5 s · nieudane jednostki: 1",
            "✔ mpv [xvfb-run] działa · 10.2 s · pierwsza klatka 80 ms",
            "dubler hold foo --days 7",
            "Raport: /var/lib/dubler/reports/x.json",
        ] {
            assert!(text.contains(want), "brak {want:?} w:\n{text}");
        }
    }

    #[test]
    fn store_roundtrip_and_latest() {
        let t = tempfile::tempdir().unwrap();
        let st = ReportStore::new(t.path().join("reports"));
        assert!(st.latest().unwrap().is_none());
        let mut a = report(1);
        a.verdict = Verdict::Green;
        let mut b = report(2);
        b.id = "20261220-031500-2".into();
        let mut c = report(3);
        c.id = "20261220-031500-10".into();
        for r in [&a, &c, &b] {
            st.save(r).unwrap();
        }
        fs::write(t.path().join("reports/junk.txt"), "x").unwrap();
        assert_eq!(
            st.ids(),
            ["20261220-031500", "20261220-031500-2", "20261220-031500-10"]
        );
        assert_eq!(st.latest().unwrap().unwrap().id, "20261220-031500-10");
        assert_eq!(st.load("20261220-031500").unwrap(), a);
        assert!(st.load("../../etc/passwd").is_err());
        assert!(st.load("nope").is_err());
    }

    #[test]
    fn auto_hold_only_for_an_unambiguous_red() {
        let mut r = Report::new("x", chrono::Local::now());
        let sus = |pkg: &str| Suspect {
            pkg: pkg.into(),
            change: "1-1 → 2-1".into(),
            regressions: 1,
        };
        r.verdict = Verdict::Red;
        r.suspects = vec![sus("mesa")];
        assert_eq!(auto_hold_target(&r), Some("mesa"));
        r.suspects.push(sus("llvm-libs"));
        assert_eq!(
            auto_hold_target(&r),
            None,
            "dwóch podejrzanych – niejednoznaczne"
        );
        r.suspects = Vec::new();
        assert_eq!(auto_hold_target(&r), None, "brak wskazania");
        r.suspects = vec![sus("mesa")];
        for v in [
            Verdict::Warn,
            Verdict::Green,
            Verdict::Error,
            Verdict::NeedsDecision,
        ] {
            r.verdict = v;
            assert_eq!(auto_hold_target(&r), None, "{v:?}");
        }
    }

    /// Aplikacja, która nie uruchomiła się ani przed, ani po, niczego nie dowodzi.
    #[test]
    fn green_admits_untested_apps() {
        let mut r = report(2);
        r.verdict = Verdict::Green;
        let app = |name: &str, outcome: &str| -> crate::apps::AppResult {
            serde_json::from_value(serde_json::json!({
                "name": name, "command": name, "backend": "xvfb-run",
                "outcome": outcome, "elapsed_ms": 1
            }))
            .unwrap()
        };
        r.after = Some(Phase {
            boot: None,
            apps: vec![app("foot", "alive"), app("mpv", "not-found")],
        });
        let s = summary(&r);
        assert!(s.contains("nie sprawdzono 1 z 2 aplikacji: mpv"), "{s}");
        assert!(!s.contains("aktualizuj spokojnie"), "{s}");
    }
}
