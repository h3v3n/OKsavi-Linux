//! Przebieg `dubler run`: snapshot → `pacman -Sy` → przebieg bazowy →
//! `pacman -Su` → rozruch i aplikacje po aktualizacji → porównanie →
//! wskazanie paczek → raport. Snapshot znika zawsze (RAII), chyba że
//! użyto `--keep-snapshot`.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use chrono::Local;

use crate::apps::{self, AppRunner, AppSpec};
use crate::blame;
use crate::compare;
use crate::config::Config;
use crate::container::{self, BootOpts, ExecOpts, exec_spec};
use crate::fsutil::{Lock, ensure_dir};
use crate::holds::HoldStore;
use crate::paths::{self, Paths};
use crate::pkgs;
use crate::report::{
    Phase, Regression, RegressionKind, Report, ReportStore, Severity, Verdict, summary, verdict_for,
};
use crate::runner::{CmdOutput, Interrupted, Runner, is_interrupted, tail_lines};
use crate::snapshot::{self, Snapshot};

#[derive(Debug, Clone, Copy, Default)]
pub struct RunOptions {
    pub no_apps: bool,
    pub keep_snapshot: bool,
}

pub struct Orchestrator<'a> {
    pub runner: &'a dyn Runner,
    pub paths: &'a Paths,
    pub cfg: &'a Config,
    pub opts: RunOptions,
    pub interrupt: Arc<AtomicBool>,
    pub progress: &'a mut dyn Write,
    /// Odstęp między próbami połączenia z uruchamianym kontenerem.
    pub boot_poll: Duration,
}

/// Aplikacje do testu i kontekst ich uruchamiania.
struct AppPlan {
    apps: Vec<AppSpec>,
    user: Option<String>,
}

