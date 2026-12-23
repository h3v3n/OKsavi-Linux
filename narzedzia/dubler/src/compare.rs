//! Porównanie przebiegu bazowego (przed aktualizacją) z przebiegiem po niej.
//! Raportujemy tylko to, co jest nowe — problemy istniejące wcześniej trafiają
//! do uwag, a nie do regresji.

use std::collections::HashSet;

use crate::config::{Config, matches_any};
use crate::journal::normalize;
use crate::report::{Phase, Ref, Regression, RegressionKind, Severity};
use crate::shell;

const MAX_JOURNAL: usize = 20;

pub fn compare(
    baseline: Option<&Phase>,
    after: &Phase,
    cfg: &Config,
) -> (Vec<Regression>, Vec<String>) {
    let mut regs = Vec::new();
    let mut notes = Vec::new();
    compare_boot(baseline, after, cfg, &mut regs, &mut notes);
    compare_apps(baseline, after, &mut regs, &mut notes);
    if baseline.is_none() {
        notes.push(
            "brak przebiegu bazowego ([update] baseline = false): nie da się odróżnić nowych \
             problemów od starych, więc zgłaszamy je jako ostrzeżenia"
                .into(),
        );
        for r in &mut regs {
            if !matches!(
                r.kind,
                RegressionKind::BootFailed | RegressionKind::UpdateFailed
            ) {
                r.severity = Severity::Warn;
            }
        }
    }
    (regs, notes)
}

fn compare_boot(
    baseline: Option<&Phase>,
    after: &Phase,
    cfg: &Config,
    regs: &mut Vec<Regression>,
    notes: &mut Vec<String>,
) {
    let Some(ab) = &after.boot else { return };
    let bb = baseline.and_then(|p| p.boot.as_ref());

    if let Some(b) = bb.filter(|b| !b.reached) {
        notes.push(format!(
            "kopia nie uruchamiała się poprawnie już przed aktualizacją ({}) — wyniki rozruchu są mniej wiarygodne",
            b.state
        ));
    }
    if !ab.reached && bb.is_none_or(|b| b.reached) {
        let mut detail = ab.state.clone();
        if let Some(last) = ab.console_tail.last() {
            detail.push_str(&format!(" — ostatnia linia konsoli: {last}"));
        }
        regs.push(Regression::new(
            RegressionKind::BootFailed,
            Severity::Red,
            "rozruch kopii",
            detail,
        ));
    }

    let base_units: HashSet<&String> = bb
        .map(|b| b.failed_units.iter().collect())
        .unwrap_or_default();
    for u in &ab.failed_units {
        if base_units.contains(u) {
            notes.push(format!("{u}: nie działała także przed aktualizacją"));
            continue;
        }
        if matches_any(&cfg.boot.ignore_units, u) {
            continue;
        }
        regs.push(
            Regression::new(
                RegressionKind::FailedUnit,
                Severity::Red,
                u,
                "jednostka pada po aktualizacji",
            )
            .with_refs(vec![Ref::Unit(u.clone())]),
        );
    }

    let base_keys: HashSet<String> = bb
        .map(|b| b.journal_errors.iter().map(|e| e.key()).collect())
        .unwrap_or_default();
    let mut seen = HashSet::new();
    let mut extra = 0usize;
    for e in &ab.journal_errors {
        if cfg
            .boot
            .ignore_journal
            .iter()
            .any(|p| e.message.contains(p.as_str()))
        {
            continue;
        }
        let key = e.key();
        if base_keys.contains(&key) || !seen.insert(key) {
            continue;
        }
        if seen.len() > MAX_JOURNAL {
            extra += 1;
            continue;
        }
        let mut refs = Vec::new();
        if let Some(x) = &e.exe {
            refs.push(Ref::Exe(x.clone()));
        }
        if let Some(u) = &e.unit {
            refs.push(Ref::Unit(u.clone()));
        }
        let sev = if e.is_critical() {
            Severity::Red
        } else {
            Severity::Warn
        };
        regs.push(
            Regression::new(RegressionKind::JournalError, sev, e.source(), &e.message)
                .with_refs(refs),
        );
    }
    if extra > 0 {
        notes.push(format!(
            "pominięto {extra} kolejnych nowych błędów journala (pełna lista w raporcie JSON)"
        ));
    }

    if let (Some(b), Some(a)) = (bb.and_then(|b| b.boot_time_ms), ab.boot_time_ms)
        && b > 0
        && a.saturating_sub(b) >= 1000
        && a * 100 > b * (100 + u64::from(cfg.boot.boot_time_warn_pct))
    {
        let pct = (a - b) * 100 / b;
        regs.push(Regression::new(
            RegressionKind::BootSlower,
            Severity::Warn,
            "rozruch kopii",
            format!(
                "{:.1} s → {:.1} s (+{pct}%)",
                b as f64 / 1000.0,
                a as f64 / 1000.0
            ),
        ));
    }
}

