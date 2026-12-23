//! Logika komend: łączy odtwarzanie bazy, scalanie, rozstrzyganie konfliktów,
//! transakcje i magazyn intencji.

use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::Utc;
use tempfile::TempDir;

use crate::backup::{self, Transaction};
use crate::base::archive::{Curl, PacmanKey};
use crate::base::pacman::PacmanCli;
use crate::base::{Archive, BaseResolver, PackageDb, store};
use crate::cli::{ApplyArgs, Cli, Command, MergeArgs};
use crate::formats::{self, Format, display_key};
use crate::fsutil;
use crate::hook::HOOK;
use crate::intents::{self, Bundle};
use crate::merge::{self, Plan, Resolution};
use crate::paths::{BASE_STORE_DIR, DOWNLOAD_DIR, HOOK_FILE, INTENTS_DIR, Paths};
use crate::resolve::{AutoResolver, FileDecision, Interactive, KeyDecision, Resolver, Strategy};
use crate::scan::{self, Kind};

/// Kod wyjścia: są pliki czekające na decyzję.
pub const EXIT_PENDING: u8 = 2;

pub struct Settings {
    pub root: PathBuf,
    pub pacman: PathBuf,
    pub archive_url: String,
    pub offline: bool,
    pub no_verify: bool,
}

pub struct App {
    pub paths: Paths,
    pub db: Box<dyn PackageDb>,
    pub archive: Option<Archive>,
    _download_tmp: Option<TempDir>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MergeOptions {
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Merged {
        changed: bool,
        backup: Option<String>,
    },
    Pending(String),
}

enum Merged {
    Done(String),
    Pending(String),
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Diff w formacie unified z czytelnymi nagłówkami.
pub fn unified_diff(old: &str, new: &str, label: &Path) -> String {
    let patch = diffy::create_patch(old, new).to_string();
    let body = patch.splitn(3, '\n').nth(2).unwrap_or("");
    format!(
        "--- {0} (obecny)\n+++ {0} (po scaleniu)\n{body}",
        label.display()
    )
}

impl App {
    pub fn new(s: &Settings, dry_run: bool) -> Result<Self> {
        let paths = Paths::new(&s.root);
        let db = Box::new(PacmanCli::new(&s.pacman, paths.clone()));
        let (archive, tmp) = if s.offline {
            (None, None)
        } else {
            // W dry-run nie zapisujemy nic w systemie – także pobranych paczek.
            let (dir, tmp) = if dry_run {
                let t = tempfile::tempdir()?;
                (t.path().to_path_buf(), Some(t))
            } else {
                (paths.host(DOWNLOAD_DIR), None)
            };
            let archive = Archive {
                base_url: s.archive_url.clone(),
                dir,
                fetcher: Box::new(Curl),
                verifier: if s.no_verify {
                    None
                } else {
                    Some(Box::new(PacmanKey))
                },
            };
            (Some(archive), tmp)
        };
        Ok(Self {
            paths,
            db,
            archive,
            _download_tmp: tmp,
        })
    }

    fn require_root(&self) -> Result<()> {
        if self.paths.is_system_root() && fsutil::effective_uid() != Some(0) {
            bail!("ta operacja wymaga uprawnień roota (uruchom przez sudo) – albo użyj --dry-run");
        }
        Ok(())
    }

    // ───────────────────────────── merge ─────────────────────────────

    /// Scala jeden plik `.pacnew` (ścieżka logiczna).
    pub fn merge_file(
        &self,
        pacnew: &Path,
        opts: MergeOptions,
        resolver: &mut dyn Resolver,
    ) -> Result<Outcome> {
        let target = scan::strip_suffix(pacnew);
        let new = fs::read_to_string(self.paths.host(pacnew))
            .with_context(|| format!("nie można odczytać {}", pacnew.display()))?;
        let format = formats::detect(&target, &new);
        println!("  format: {format}");

        let user = match fs::read_to_string(self.paths.host(&target)) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                println!("  brak {} – instaluję nową wersję", target.display());
                return self.commit(&target, pacnew, None, &new, &new, format, opts);
            }
            Err(e) => {
                return Err(e).with_context(|| format!("nie można odczytać {}", target.display()));
            }
        };
        if user == new {
            println!("  plik jest identyczny z nową wersją");
            return self.commit(&target, pacnew, Some(&user), &user, &new, format, opts);
        }