impl Orchestrator<'_> {
    fn say(&mut self, msg: impl AsRef<str>) {
        let _ = writeln!(self.progress, "» {}", msg.as_ref());
    }

    fn check_interrupt(&self) -> Result<()> {
        if self.interrupt.load(Ordering::SeqCst) {
            return Err(Interrupted.into());
        }
        Ok(())
    }

    pub fn report_store(&self) -> ReportStore {
        ReportStore::new(self.paths.host(&self.cfg.paths.report_dir))
    }

    /// Pełny przebieg. Raport jest zapisywany także po błędzie i przerwaniu;
    /// `Err` oznacza, że nie dało się nawet zacząć (np. trwa inny test).
    pub fn run(&mut self) -> Result<(Report, std::path::PathBuf)> {
        let _lock = Lock::try_acquire(&self.paths.host(paths::RUN_LOCK), "Test dublera")?;
        let started = Local::now();
        let store = self.report_store();
        let snap_dir = self.paths.host(&self.cfg.paths.snapshot_dir);
        let id = snapshot::new_id(started, |id| {
            snap_dir.join(id).exists() || store.path(id).exists()
        });
        let mut report = Report::new(id, started);

        if let Err(e) = self.execute(&mut report) {
            if is_interrupted(&e) {
                report.verdict = Verdict::Interrupted;
                report.error = Some(Interrupted.to_string());
            } else {
                report.verdict = Verdict::Error;
                report.error = Some(format!("{e:#}"));
            }
        }
        report.finished = Some(Local::now().fixed_offset());
        report.summary = summary(&report);
        let path = store.save(&report)?;
        Ok((report, path))
    }

    fn execute(&mut self, report: &mut Report) -> Result<()> {
        let now = Local::now();
        let holds = HoldStore::new(self.paths.host(&self.cfg.paths.ignore_file));
        for h in holds.prune(now)? {
            report
                .notes
                .push(format!("wygasło wstrzymanie paczki {}", h.pkg));
        }
        report.holds = holds.load()?;

        let db_lock = self.paths.host(paths::PACMAN_DB_LOCK);
        if db_lock.exists() {
            bail!(
                "pacman na hoście trzyma blokadę {} — poczekaj na koniec transakcji \
                 (albo usuń martwą blokadę) i spróbuj ponownie",
                db_lock.display()
            );
        }

        snapshot::ensure_btrfs(self.runner, self.paths.root(), "system plików /")?;
        let snap_dir = self.paths.host(&self.cfg.paths.snapshot_dir);
        ensure_dir(&snap_dir)?;
        snapshot::ensure_btrfs(self.runner, &snap_dir, "katalog snapshotów")?;

        let plan = self.plan_apps(report)?;
        self.check_interrupt()?;

        self.say(format!(
            "Tworzę snapshot {} …",
            snap_dir.join(&report.id).display()
        ));
        let mut snap = Snapshot::create(self.runner, self.paths.root(), &snap_dir, &report.id)?;
        report.snapshot = Some(snap.path().to_path_buf());
        if self.opts.keep_snapshot {
            snap.keep();
            report.snapshot_kept = true;
        }
        let root = snap.path().to_path_buf();
        snapshot::prepare(&root, &self.cfg.boot.mask_units)?;
        self.check_interrupt()?;

        self.say("Synchronizuję bazy paczek w kopii (pacman -Sy) …");
        self.pacman(&root, &["-Sy", "--noconfirm"])?
            .check_ok("pacman -Sy")?;
        let qu = self.pacman(&root, &["-Qu"])?;
        let pending = match qu.code {
            Some(0) => pkgs::parse_upgrades(&qu.stdout),
            Some(1) if qu.stdout.trim().is_empty() => Vec::new(),
            _ => bail!(
                "pacman -Qu w kopii: {}\n{}",
                qu.status_text(),
                tail_lines(&qu.stderr, 8)
            ),
        };
        let ignored: Vec<String> = pending
            .iter()
            .filter(|u| u.ignored)
            .map(|u| u.name.clone())
            .collect();
        if !ignored.is_empty() {
            report
                .notes
                .push(format!("pominięte przez IgnorePkg: {}", ignored.join(", ")));
        }
        let todo = pending.iter().filter(|u| !u.ignored).count();
        report.pending = pending;
        if todo == 0 {
            report.verdict = Verdict::NothingToDo;
            self.say("Brak aktualizacji.");
            return self.finish(snap, report);
        }
        self.say(format!(
            "Do aktualizacji: {todo} {}.",
            crate::report::plural(todo, "paczka", "paczki", "paczek")
        ));
        let before = pkgs::parse_query(&self.pacman(&root, &["-Q"])?.check_ok("pacman -Q")?.stdout);

        if self.cfg.update.baseline {
            report.baseline = Some(self.phase(&root, &report.id, "przed aktualizacją", &plan)?);
        }
        self.check_interrupt()?;

        self.say("Aktualizuję kopię (pacman -Su --noconfirm) …");
        let mut su: Vec<&str> = vec!["-Su", "--noconfirm"];
        su.extend(self.cfg.update.extra_pacman_args.iter().map(String::as_str));
        let out = self.pacman(&root, &su)?;
        let after_q =
            pkgs::parse_query(&self.pacman(&root, &["-Q"])?.check_ok("pacman -Q")?.stdout);
        report.packages = pkgs::diff(&before, &after_q);
        if !out.success() {
            let all = format!("{}\n{}", out.stdout, out.stderr);
            let tail = tail_lines(&all, 6);
            if out.timed_out {
                bail!("pacman -Su w kopii przekroczył limit czasu (to nie jest regresja):\n{tail}");
            }
            match pkgs::classify_su_failure(&all) {
                pkgs::SuFailure::Network(line) => bail!(
                    "błąd sieci podczas pacman -Su w kopii (to nie jest regresja paczek): {line}"
                ),
                pkgs::SuFailure::NeedsDecision(why) => {
                    self.say(format!("Aktualizacja wymaga decyzji: {why}"));
                    report.decision = Some(why);
                    report
                        .notes
                        .push(format!("pacman -Su ({}):\n{tail}", out.status_text()));
                    report.verdict = Verdict::NeedsDecision;
                    return self.finish(snap, report);
                }
                pkgs::SuFailure::Real => {}
            }
            report.regressions.push(Regression::new(
                RegressionKind::UpdateFailed,
                Severity::Red,
                "pacman -Su",
                format!(
                    "aktualizacja w kopii nie powiodła się ({}):\n{tail}",
                    out.status_text()
                ),
            ));
            report.verdict = Verdict::Red;
            return self.finish(snap, report);
        }
        self.check_interrupt()?;

        let after = self.phase(&root, &report.id, "po aktualizacji", &plan)?;
        let (mut regs, notes) = compare::compare(report.baseline.as_ref(), &after, self.cfg);
        report.after = Some(after);
        report.notes.extend(notes);
        if !regs.is_empty() {
            self.say("Szukam winnych paczek …");
            report.suspects = blame::blame(self.runner, &root, &mut regs, &report.packages);
        }
        report.verdict = verdict_for(&regs);
        report.regressions = regs;
        self.finish(snap, report)
    }

    /// Jawne usunięcie snapshotu (błąd trafia do uwag, nie psuje werdyktu).
    fn finish(&mut self, mut snap: Snapshot<'_>, report: &mut Report) -> Result<()> {
        if snap.is_kept() {
            return Ok(());
        }
        self.say("Usuwam snapshot …");
        if let Err(e) = snap.delete() {
            report.notes.push(format!(
                "nie udało się usunąć snapshotu: {e:#} (użyj `dubler clean`)"
            ));
        }
        Ok(())
    }

    fn plan_apps(&mut self, report: &mut Report) -> Result<AppPlan> {
        let a = &self.cfg.apps;
        if self.opts.no_apps || !a.enabled {
            return Ok(AppPlan {
                apps: Vec::new(),
                user: None,
            });
        }
        let detected = if a.auto_detect {
            let (d, warn) = apps::detect(self.runner, self.paths, a, self.cfg.timeouts.app);
            report.notes.extend(warn);
            d
        } else {
            Vec::new()
        };
        let list = apps::select(a, self.cfg.timeouts.app, detected)?;
        let passwd = fs::read_to_string(self.paths.host(paths::PASSWD)).unwrap_or_default();
        let user = apps::resolve_user(&a.user, &passwd)?;
        report.apps_tested = !list.is_empty();
        if list.is_empty() {
            report
                .notes
                .push("brak aplikacji do testu (dodaj [[apps.list]] w /etc/dubler.toml)".into());
        }
        Ok(AppPlan { apps: list, user })
    }

    fn pacman(&mut self, root: &Path, args: &[&str]) -> Result<CmdOutput> {
        let mut binds = Vec::new();
        let cache = self.paths.host(&self.cfg.paths.pkg_cache);
        if self.cfg.update.share_pkg_cache && cache.is_dir() {
            binds.push(format!(
                "{}:{}",
                cache.display(),
                self.cfg.paths.pkg_cache.display()
            ));
        }
        let opts = ExecOpts {
            binds,
            timeout: Some(self.cfg.timeouts.update()),
            ..ExecOpts::default()
        };
        let mut cmd = vec!["pacman".to_string()];
        cmd.extend(args.iter().map(|s| s.to_string()));
        self.runner.run(&exec_spec(root, &opts, &cmd))
    }

    fn phase(&mut self, root: &Path, id: &str, label: &str, plan: &AppPlan) -> Result<Phase> {
        self.say(format!("Rozruch kopii ({label}) …"));
        let opts = BootOpts {
            machine: snapshot::machine_name(id),
            private_network: self.cfg.boot.private_network,
            boot_timeout: self.cfg.timeouts.boot(),
            shutdown_timeout: self.cfg.timeouts.shutdown(),
            poll: self.boot_poll,
        };
        let boot = container::boot(self.runner, root, &opts)?;
        self.say(format!(
            "  stan: {} · nieudane jednostki: {} · błędy journala: {}",
            boot.state,
            boot.failed_units.len(),
            boot.journal_errors.len()
        ));
        self.check_interrupt()?;

        let mut results = Vec::new();
        if !plan.apps.is_empty() {
            self.say(format!("Aplikacje ({label}): {}", plan.apps.len()));
            let home = self.paths.host(paths::HOME);
            let ar = AppRunner {
                runner: self.runner,
                root,
                user: plan.user.clone(),
                home_overlay: (self.cfg.apps.home_overlay && home.is_dir())
                    .then(|| format!("{}::/home", home.display())),
                private_network: self.cfg.apps.private_network,
                custom_wrapper: self.cfg.apps.custom_wrapper.clone(),
                scope_prefix: format!(
                    "dubler-{id}-{}",
                    if label.starts_with("przed") {
                        "przed"
                    } else {
                        "po"
                    }
                ),
            };
            for app in &plan.apps {
                let r = ar.run(app)?;
                let _ = writeln!(self.progress, "  {}: {}", r.name, r.detail());
                results.push(r);
            }
        }
        Ok(Phase {
            boot: Some(boot),
            apps: results,
        })
    }
}