fn exe_ref(command: &str) -> Vec<Ref> {
    shell::split(command)
        .ok()
        .and_then(|w| w.into_iter().next())
        .map(|w| vec![Ref::Exe(w)])
        .unwrap_or_default()
}

fn compare_apps(
    baseline: Option<&Phase>,
    after: &Phase,
    regs: &mut Vec<Regression>,
    notes: &mut Vec<String>,
) {
    for a in &after.apps {
        let b = baseline.and_then(|p| p.apps.iter().find(|x| x.name == a.name));
        if !a.outcome.is_ok() {
            match b {
                Some(b) if !b.outcome.is_ok() => {
                    notes.push(format!(
                        "{}: {} — tak samo przed aktualizacją",
                        a.name,
                        a.detail()
                    ));
                }
                _ => {
                    let kind = if a.outcome == crate::apps::AppOutcome::Crashed {
                        RegressionKind::AppCrashed
                    } else {
                        RegressionKind::AppFailed
                    };
                    let mut detail = a.detail();
                    if let Some(first) = a.stderr_errors.first() {
                        detail.push_str(&format!(" — {first}"));
                    }
                    regs.push(
                        Regression::new(kind, Severity::Red, &a.name, detail)
                            .with_refs(exe_ref(&a.command)),
                    );
                }
            }
            continue;
        }
        let Some(b) = b else { continue };
        if !b.outcome.is_ok() {
            notes.push(format!(
                "{}: przed aktualizacją {}, teraz działa",
                a.name,
                b.detail()
            ));
            continue;
        }
        let old: HashSet<String> = b.stderr_errors.iter().map(|l| normalize(l)).collect();
        let new: Vec<&String> = a
            .stderr_errors
            .iter()
            .filter(|l| !old.contains(&normalize(l)))
            .collect();
        if let Some(first) = new.first() {
            let more = if new.len() > 1 {
                format!(" (+{} kolejnych)", new.len() - 1)
            } else {
                String::new()
            };
            regs.push(
                Regression::new(
                    RegressionKind::AppStderr,
                    Severity::Warn,
                    &a.name,
                    format!("nowe błędy na stderr: {first}{more}"),
                )
                .with_refs(exe_ref(&a.command)),
            );
        }
        if let (Some(fb), Some(fa)) = (b.first_frame_ms, a.first_frame_ms)
            && fa > fb * 2
            && fa - fb >= 200
        {
            regs.push(
                Regression::new(
                    RegressionKind::AppSlower,
                    Severity::Warn,
                    &a.name,
                    format!("pierwsza klatka: {fb} ms → {fa} ms"),
                )
                .with_refs(exe_ref(&a.command)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{AppOutcome, AppResult};
    use crate::container::BootResult;
    use crate::journal::JournalEntry;

    fn boot(units: &[&str], errs: &[(&str, u8)], ms: Option<u64>) -> BootResult {
        BootResult {
            state: "degraded".into(),
            reached: true,
            failed_units: units.iter().map(|s| s.to_string()).collect(),
            journal_errors: errs
                .iter()
                .map(|(m, p)| JournalEntry {
                    priority: *p,
                    unit: Some("x.service".into()),
                    ident: Some("x".into()),
                    exe: Some("/usr/bin/x".into()),
                    message: m.to_string(),
                })
                .collect(),
            boot_time_ms: ms,
            ..BootResult::default()
        }
    }

    fn app(name: &str, outcome: AppOutcome, errs: &[&str]) -> AppResult {
        AppResult {
            name: name.into(),
            command: format!("{name} --flag"),
            backend: "xvfb-run".into(),
            outcome,
            exit_code: None,
            signal: (outcome == AppOutcome::Crashed).then_some(11),
            elapsed_ms: 10_000,
            first_frame_ms: None,
            stderr_errors: errs.iter().map(|s| s.to_string()).collect(),
            coredumps: Vec::new(),
            coredump_check: None,
        }
    }

    #[test]
    fn healthy_update_has_no_regressions() {
        let b = Phase {
            boot: Some(boot(&["a.service"], &[("err 1", 3)], Some(1000))),
            apps: vec![app("mpv", AppOutcome::Alive, &["ERROR x 1"])],
        };
        let a = Phase {
            boot: Some(boot(&["a.service"], &[("err 2", 3)], Some(1100))),
            apps: vec![app("mpv", AppOutcome::Alive, &["ERROR x 2"])],
        };
        let (regs, notes) = compare(Some(&b), &a, &Config::default());
        assert!(regs.is_empty(), "{regs:?}");
        assert_eq!(notes, ["a.service: nie działała także przed aktualizacją"]);
    }

    #[test]
    fn detects_boot_regressions() {
        let mut cfg = Config::default();
        cfg.boot.ignore_journal = vec!["noise".into()];
        let b = Phase {
            boot: Some(boot(&[], &[], Some(1000))),
            apps: vec![],
        };
        let a = Phase {
            boot: Some(boot(
                &["new.service", "NetworkManager-wait-online.service"],
                &[
                    ("kernel oops", 2),
                    ("minor", 3),
                    ("minor", 3),
                    ("noise here", 3),
                ],
                Some(3000),
            )),
            apps: vec![],
        };
        let (regs, _) = compare(Some(&b), &a, &cfg);
        let kinds: Vec<(RegressionKind, Severity, &str)> = regs
            .iter()
            .map(|r| (r.kind, r.severity, r.subject.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                (RegressionKind::FailedUnit, Severity::Red, "new.service"),
                (RegressionKind::JournalError, Severity::Red, "x"),
                (RegressionKind::JournalError, Severity::Warn, "x"),
                (RegressionKind::BootSlower, Severity::Warn, "rozruch kopii"),
            ]
        );
        assert_eq!(regs[0].refs, [Ref::Unit("new.service".into())]);
        assert_eq!(
            regs[1].refs,
            [Ref::Exe("/usr/bin/x".into()), Ref::Unit("x.service".into())]
        );
        assert!(regs[3].detail.contains("+200%"));
    }

    #[test]
    fn boot_failure_only_counts_if_baseline_booted() {
        let mut dead = boot(&[], &[], None);
        dead.reached = false;
        dead.state = "brak odpowiedzi".into();
        dead.console_tail = vec!["Freezing execution.".into()];
        let ok = Phase {
            boot: Some(boot(&[], &[], None)),
            apps: vec![],
        };
        let bad = Phase {
            boot: Some(dead),
            apps: vec![],
        };
        let (regs, _) = compare(Some(&ok), &bad, &Config::default());
        assert_eq!(regs[0].kind, RegressionKind::BootFailed);
        assert!(regs[0].detail.contains("Freezing execution."));
        let (regs, notes) = compare(Some(&bad), &bad, &Config::default());
        assert!(regs.is_empty());
        assert!(notes[0].contains("już przed aktualizacją"));
    }

    #[test]
    fn detects_app_regressions() {
        let b = Phase {
            boot: None,
            apps: vec![
                app("mpv", AppOutcome::Alive, &[]),
                app("gimp", AppOutcome::Alive, &[]),
                app("old", AppOutcome::Failed, &[]),
                app("fixed", AppOutcome::Crashed, &[]),
                app("loud", AppOutcome::Alive, &["error: a 1"]),
            ],
        };
        let mut a = b.clone();
        a.apps[0] = app("mpv", AppOutcome::Crashed, &["Segmentation fault"]);
        a.apps[1] = app("gimp", AppOutcome::NotFound, &[]);
        a.apps[3] = app("fixed", AppOutcome::Alive, &[]);
        a.apps[4] = app("loud", AppOutcome::Alive, &["error: a 2", "fatal: b"]);
        a.apps[4].first_frame_ms = Some(900);
        let mut b2 = b.clone();
        b2.apps[4].first_frame_ms = Some(100);
        let (regs, notes) = compare(Some(&b2), &a, &Config::default());
        let got: Vec<(RegressionKind, Severity, &str)> = regs
            .iter()
            .map(|r| (r.kind, r.severity, r.subject.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (RegressionKind::AppCrashed, Severity::Red, "mpv"),
                (RegressionKind::AppFailed, Severity::Red, "gimp"),
                (RegressionKind::AppStderr, Severity::Warn, "loud"),
                (RegressionKind::AppSlower, Severity::Warn, "loud"),
            ]
        );
        assert_eq!(regs[0].detail, "crash: SIGSEGV — Segmentation fault");
        assert_eq!(regs[0].refs, [Ref::Exe("mpv".into())]);
        assert_eq!(regs[2].detail, "nowe błędy na stderr: fatal: b");
        assert_eq!(notes.len(), 2);
    }

    #[test]
    fn without_baseline_everything_is_a_warning_except_boot() {
        let a = Phase {
            boot: Some(boot(&["x.service"], &[], None)),
            apps: vec![app("mpv", AppOutcome::Crashed, &[])],
        };
        let (regs, notes) = compare(None, &a, &Config::default());
        assert_eq!(regs.len(), 2);
        assert!(regs.iter().all(|r| r.severity == Severity::Warn));
        assert!(notes.last().unwrap().contains("brak przebiegu bazowego"));
    }
}