        let resolver_base = BaseResolver {
            paths: &self.paths,
            db: self.db.as_ref(),
            archive: self.archive.as_ref(),
        };
        let base = resolver_base.resolve(&target, &mut |n| println!("  · {n}"))?;
        match &base {
            Some(b) => println!("  baza: {}", b.source),
            None => println!("  baza: nie znaleziono"),
        }
        let base_text = base.as_ref().map(|b| b.content.as_str());

        let result = if format.is_structured() {
            match self.structured(&target, format, base_text, &user, &new, resolver) {
                Ok(r) => r,
                Err(e) => {
                    println!("  ! scalanie po kluczach niemożliwe ({e:#}) – przechodzę na diff3");
                    self.textual(&target, base_text, &user, &new, resolver, opts)?
                }
            }
        } else {
            self.textual(&target, base_text, &user, &new, resolver, opts)?
        };
        match result {
            Merged::Done(text) => {
                self.commit(&target, pacnew, Some(&user), &text, &new, format, opts)
            }
            Merged::Pending(why) => Ok(Outcome::Pending(why)),
        }
    }

    fn structured(
        &self,
        target: &Path,
        format: Format,
        base: Option<&str>,
        user: &str,
        new: &str,
        resolver: &mut dyn Resolver,
    ) -> Result<Merged> {
        let plan = match base {
            Some(b) => merge::three_way(format, b, user, new)?,
            None => match intents::load(&self.paths, target)? {
                Some(f) if !f.intents.is_empty() => {
                    println!(
                        "  nakładam {} zapisanych intencji zamiast bazy",
                        f.intents.len()
                    );
                    merge::from_intents(format, new, &f.intents)?
                }
                _ => bail!("brak bazy i zapisanych intencji"),
            },
        };
        print_plan(&plan);
        match resolve_all(target, &plan, resolver)? {
            Some(res) => Ok(Merged::Done(merge::build(&plan, new, &res)?)),
            None => Ok(Merged::Pending(format!(
                "{} konflikt(ów) czeka na decyzję",
                plan.conflicts.len()
            ))),
        }
    }