trait CheckOk {
    fn check_ok(self, what: &str) -> Result<CmdOutput>;
}

impl CheckOk for CmdOutput {
    fn check_ok(self, what: &str) -> Result<CmdOutput> {
        if self.success() {
            return Ok(self);
        }
        let tail = tail_lines(&self.stderr, 8);
        bail!(
            "{what} w kopii nie powiódł się ({}){}{tail}",
            self.status_text(),
            if tail.is_empty() { "" } else { ":\n" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppEntry;
    use crate::testing::{FakeRunner, FakeSpawn};
    use std::cell::Cell;
    use std::rc::Rc;

    struct World {
        _dir: tempfile::TempDir,
        paths: Paths,
        cfg: Config,
    }

    fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("etc")).unwrap();
        fs::write(
            r.join("etc/passwd"),
            "root:x:0:0::/root:/bin/bash\nala:x:1000:1000::/home/ala:/bin/bash\n",
        )
        .unwrap();
        fs::create_dir_all(r.join("home/ala")).unwrap();
        fs::create_dir_all(r.join("var/cache/pacman/pkg")).unwrap();
        let mut cfg = Config::default();
        cfg.apps.auto_detect = false;
        cfg.apps.list = vec![AppEntry {
            name: "mpv".into(),
            command: "mpv --idle".into(),
            gui: true,
            backend: None,
            timeout: None,
        }];
        World {
            paths: Paths::new(r),
            _dir: dir,
            cfg,
        }
    }

    fn make_snapshot(dest: &str) -> Result<CmdOutput> {
        let d = Path::new(dest);
        fs::create_dir_all(d.join("usr/bin"))?;
        fs::write(d.join("usr/bin/pacman"), "")?;
        fs::write(d.join("usr/bin/mpv"), "")?;
        let db = d.join("var/lib/pacman/local/mpv-1-1");
        fs::create_dir_all(&db)?;
        fs::write(db.join("desc"), "%NAME%\nmpv\n\n")?;
        fs::write(db.join("files"), "%FILES%\nusr/bin/mpv\n\n")?;
        fs::create_dir_all(d.join("etc"))?;
        Ok(CmdOutput::ok(""))
    }

    /// Atrapa całego systemu; `crash` = mpv pada po aktualizacji.
    fn fake(crash: bool) -> FakeRunner {
        let f = FakeRunner::new();
        let upgraded = Rc::new(Cell::new(false));
        f.on(&["stat", "-f"], CmdOutput::ok("btrfs\n"));
        f.on(
            &["coredumpctl"],
            CmdOutput::exit(1, "", "No coredumps found.\n"),
        );
        f.on_fn(&["btrfs", "subvolume", "snapshot"], |s| {
            make_snapshot(&s.args[3])
        });
        f.on_fn(&["btrfs", "subvolume", "delete"], |s| {
            fs::remove_dir_all(&s.args[2])?;
            Ok(CmdOutput::ok(""))
        });
        f.on(
            &["-- pacman -Sy --noconfirm"],
            CmdOutput::ok(":: Synchronizing package databases...\n"),
        );
        let u = upgraded.clone();
        f.on_fn(&["-- pacman -Q"], move |_| {
            Ok(CmdOutput::ok(if u.get() {
                "mpv 2-1\nlinux 6.2-1\nbash 5-1\n"
            } else {
                "mpv 1-1\nlinux 6.1-1\nbash 5-1\n"
            }))
        });
        f.on(
            &["-- pacman -Qu"],
            CmdOutput::ok("mpv 1-1 -> 2-1\nlinux 6.1-1 -> 6.2-1\n"),
        );
        let u = upgraded.clone();
        f.on_fn(&["-- pacman -Su --noconfirm"], move |_| {
            u.set(true);
            Ok(CmdOutput::ok(""))
        });
        f.on_spawn(&["systemd-nspawn", "--boot"], FakeSpawn::alive());
        f.on(&["is-system-running"], CmdOutput::ok("running\n"));
        f.on(&["systemctl", "--failed"], CmdOutput::ok(""));
        f.on(&["journalctl", "--machine="], CmdOutput::ok(""));
        f.on(
            &["systemd-analyze"],
            CmdOutput::ok("Startup finished in 1.2s (userspace)\n"),
        );
        f.on(&["machinectl", "poweroff"], CmdOutput::ok(""));
        let u = upgraded;
        f.on_fn(&["systemd-nspawn", "dubler-app mpv"], move |_| {
            Ok(if crash && u.get() {
                CmdOutput::exit(139, "", "mpv: Segmentation fault\n@@dubler-status 139\n")
            } else {
                CmdOutput::exit(124, "", "")
            })
        });
        f.on(&["-- ldd"], CmdOutput::ok(""));
        f
    }

    fn run(
        w: &World,
        f: &FakeRunner,
        opts: RunOptions,
        interrupt: Arc<AtomicBool>,
    ) -> (Report, String) {
        let mut out = Vec::new();
        let mut o = Orchestrator {
            runner: f,
            paths: &w.paths,
            cfg: &w.cfg,
            opts,
            interrupt,
            progress: &mut out,
            boot_poll: Duration::from_millis(1),
        };
        let (r, path) = o.run().unwrap();
        assert!(path.is_file());
        (r, String::from_utf8(out).unwrap())
    }

    fn snapshots(w: &World) -> Vec<std::path::PathBuf> {
        snapshot::list(&w.paths.host("/var/lib/dubler/snapshots"))
    }

    #[test]
    fn green_run() {
        let w = world();
        let f = fake(false);
        let (r, progress) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::Green, "{r:#?}");
        assert_eq!(
            r.summary,
            "2 paczki przetestowane: zero problemów, aktualizuj spokojnie."
        );
        assert_eq!(r.packages.len(), 2);
        assert!(r.regressions.is_empty());
        assert_eq!(r.baseline.as_ref().unwrap().apps.len(), 1);
        assert_eq!(
            r.after
                .as_ref()
                .unwrap()
                .boot
                .as_ref()
                .unwrap()
                .boot_time_ms,
            Some(1200)
        );
        assert!(snapshots(&w).is_empty(), "snapshot powinien zniknąć");
        assert!(progress.contains("Tworzę snapshot"));

        let calls = f.calls();
        let pos = |needle: &str| calls.iter().position(|c| c.contains(needle)).unwrap();
        assert!(pos("subvolume snapshot") < pos("pacman -Sy"));
        assert!(pos("pacman -Sy") < pos("pacman -Su"));
        assert!(pos("pacman -Su") < pos("subvolume delete"));
        assert_eq!(f.count(&["--boot"]), 2);
        assert!(f.called(&["--bind=", "/var/cache/pacman/pkg:/var/cache/pacman/pkg"]));
        assert!(f.called(&["dubler-app mpv --idle", "--user=ala", "/home::/home"]));
        let snap = r.snapshot.unwrap();
        let mid = calls.iter().find(|c| c.contains("--boot")).unwrap();
        assert!(mid.contains(&format!("--directory={}", snap.display())));
    }

