//! Obsługa poleceń CLI.

use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use anyhow::{Result, bail};
use chrono::Local;

use crate::apps::{self, AppSource};
use crate::cli::{Cli, Cmd};
use crate::config::Config;
use crate::fsutil::Lock;
use crate::holds::{self, HoldStore};
use crate::orchestrator::{Orchestrator, RunOptions};
use crate::paths::{self, Paths};
use crate::report::ReportStore;
use crate::runner::{CmdSpec, Runner};
use crate::shell;
use crate::snapshot;

pub struct Ctx<'a> {
    pub paths: Paths,
    pub cfg: Config,
    pub runner: &'a dyn Runner,
    pub interrupt: Arc<AtomicBool>,
}

impl Ctx<'_> {
    fn require_root(&self) -> Result<()> {
        if self.paths.is_system_root() {
            let uid = fs::metadata("/proc/self").map(|m| m.uid()).ok();
            if uid != Some(0) {
                bail!("to polecenie wymaga uprawnień roota (sudo dubler …)");
            }
        }
        Ok(())
    }

    fn holds(&self) -> HoldStore {
        HoldStore::new(self.paths.host(&self.cfg.paths.ignore_file))
    }

    fn reports(&self) -> ReportStore {
        ReportStore::new(self.paths.host(&self.cfg.paths.report_dir))
    }

    fn include_hint(&self) -> Option<String> {
        let conf = fs::read_to_string(self.paths.host(paths::PACMAN_CONF)).unwrap_or_default();
        let st = holds::include_status(&conf, &self.cfg.paths.ignore_file);
        holds::include_hint(st, &self.cfg.paths.ignore_file)
    }
}

/// Wykonuje polecenie; zwraca kod wyjścia.
pub fn run(
    cli: Cli,
    runner: &dyn Runner,
    interrupt: Arc<AtomicBool>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8> {
    let paths = Paths::new(&cli.root);
    let cfg_path = cli
        .config
        .clone()
        .unwrap_or_else(|| paths.host(paths::CONFIG));
    let cfg = Config::load(&cfg_path)?;
    let ctx = Ctx {
        paths,
        cfg,
        runner,
        interrupt,
    };
    match cli.cmd {
        Cmd::Run {
            no_apps,
            keep_snapshot,
            auto_hold,
        } => cmd_run(
            &ctx,
            RunOptions {
                no_apps,
                keep_snapshot,
            },
            auto_hold,
            out,
            err,
        ),
        Cmd::Status => cmd_status(&ctx, out),
        Cmd::Report { id, json } => cmd_report(&ctx, id.as_deref(), json, out),
        Cmd::Apps => cmd_apps(&ctx, out),
        Cmd::Hold { pkg, days } => {
            ctx.require_root()?;
            let h = ctx.holds().hold(&pkg, days, Local::now())?;
            writeln!(
                out,
                "Wstrzymano {} do {} ({} dni).",
                h.pkg,
                h.until_text(),
                days
            )?;
            if let Some(hint) = ctx.include_hint() {
                writeln!(err, "{hint}")?;
            }
            Ok(0)
        }
        Cmd::Unhold { pkg } => {
            ctx.require_root()?;
            if ctx.holds().unhold(&pkg)? {
                writeln!(out, "Zdjęto wstrzymanie {pkg}.")?;
                Ok(0)
            } else {
                writeln!(err, "{pkg} nie był wstrzymany.")?;
                Ok(1)
            }
        }
        Cmd::PruneHolds => {
            ctx.require_root()?;
            let removed = ctx.holds().prune(Local::now())?;
            if removed.is_empty() {
                writeln!(out, "Brak wygasłych wstrzymań.")?;
            }
            for h in removed {
                writeln!(out, "Wygasło: {} (do {})", h.pkg, h.until_text())?;
            }
            Ok(0)
        }
        Cmd::Clean => cmd_clean(&ctx, out),
    }
}

fn cmd_run(
    ctx: &Ctx<'_>,
    opts: RunOptions,
    auto_hold: Option<u32>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8> {
    ctx.require_root()?;
    let (mut report, path) = Orchestrator {
        runner: ctx.runner,
        paths: &ctx.paths,
        cfg: &ctx.cfg,
        opts,
        interrupt: ctx.interrupt.clone(),
        progress: err,
        boot_poll: Duration::from_millis(500),
    }
    .run()?;
    let mut held = None;
    if let Some(days) = auto_hold
        && let Some(pkg) = crate::report::auto_hold_target(&report).map(str::to_string)
    {
        let h = ctx.holds().hold(&pkg, days, Local::now())?;
        report.notes.push(format!(
            "automatycznie wstrzymano {} do {} (--auto-hold; zdejmij: dubler unhold {})",
            h.pkg,
            h.until_text(),
            h.pkg
        ));
        report.holds = ctx.holds().load()?;
        ctx.reports().save(&report)?;
        held = Some(h);
    }
    writeln!(out, "\n{}", crate::report::render(&report, Some(&path)))?;
    if let Some(h) = held {
        writeln!(
            out,
            "Automatycznie wstrzymano {} do {} ({days} dni). Zdejmij: dubler unhold {}",
            h.pkg,
            h.until_text(),
            h.pkg,
            days = auto_hold.unwrap_or(0)
        )?;
        if let Some(hint) = ctx.include_hint() {
            writeln!(out, "{hint}")?;
        }
    }
    Ok(report.verdict.exit_code())
}

fn cmd_status(ctx: &Ctx<'_>, out: &mut dyn Write) -> Result<u8> {
    writeln!(out, "dubler — stan")?;
    let running = Lock::is_held(&ctx.paths.host(paths::RUN_LOCK));
    writeln!(out, "Test w toku: {}", if running { "tak" } else { "nie" })?;
    match ctx.reports().latest()? {
        Some(r) => {
            let when = r.started.with_timezone(&Local).format("%Y-%m-%d %H:%M");
            writeln!(
                out,
                "Ostatni test: {} ({when}) · {} · {}",
                r.id,
                r.verdict.label(),
                r.summary
            )?;
        }
        None => writeln!(out, "Ostatni test: brak")?,
    }
    let now = Local::now();
    let holds = ctx.holds().load()?;
    if holds.is_empty() {
        writeln!(out, "Wstrzymane paczki: brak")?;
    } else {
        writeln!(out, "Wstrzymane paczki:")?;
        for h in holds {
            let flag = if h.expired(now) {
                " (wygasło — dubler prune-holds)"
            } else {
                ""
            };
            writeln!(out, "  {} do {}{flag}", h.pkg, h.until_text())?;
        }
    }
    if let Some(hint) = ctx.include_hint() {
        writeln!(out, "{hint}")?;
    }
    let snaps = snapshot::list(&ctx.paths.host(&ctx.cfg.paths.snapshot_dir));
    if snaps.is_empty() {
        writeln!(out, "Snapshoty: brak")?;
    } else {
        writeln!(out, "Snapshoty ({}; usuń: dubler clean):", snaps.len())?;
        for s in snaps {
            writeln!(out, "  {}", s.display())?;
        }
    }
    Ok(0)
}

fn cmd_report(ctx: &Ctx<'_>, id: Option<&str>, json: bool, out: &mut dyn Write) -> Result<u8> {
    let store = ctx.reports();
    let report = match id {
        Some(id) => store.load(id)?,
        None => match store.latest()? {
            Some(r) => r,
            None => bail!("brak raportów — uruchom najpierw `dubler run`"),
        },
    };
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&report)?)?;
    } else {
        write!(
            out,
            "{}",
            crate::report::render(&report, Some(&store.path(&report.id)))
        )?;
    }
    Ok(0)
}