    fn textual(
        &self,
        target: &Path,
        base: Option<&str>,
        user: &str,
        new: &str,
        resolver: &mut dyn Resolver,
        opts: MergeOptions,
    ) -> Result<Merged> {
        let (reason, preview) = match base {
            Some(b) => match diffy::merge(b, user, new) {
                Ok(m) => {
                    println!("  scalono tekstowo (diff3) bez konfliktów");
                    return Ok(Merged::Done(m));
                }
                Err(marked) => ("konflikt scalania tekstowego (diff3)", marked),
            },
            None => (
                "nie udało się odtworzyć wersji bazowej",
                unified_diff(user, new, target),
            ),
        };
        Ok(match resolver.file_conflict(target, reason, &preview)? {
            FileDecision::KeepMine => Merged::Done(user.to_string()),
            FileDecision::TakeUpstream => Merged::Done(new.to_string()),
            FileDecision::WriteMarkers if base.is_some() => {
                let out = PathBuf::from(format!("{}.intencje-merge", target.display()));
                if opts.dry_run {
                    println!("  (dry-run) zapisałbym {}", out.display());
                } else {
                    let meta = fsutil::meta_of(&self.paths.host(target))?;
                    fsutil::atomic_write(&self.paths.host(&out), preview.as_bytes(), meta, 0o600)?;
                    println!(
                        "  zapisano {} – popraw ręcznie i uruchom ponownie",
                        out.display()
                    );
                }
                Merged::Pending("plik ze znacznikami konfliktu czeka na edycję".into())
            }
            _ => Merged::Pending(reason.to_string()),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn commit(
        &self,
        target: &Path,
        pacnew: &Path,
        user: Option<&str>,
        result: &str,
        new: &str,
        format: Format,
        opts: MergeOptions,
    ) -> Result<Outcome> {
        let changed = user != Some(result);
        if opts.dry_run {
            if changed {
                print!("{}", unified_diff(user.unwrap_or(""), result, target));
            } else {
                println!("  plik bez zmian");
            }
            println!("  (dry-run) nic nie zapisano");
            return Ok(Outcome::Merged {
                changed,
                backup: None,
            });
        }

        let meta = match fsutil::meta_of(&self.paths.host(target))? {
            Some(m) => Some(m),
            None => fsutil::meta_of(&self.paths.host(pacnew))?,
        };
        // Pliki pomocnicze nigdy nie są bardziej dostępne niż sam plik.
        let aux_mode = meta.map_or(0o644, |m| m.mode & 0o644);

        let mut tx = Transaction::begin(&self.paths, format!("merge {}", target.display()))?;
        if changed {
            tx.write(target, result.as_bytes(), meta, 0o644)?;
        }
        tx.remove(pacnew)?;
        fsutil::ensure_dir(&self.paths.host(BASE_STORE_DIR), 0o700)?;
        tx.write(&store::logical(target), new.as_bytes(), None, aux_mode)?;

        if format.is_structured() {
            match (formats::parse(format, new), formats::parse(format, result)) {
                (Ok(d), Ok(r)) => {
                    let prev = intents::load(&self.paths, target)?;
                    let file = intents::derive(
                        target,
                        format,
                        &d.entries(),
                        &r.entries(),
                        prev.as_ref(),
                        &now(),
                    );
                    let ilog = intents::logical_path(target);
                    if file.intents.is_empty() {
                        if prev.is_some() {
                            tx.remove(&ilog)?;
                        }
                    } else if prev.as_ref().map(|p| &p.intents) != Some(&file.intents) {
                        fsutil::ensure_dir(&self.paths.host(INTENTS_DIR), 0o755)?;
                        tx.write(&ilog, intents::to_toml(&file)?.as_bytes(), None, aux_mode)?;
                    }
                    println!("  intencje: {}", file.intents.len());
                }
                _ => println!(
                    "  ! nie udało się wyliczyć intencji (plik nie parsuje się jako {format})"
                ),
            }
        }
        let id = tx.commit()?;
        println!(
            "  ✓ {} (kopia zapasowa: {})",
            if changed {
                "zapisano scalony plik"
            } else {
                "plik bez zmian, usunięto .pacnew"
            },
            id.as_deref().unwrap_or("-")
        );
        Ok(Outcome::Merged {
            changed,
            backup: id,
        })
    }

    pub fn cmd_merge(&self, args: &MergeArgs) -> Result<u8> {
        let opts = MergeOptions {
            dry_run: args.dry_run,
        };
        if !opts.dry_run {
            self.require_root()?;
        }
        let _lock = if opts.dry_run {
            None
        } else {
            Some(fsutil::lock(&self.paths)?)
        };
        let detection = scan::detect(&self.paths, !opts.dry_run)?;
        if !detection.from_log && args.paths.is_empty() && !args.hook {
            println!("(brak pacman.log albo pierwsze uruchomienie – przeszukano /etc)");
        }
        let found = detection.found;
        let pacnews: Vec<PathBuf> = if args.paths.is_empty() {
            found
                .iter()
                .filter(|f| f.kind == Kind::Pacnew)
                .map(|f| f.path.clone())
                .collect()
        } else {
            args.paths
                .iter()
                .map(|p| {
                    if p.to_string_lossy().ends_with(".pacnew") {
                        p.clone()
                    } else {
                        PathBuf::from(format!("{}.pacnew", p.display()))
                    }
                })
                .collect()
        };

        let interactive = !args.non_interactive
            && !args.hook
            && args.strategy == Strategy::Ask
            && io::stdin().is_terminal();
        let mut resolver: Box<dyn Resolver> = if interactive {
            Box::new(Interactive::new(io::stdin().lock(), io::stdout()))
        } else {
            Box::new(AutoResolver(args.strategy))
        };

        let (mut merged, mut pending, mut errors) = (0, 0, 0);
        for p in &pacnews {
            println!("{}", p.display());
            if !self.paths.host(p).is_file() {
                println!("  ✗ brak pliku");
                errors += 1;
                continue;
            }
            match self.merge_file(p, opts, resolver.as_mut()) {
                Ok(Outcome::Merged { .. }) => merged += 1,
                Ok(Outcome::Pending(why)) => {
                    pending += 1;
                    println!("  … pozostawiono {}: {why}", p.display());
                }
                Err(e) => {
                    errors += 1;
                    println!("  ✗ błąd: {e:#}");
                }
            }
        }
        for f in found.iter().filter(|f| f.kind == Kind::Pacsave) {
            println!(
                "uwaga: {} – kopia konfiguracji usuniętego pakietu (bez akcji)",
                f.path.display()
            );
        }
        if pacnews.is_empty() {
            if !args.hook {
                println!("brak plików .pacnew");
            }
        } else {
            println!("podsumowanie: scalono {merged}, czeka {pending}, błędy {errors}");
            if pending > 0 && !interactive {
                println!("uruchom `sudo intencje merge`, aby rozstrzygnąć pozostałe konflikty");
            }
        }
        Ok(if args.hook {
            0
        } else if errors > 0 {
            1
        } else if pending > 0 {
            EXIT_PENDING
        } else {
            0
        })
    }

    // ───────────────────────────── pozostałe ─────────────────────────────

    pub fn cmd_scan(&self) -> Result<u8> {
        let detection = scan::detect(&self.paths, false)?;
        println!(
            "źródło: {}",
            if detection.from_log {
                "pacman.log (od ostatnio przetworzonej pozycji)"
            } else {
                "przeszukanie /etc (brak pacman.log albo pierwsze uruchomienie)"
            }
        );
        let found = detection.found;
        if found.is_empty() {
            println!("brak plików .pacnew / .pacsave");
        }
        for f in &found {
            let target = f.target();
            let kind = match f.kind {
                Kind::Pacnew => "pacnew",
                Kind::Pacsave => "pacsave",
            };
            let content = fs::read_to_string(self.paths.host(&f.path)).unwrap_or_default();
            let format = formats::detect(&target, &content);
            let owner = self
                .db
                .owner(&target)
                .ok()
                .flatten()
                .unwrap_or_else(|| "?".into());
            let n = intents::load(&self.paths, &target)
                .ok()
                .flatten()
                .map_or(0, |i| i.intents.len());
            println!(
                "{kind:8} {}  [format: {format}, pakiet: {owner}, intencje: {n}]",
                f.path.display()
            );
        }
        Ok(0)
    }

    pub fn cmd_list(&self, path: Option<&Path>) -> Result<u8> {
        let files = match path {
            Some(p) => intents::load(&self.paths, p)?.into_iter().collect(),
            None => intents::load_all(&self.paths)?,
        };
        if files.is_empty() {
            println!("brak zapisanych intencji");
        }
        for f in files {
            println!("{}  [{}; aktualizacja {}]", f.path, f.format, f.updated);
            for i in &f.intents {
                println!("    {}  {}", i.recorded, i.describe());
            }
        }
        Ok(0)
    }

    pub fn cmd_export(&self, output: Option<&Path>) -> Result<u8> {
        let bundle = Bundle {
            version: 1,
            exported: now(),
            files: intents::load_all(&self.paths)?,
        };
        let text = format!(
            "# Eksport intencji Oksavi – zastosuj przez `intencje apply <plik>`.\n\n{}",
            toml::to_string_pretty(&bundle)?
        );
        match output {
            Some(p) => {
                fsutil::atomic_write(p, text.as_bytes(), None, 0o600)?;
                eprintln!(
                    "wyeksportowano {} plik(ów) do {}",
                    bundle.files.len(),
                    p.display()
                );
            }
            None => print!("{text}"),
        }
        Ok(0)
    }

    pub fn cmd_apply(&self, args: &ApplyArgs) -> Result<u8> {
        if !args.dry_run {
            self.require_root()?;
        }
        let _lock = if args.dry_run {
            None
        } else {
            Some(fsutil::lock(&self.paths)?)
        };
        let text = fs::read_to_string(&args.file)
            .with_context(|| format!("nie można odczytać {}", args.file.display()))?;
        let bundle: Bundle = toml::from_str(&text).context("niepoprawny plik eksportu")?;
        if bundle.version != 1 {
            bail!("nieobsługiwana wersja eksportu: {}", bundle.version);
        }
        let interactive =
            !args.non_interactive && args.strategy == Strategy::Ask && io::stdin().is_terminal();
        let mut resolver: Box<dyn Resolver> = if interactive {
            Box::new(Interactive::new(io::stdin().lock(), io::stdout()))
        } else {
            Box::new(AutoResolver(args.strategy))
        };
        let (mut pending, mut errors) = (0, 0);
        for f in &bundle.files {
            println!("{}", f.path);
            match self.apply_file(f, args.dry_run, resolver.as_mut()) {
                Ok(true) => {}
                Ok(false) => pending += 1,
                Err(e) => {
                    errors += 1;
                    println!("  ✗ błąd: {e:#}");
                }
            }
        }
        Ok(if errors > 0 {
            1
        } else if pending > 0 {
            EXIT_PENDING
        } else {
            0
        })
    }

    fn apply_file(
        &self,
        f: &intents::IntentFile,
        dry_run: bool,
        resolver: &mut dyn Resolver,
    ) -> Result<bool> {
        let target = PathBuf::from(&f.path);
        let safe = target.starts_with("/etc")
            && target
                .components()
                .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
        if !safe {
            bail!("odrzucono ścieżkę spoza /etc: {}", f.path);
        }
        if !f.format.is_structured() {
            bail!("format {} nie obsługuje intencji", f.format);
        }
        let host = self.paths.host(&target);
        let current = match fs::read_to_string(&host) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                println!("  pomijam – brak pliku na tej maszynie");
                return Ok(true);
            }
            Err(e) => return Err(e.into()),
        };
        let plan = merge::from_intents(f.format, &current, &f.intents)?;
        print_plan(&plan);
        let Some(res) = resolve_all(&target, &plan, resolver)? else {
            println!("  … pominięto: konflikty czekają na decyzję");
            return Ok(false);
        };
        let result = merge::build(&plan, &current, &res)?;
        let changed = result != current;
        if dry_run {
            if changed {
                print!("{}", unified_diff(&current, &result, &target));
            }
            println!("  (dry-run) nic nie zapisano");
            return Ok(true);
        }
        let meta = fsutil::meta_of(&host)?;
        let mut tx = Transaction::begin(&self.paths, format!("apply {}", target.display()))?;
        if changed {
            tx.write(&target, result.as_bytes(), meta, 0o644)?;
        }
        let merged = intents::merge_into(intents::load(&self.paths, &target)?, f, &now());
        fsutil::ensure_dir(&self.paths.host(INTENTS_DIR), 0o755)?;
        let aux_mode = meta.map_or(0o644, |m| m.mode & 0o644);
        tx.write(
            &intents::logical_path(&target),
            intents::to_toml(&merged)?.as_bytes(),
            None,
            aux_mode,
        )?;
        let id = tx.commit()?;
        println!(
            "  ✓ zastosowano (kopia zapasowa: {})",
            id.as_deref().unwrap_or("-")
        );
        Ok(true)
    }

    pub fn cmd_rollback(&self, id: Option<&str>, list: bool) -> Result<u8> {
        if list {
            let all = backup::list(&self.paths)?;
            if all.is_empty() {
                println!("brak kopii zapasowych");
            }
            for m in all {
                println!(
                    "{}  {}  {}{}",
                    m.id,
                    m.created,
                    m.description,
                    if m.rolled_back { "  [wycofano]" } else { "" }
                );
                for e in &m.entries {
                    println!(
                        "    {}{}",
                        e.path,
                        if e.existed { "" } else { " (nie istniał)" }
                    );
                }
            }
            return Ok(0);
        }
        self.require_root()?;
        let _lock = fsutil::lock(&self.paths)?;
        let (m, new_id) = backup::rollback(&self.paths, id)?;
        println!("wycofano {} ({})", m.id, m.description);
        for e in &m.entries {
            println!("    {}", e.path);
        }
        if let Some(n) = new_id {
            println!("to wycofanie można cofnąć: intencje rollback {n}");
        }
        Ok(0)
    }

    pub fn cmd_hook(&self, install: bool) -> Result<u8> {
        if !install {
            print!("{HOOK}");
            return Ok(0);
        }
        self.require_root()?;
        let mut tx = Transaction::begin(&self.paths, "hook install")?;
        tx.write(Path::new(HOOK_FILE), HOOK.as_bytes(), None, 0o644)?;
        let id = tx.commit()?;
        println!(
            "zainstalowano {} (kopia: {})",
            HOOK_FILE,
            id.as_deref().unwrap_or("-")
        );
        Ok(0)
    }
}

fn print_plan(plan: &Plan) {
    for (key, _) in &plan.auto {
        println!(
            "  ✓ {} – Twoja zmiana nałożona automatycznie",
            display_key(key)
        );
    }
    if !plan.upstream.is_empty() {
        println!("  upstream zmienił {} klucz(y)", plan.upstream.len());
    }
    if !plan.conflicts.is_empty() {
        println!("  konflikty: {}", plan.conflicts.len());
    }
}

/// Zbiera decyzje dla wszystkich konfliktów; `None` = pomiń plik.
fn resolve_all(
    target: &Path,
    plan: &Plan,
    resolver: &mut dyn Resolver,
) -> Result<Option<Vec<Resolution>>> {
    let mut out = Vec::with_capacity(plan.conflicts.len());
    for c in &plan.conflicts {
        match resolver.key_conflict(target, plan.format, c)? {
            KeyDecision::Resolve(r) => out.push(r),
            KeyDecision::SkipFile => return Ok(None),
        }
    }
    Ok(Some(out))
}

pub fn run(cli: Cli) -> Result<u8> {
    let settings = Settings {
        root: cli.root,
        pacman: cli.pacman,
        archive_url: cli.archive_url,
        offline: cli.offline,
        no_verify: cli.no_verify,
    };
    let dry_run = match &cli.command {
        Command::Merge(a) => a.dry_run,
        Command::Apply(a) => a.dry_run,
        _ => false,
    };
    let app = App::new(&settings, dry_run)?;
    match &cli.command {
        Command::Scan => app.cmd_scan(),
        Command::Merge(args) => app.cmd_merge(args),
        Command::List { path } => app.cmd_list(path.as_deref()),
        Command::Export { output } => app.cmd_export(output.as_deref()),
        Command::Apply(args) => app.cmd_apply(args),
        Command::Rollback { id, list } => app.cmd_rollback(id.as_deref(), *list),
        Command::Hook { install } => app.cmd_hook(*install),
    }
}