    #[test]
    fn red_run_points_at_package() {
        let w = world();
        let f = fake(true);
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::Red);
        assert_eq!(r.regressions.len(), 1);
        let g = &r.regressions[0];
        assert_eq!(g.kind, RegressionKind::AppCrashed);
        assert_eq!(g.suspects, ["mpv 1-1 → 2-1"]);
        assert_eq!(r.suspects[0].pkg, "mpv");
        assert!(r.summary.starts_with("Wykryto 1 regresję"));
        assert!(snapshots(&w).is_empty());
    }

    #[test]
    fn nothing_to_do() {
        let w = world();
        let f = fake(false);
        f.on(&["-- pacman -Qu"], CmdOutput::exit(1, "", ""));
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::NothingToDo);
        assert!(!f.called(&["--boot"]));
        assert!(snapshots(&w).is_empty());
    }

    #[test]
    fn only_ignored_updates_means_nothing_to_do() {
        let w = world();
        let f = fake(false);
        f.on(
            &["-- pacman -Qu"],
            CmdOutput::ok("linux 6.1-1 -> 6.2-1 [ignored]\n"),
        );
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::NothingToDo);
        assert!(r.notes.iter().any(|n| n.contains("IgnorePkg: linux")));
    }

    #[test]
    fn refuses_non_btrfs_without_touching_anything() {
        let w = world();
        let f = fake(false);
        f.on(&["stat", "-f"], CmdOutput::ok("ext2/ext3\n"));
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::Error);
        assert!(r.error.unwrap().contains("nie leży na Btrfs"));
        assert!(!f.called(&["btrfs"]));
        assert_eq!(r.verdict.exit_code(), 1);
    }

    #[test]
    fn interrupt_cleans_up_snapshot() {
        let w = world();
        let f = fake(false);
        f.on_fn(&["-- pacman -Sy"], |_| Err(Interrupted.into()));
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::Interrupted);
        assert!(f.called(&["subvolume delete"]));
        assert!(snapshots(&w).is_empty());
        assert_eq!(r.verdict.exit_code(), 130);
    }

    #[test]
    fn interrupt_flag_between_steps() {
        let w = world();
        let f = fake(false);
        let flag = Arc::new(AtomicBool::new(false));
        let fl = flag.clone();
        f.on_fn(&["systemd-analyze"], move |_| {
            fl.store(true, Ordering::SeqCst);
            Ok(CmdOutput::ok(""))
        });
        let (r, _) = run(&w, &f, RunOptions::default(), flag);
        assert_eq!(r.verdict, Verdict::Interrupted);
        assert!(!f.called(&["pacman -Su"]));
        assert!(snapshots(&w).is_empty());
    }

    #[test]
    fn errors_mid_run_still_clean_up() {
        let w = world();
        let f = fake(false);
        f.on(
            &["-- pacman -Sy"],
            CmdOutput::exit(1, "", "error: failed retrieving file 'core.db'"),
        );
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::Error);
        assert!(
            r.error
                .as_deref()
                .unwrap()
                .contains("failed retrieving file")
        );
        assert!(snapshots(&w).is_empty());
    }

    #[test]
    fn failed_transaction_is_a_regression() {
        let w = world();
        let f = fake(false);
        f.on(
            &["-- pacman -Su"],
            CmdOutput::exit(
                1,
                "",
                "error: failed to commit transaction (unexpected error)\n",
            ),
        );
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::Red);
        assert_eq!(r.regressions[0].kind, RegressionKind::UpdateFailed);
        assert!(r.regressions[0].detail.contains("unexpected error"));
        assert_eq!(f.count(&["--boot"]), 1);
    }

    /// Konflikt plików / pytanie, na które --noconfirm odpowiada „nie”:
    /// to decyzja dla człowieka, nie regresja paczki.
    #[test]
    fn conflicts_need_a_decision_not_a_red_light() {
        for stderr in [
            "error: failed to commit transaction (conflicting files)\nfoo: /usr/bin/x exists in filesystem\n",
            ":: foo-git and foo are in conflict. Remove foo? [y/N]\nerror: unresolvable package conflicts detected\n",
            "error: failed to prepare transaction (could not satisfy dependencies)\n:: installing bar (2-1) breaks dependency 'bar=1' required by baz\n",
            "error: foo: key \"ABCD\" is unknown\n:: Import PGP key ABCD? [Y/n]\n",
        ] {
            let w = world();
            let f = fake(false);
            f.on(&["-- pacman -Su"], CmdOutput::exit(1, "", stderr));
            let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
            assert_eq!(r.verdict, Verdict::NeedsDecision, "{stderr}");
            assert!(r.regressions.is_empty(), "{stderr}");
            assert!(r.decision.is_some());
            assert_eq!(r.verdict.label(), "WYMAGA DECYZJI");
            assert!(snapshots(&w).is_empty());
        }
    }

    #[test]
    fn network_failure_during_update_is_a_test_error() {
        let w = world();
        let f = fake(false);
        f.on(
            &["-- pacman -Su"],
            CmdOutput::exit(
                1,
                "",
                "error: failed retrieving file 'foo-2-1-x86_64.pkg.tar.zst' from mirror : Could not resolve host: mirror\n\
                 error: failed to commit transaction (failed to retrieve some files)\n",
            ),
        );
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::Error);
        assert!(r.regressions.is_empty());
        assert!(
            r.error.as_deref().unwrap().contains("sieci"),
            "{:?}",
            r.error
        );
    }

    #[test]
    fn keep_snapshot_and_no_apps() {
        let w = world();
        let f = fake(false);
        let (r, _) = run(
            &w,
            &f,
            RunOptions {
                no_apps: true,
                keep_snapshot: true,
            },
            Arc::default(),
        );
        assert_eq!(r.verdict, Verdict::Green);
        assert!(r.snapshot_kept);
        assert_eq!(snapshots(&w).len(), 1);
        assert!(!f.called(&["dubler-app"]));
        assert!(!f.called(&["subvolume delete"]));
    }

    #[test]
    fn without_baseline_boots_once() {
        let mut w = world();
        w.cfg.update.baseline = false;
        let f = fake(false);
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::Green);
        assert!(r.baseline.is_none());
        assert_eq!(f.count(&["--boot"]), 1);
    }

    #[test]
    fn host_pacman_lock_and_holds() {
        let w = world();
        fs::create_dir_all(w.paths.host("/etc/pacman.d")).unwrap();
        fs::write(
            w.paths.host("/etc/pacman.d/dubler-ignore.conf"),
            "# dubler-hold old 2020-01-01T00:00:00+00:00\nIgnorePkg = old\nIgnorePkg = keep\n",
        )
        .unwrap();
        fs::create_dir_all(w.paths.host("/var/lib/pacman")).unwrap();
        fs::write(w.paths.host("/var/lib/pacman/db.lck"), "").unwrap();
        let f = fake(false);
        let (r, _) = run(&w, &f, RunOptions::default(), Arc::default());
        assert_eq!(r.verdict, Verdict::Error);
        assert!(r.error.unwrap().contains("blokadę"));
        assert!(
            r.notes
                .iter()
                .any(|n| n.contains("wygasło wstrzymanie paczki old"))
        );
        assert_eq!(r.holds.len(), 1);
        assert!(!f.called(&["btrfs"]));
    }

    #[test]
    fn concurrent_run_is_refused() {
        let w = world();
        let _l = Lock::try_acquire(&w.paths.host(paths::RUN_LOCK), "x").unwrap();
        let f = fake(false);
        let mut out = Vec::new();
        let mut o = Orchestrator {
            runner: &f,
            paths: &w.paths,
            cfg: &w.cfg,
            opts: RunOptions::default(),
            interrupt: Arc::default(),
            progress: &mut out,
            boot_poll: Duration::from_millis(1),
        };
        assert!(o.run().unwrap_err().to_string().contains("już trwa"));
    }
}