fn cmd_apps(ctx: &Ctx<'_>, out: &mut dyn Write) -> Result<u8> {
    let a = &ctx.cfg.apps;
    if !a.enabled {
        writeln!(out, "Testy aplikacji wyłączone ([apps] enabled = false).")?;
        return Ok(0);
    }
    let (detected, warn) = if a.auto_detect {
        apps::detect(ctx.runner, &ctx.paths, a, ctx.cfg.timeouts.app)
    } else {
        (Vec::new(), None)
    };
    let list = apps::select(a, ctx.cfg.timeouts.app, detected)?;
    let passwd = fs::read_to_string(ctx.paths.host(paths::PASSWD)).unwrap_or_default();
    let user = apps::resolve_user(&a.user, &passwd)?;
    writeln!(
        out,
        "Użytkownik w kontenerze: {}",
        user.as_deref().unwrap_or("root")
    )?;
    if let Some(w) = warn {
        writeln!(out, "{w}")?;
    }
    if list.is_empty() {
        writeln!(
            out,
            "Brak aplikacji do testu. Dodaj [[apps.list]] w /etc/dubler.toml."
        )?;
        return Ok(0);
    }
    writeln!(out, "Aplikacje ({}):", list.len())?;
    for app in list {
        let src = match (app.source, app.launches) {
            (AppSource::Config, _) => "konfiguracja".to_string(),
            (AppSource::Detected, Some(n)) => format!("wykryta, {n}× w {} dni", a.detect_days),
            (AppSource::Detected, None) => "wykryta".to_string(),
        };
        writeln!(
            out,
            "  {:<24} [{}] {}s · {} · {}",
            app.name,
            app.backend.name(),
            app.timeout_s,
            src,
            shell::join(&app.command)
        )?;
    }
    Ok(0)
}

fn cmd_clean(ctx: &Ctx<'_>, out: &mut dyn Write) -> Result<u8> {
    ctx.require_root()?;
    let _lock = Lock::try_acquire(&ctx.paths.host(paths::RUN_LOCK), "Test dublera")?;
    let snaps = snapshot::list(&ctx.paths.host(&ctx.cfg.paths.snapshot_dir));
    let mut failed = 0;
    for s in &snaps {
        let name = s
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let _ = ctx.runner.run(
            &CmdSpec::new("machinectl")
                .args(["terminate", &snapshot::machine_name(&name)])
                .timeout(Duration::from_secs(30))
                .cleanup(),
        );
        match snapshot::delete_subvolume(ctx.runner, s) {
            Ok(()) => writeln!(out, "Usunięto {}", s.display())?,
            Err(e) => {
                failed += 1;
                writeln!(out, "Nie udało się usunąć {}: {e:#}", s.display())?;
            }
        }
    }
    if snaps.is_empty() {
        writeln!(out, "Nic do sprzątania.")?;
    }
    Ok(if failed > 0 { 1 } else { 0 })
}
