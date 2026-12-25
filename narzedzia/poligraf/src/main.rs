//! poligraf: behavioral fingerprint guard for AUR builds (Oksavi Linux).
//!
//! Flow of `poligraf install <pkg>`:
//! RPC metadata -> AUR git clone -> .SRCINFO generated offline from the PKGBUILD (compared with
//! the committed one) -> metadata gate (maintainer, source domains, .SRCINFO drift)
//! -> repo build deps -> sources downloaded by poligraf (no PKGBUILD code) -> checksums and build
//! in bwrap without network -> scan a private copy (sha256) -> behavior gate vs baseline
//! -> silent `pacman -U` of the verified root-owned copy, or report + [t/N] -> save state.
//!
//! `poligraf scan <file> [--baseline <old file>]` runs the behavior gate alone.

mod aur;
mod fetch;
mod report;
mod sandbox;
mod scanner;
mod state;

use std::collections::{BTreeMap, BTreeSet};
use std::io::IsTerminal;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use crate::aur::AurInfo;
use crate::report::Finding;
use crate::scanner::{Fingerprint, PackageScan};
use crate::state::{BaseRecord, State};

const PACMAN_LOCAL_DB: &str = "/var/lib/pacman/local";

#[derive(Parser)]
#[command(
    name = "poligraf",
    version,
    about = "Strażnik zachowania paczek AUR (Oksavi Linux)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Zbuduj w piaskownicy, porównaj z poprzednią wersją i zainstaluj.
    Install {
        #[arg(required = true)]
        packages: Vec<String>,
        /// Sprawdź też zależności z AUR i pytaj (domyślnie "nie") przed budowaniem oraz przed
        /// instalacją, także przy zielonym wyniku.
        #[arg(long)]
        ask: bool,
    },
    /// Jak install, ale bez instalacji i bez zapisu stanu (tylko raport).
    Check {
        #[arg(required = true)]
        packages: Vec<String>,
    },
    /// Metadane AUR i domeny źródeł względem zapisanego stanu (bez budowania).
    Info {
        #[arg(required = true)]
        packages: Vec<String>,
    },
    /// Przeskanuj gotową paczkę .pkg.tar.zst i porównaj z linią bazową (bez budowania i
    /// instalacji). Bez --baseline: zainstalowana wersja z lokalnej bazy pacmana, jeśli jest.
    /// Kod wyjścia: 0 zielony, 1 czerwony, 2 błąd.
    Scan {
        package: PathBuf,
        /// Poprzednia wersja paczki (.pkg.tar.zst) jako linia bazowa.
        #[arg(long)]
        baseline: Option<PathBuf>,
    },
    /// Lista zatwierdzonych paczek.
    Status,
    /// Usuń zapis o paczce bazowej (następna instalacja potraktuje ją jak nową).
    Forget { pkgbase: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Install,
    Check,
}

#[derive(PartialEq, Eq)]
enum Outcome {
    Done,
    Declined,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("poligraf: błąd: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// Returns `Ok(false)` when something was declined.
fn run(cli: Cli) -> Result<bool> {
    if std::fs::metadata("/proc/self")
        .map(|m| m.uid() == 0)
        .unwrap_or(false)
    {
        bail!(
            "nie uruchamiaj poligrafa jako root (makepkg odmawia, a sudo jest wołane tylko do pacmana)"
        );
    }
    if let Cmd::Scan { package, baseline } = &cli.cmd {
        return scan_file(package, baseline.as_deref());
    }
    let state_path = state::default_path()?;
    match cli.cmd {
        Cmd::Scan { .. } => unreachable!("handled above"),
        Cmd::Install {
            packages,
            ask: false,
        } => build_and_maybe_install(&packages, Mode::Install, &state_path),
        Cmd::Install {
            packages,
            ask: true,
        } => ask_and_install(&packages, &state_path),
        Cmd::Check { packages } => build_and_maybe_install(&packages, Mode::Check, &state_path),
        Cmd::Info { packages } => info(&packages, &state_path).map(|_| true),
        Cmd::Status => status(&state_path).map(|_| true),
        Cmd::Forget { pkgbase } => {
            let mut st = State::load(&state_path)?;
            if st.bases.remove(&pkgbase).is_none() {
                bail!("brak zapisu dla {pkgbase}");
            }
            st.save(&state_path)?;
            println!(":: Zapomniano {pkgbase}");
            Ok(true)
        }
    }
}

/// `poligraf scan`: the behavior gate alone, for a package file built elsewhere.
fn scan_file(package: &Path, baseline: Option<&Path>) -> Result<bool> {
    let cur = scanner::scan_package(package)?;
    let (base, from) = match baseline {
        Some(path) => {
            let old = scanner::scan_package(path)?;
            if old.name != cur.name {
                bail!(
                    "linia bazowa to paczka {:?}, a skanowana to {:?}",
                    old.name,
                    cur.name
                );
            }
            let version = old.fingerprint.version.clone();
            (Some(old.fingerprint), version)
        }
        None => match installed(&cur.name)? {
            Some(fp) => {
                let version = format!("{} (zainstalowana)", fp.version);
                (Some(fp), version)
            }
            None => (None, "brak linii bazowej".to_string()),
        },
    };
    let title = format!("{} {from} -> {}", cur.name, cur.fingerprint.version);
    let findings = report::compare_package(&cur.name, base.as_ref(), &cur.fingerprint);
    println!(":: sha256 {}", cur.sha256);
    if findings.is_empty() {
        println!(":: ZIELONY: {}: bez nowych zachowań", report::clean(&title));
        println!(":: {}", report::GREEN_NOTE);
        Ok(true)
    } else {
        println!("{}", report::render(&title, &findings));
        println!(
            ":: CZERWONY: {}: {} zmian(y) w zachowaniu",
            report::clean(&title),
            findings.len()
        );
        Ok(false)
    }
}

fn installed(name: &str) -> Result<Option<Fingerprint>> {
    scanner::scan_installed(name, Path::new(PACMAN_LOCAL_DB), Path::new("/"))
}

/// Records saved before poligraf tracked file content: take it from the installed package,
/// if that is still the approved version.
fn with_contents(name: &str, approved: &Fingerprint) -> Result<Fingerprint> {
    let mut fp = approved.clone();
    if fp.contents.is_empty()
        && let Some(inst) = installed(name)?
        && inst.version == fp.version
    {
        fp.persistence.extend(inst.persistence);
        fp.contents = inst.contents;
    }
    Ok(fp)
}

/// RPC lookup grouped by package base (split packages share one build).
fn lookup(packages: &[String]) -> Result<BTreeMap<String, Vec<AurInfo>>> {
    for p in packages {
        aur::validate_name(p)?;
    }
    let client = aur::http_client()?;
    let mut by_base: BTreeMap<String, Vec<AurInfo>> = BTreeMap::new();
    for info in aur::fetch_info(&client, packages)? {
        by_base
            .entry(info.package_base.clone())
            .or_default()
            .push(info);
    }
    Ok(by_base)
}

/// RPC and the cloned `.SRCINFO` should agree; a mismatch means a stale clone or a maintainer
/// who pushed a PKGBUILD without regenerating `.SRCINFO` (then domains may be incomplete).
fn warn_version_mismatch(info: &AurInfo, srcinfo: &aur::SrcInfo) {
    if info.version != srcinfo.full_version() {
        println!(
            ":: Uwaga: RPC podaje {}, a .SRCINFO {} — lista źródeł może nie odpowiadać PKGBUILD",
            info.version,
            srcinfo.full_version()
        );
    }
}

/// Yellow, never blocking: sources makepkg cannot verify.
fn warn_unverified(srcinfo: &aur::SrcInfo) {
    let sources = aur::unverified_sources(srcinfo, std::env::consts::ARCH);
    if !sources.is_empty() {
        println!(
            "{}",
            report::unverified(&sources, std::io::stdout().is_terminal())
        );
    }
}

fn maintainer_label(m: Option<&str>) -> &str {
    m.unwrap_or("(brak — paczka porzucona)")
}

fn build_and_maybe_install(packages: &[String], mode: Mode, state_path: &Path) -> Result<bool> {
    let by_base = lookup(packages)?;
    let cache = state::cache_dir()?;
    let mut st = State::load(state_path)?;
    let mut all_ok = true;
    for (base, infos) in &by_base {
        println!(":: {base}");
        if process_base(base, infos, mode, &cache, &mut st, state_path)? == Outcome::Declined {
            println!(":: {base}: przerwano, nic nie zainstalowano");
            all_ok = false;
        }
    }
    Ok(all_ok)
}

/// A package base cloned and described, nothing built yet.
struct Prepared {
    base: String,
    infos: Vec<AurInfo>,
    repo: PathBuf,
    srcinfo: aur::SrcInfo,
    domains: BTreeSet<String>,
    prev: Option<BaseRecord>,
    meta: Vec<Finding>,
}

fn prepare_base(base: &str, infos: &[AurInfo], cache: &Path, st: &State) -> Result<Prepared> {
    let repo = aur::sync_repo(base, cache)?;
    let committed = aur::read_srcinfo(&repo)?;
    if committed.pkgbase != base {
        bail!(
            ".SRCINFO pkgbase {:?} does not match the AUR base {base:?}",
            committed.pkgbase
        );
    }
    // The PKGBUILD is what makepkg builds; the committed .SRCINFO is only what the maintainer
    // claims. Generate the real one offline and trust only that.
    let srcinfo = aur::parse_srcinfo(&sandbox::print_srcinfo(&repo)?, std::env::consts::ARCH);
    let drift = aur::srcinfo_mismatch(&committed, &srcinfo);
    warn_version_mismatch(&infos[0], &srcinfo);
    let domains = aur::source_domains(&srcinfo.sources);
    let prev = st.bases.get(base).cloned();

    // Gate 1: metadata, before the build. PKGBUILD code has only run offline in the sandbox
    // (makepkg --printsrcinfo); sources are not downloaded yet.
    let mut meta = report::compare_meta(prev.as_ref(), infos[0].maintainer.as_deref(), &domains);
    meta.extend(drift.into_iter().map(Finding::SrcinfoMismatch));
    Ok(Prepared {
        base: base.to_string(),
        infos: infos.to_vec(),
        repo,
        srcinfo,
        domains,
        prev,
        meta,
    })
}

fn metadata_report(p: &Prepared) -> String {
    let title = format!("{}: zmiany w metadanych przed budowaniem", p.base);
    report::render(&title, &p.meta)
}

fn process_base(
    base: &str,
    infos: &[AurInfo],
    mode: Mode,
    cache: &Path,
    st: &mut State,
    state_path: &Path,
) -> Result<Outcome> {
    let prepared = prepare_base(base, infos, cache, st)?;
    if !prepared.meta.is_empty() {
        report::reset_terminal();
        println!("{}", metadata_report(&prepared));
        if !report::confirm("Budować mimo to?") {
            return Ok(Outcome::Declined);
        }
    }

    build_and_gate(prepared, mode, Ask::OnFindings, st, state_path)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// Question only when the gate found something (`install`, `check`).
    OnFindings,
    /// Always a question before `pacman -U` (`install --ask`).
    Always { as_deps: bool },
}

fn build_and_gate(
    prepared: Prepared,
    mode: Mode,
    ask: Ask,
    st: &mut State,
    state_path: &Path,
) -> Result<Outcome> {
    let Prepared {
        base,
        infos,
        repo,
        srcinfo,
        domains,
        prev,
        meta: _,
    } = prepared;
    let maintainer = infos[0].maintainer.clone();
    sandbox::ensure_repo_deps(&srcinfo.build_deps)?;
    println!(
        ":: Pobieranie źródeł (poligraf, bez kodu PKGBUILD; weryfikacja makepkg bez sieci)..."
    );
    sandbox::fetch_sources(&repo, &srcinfo.sources)?;
    println!(":: Budowanie bez sieci...");
    sandbox::build_offline(&repo)?;

    let files = sandbox::package_files(&repo)?;
    let mut scanned: Vec<(PathBuf, PackageScan)> = Vec::new();
    for file in files {
        let scan = scanner::scan_package(&file)?;
        scanned.push((file, scan));
    }
    let wanted: Vec<&str> = infos.iter().map(|i| i.name.as_str()).collect();
    let selected: Vec<&(PathBuf, PackageScan)> = scanned
        .iter()
        .filter(|(_, s)| wanted.contains(&s.name.as_str()))
        .collect();
    for name in &wanted {
        if !selected.iter().any(|(_, s)| s.name == *name) {
            bail!("the build did not produce package {name}");
        }
    }

    // Gate 2: behavior of each package to be installed.
    let mut findings: Vec<Finding> = Vec::new();
    let mut versions = Vec::new();
    for (_, scan) in &selected {
        let approved = prev.as_ref().and_then(|r| r.packages.get(&scan.name));
        let baseline = match approved {
            Some(fp) => Some(with_contents(&scan.name, fp)?),
            None => installed(&scan.name)?,
        };
        let from = baseline
            .as_ref()
            .map_or("nowa".to_string(), |b| b.version.clone());
        versions.push(format!(
            "{} {from} -> {}",
            scan.name, scan.fingerprint.version
        ));
        findings.extend(report::compare_package(
            &scan.name,
            baseline.as_ref(),
            &scan.fingerprint,
        ));
    }

    report::reset_terminal();
    if findings.is_empty() {
        println!(
            ":: ZIELONY: {}: bez zmian w zachowaniu",
            report::clean(&versions.join(", "))
        );
        println!(":: {}", report::GREEN_NOTE);
    } else {
        let title = format!(
            "{}  (opiekun: {})",
            versions.join(", "),
            maintainer_label(maintainer.as_deref())
        );
        println!("{}", report::render(&title, &findings));
    }
    warn_unverified(&srcinfo);
    if mode == Mode::Check {
        println!(":: Tryb check: nic nie instaluję, stan bez zmian");
        return Ok(Outcome::Done);
    }
    let always = matches!(ask, Ask::Always { .. });
    if (always || !findings.is_empty()) && !report::confirm("Zainstalować?") {
        return Ok(Outcome::Declined);
    }

    let install: Vec<(PathBuf, String)> = selected
        .iter()
        .map(|(p, s)| (p.clone(), s.sha256.clone()))
        .collect();
    sandbox::install_verified(&install, ask == Ask::Always { as_deps: true })?;

    // Record only after pacman succeeded; keep fingerprints of split packages not touched now.
    let mut record = BaseRecord {
        maintainer,
        last_modified: infos[0].last_modified,
        version: srcinfo.full_version(),
        domains,
        packages: prev.map(|p| p.packages).unwrap_or_default(),
        recorded_at: state::now_unix(),
    };
    for (_, scan) in &selected {
        record
            .packages
            .insert(scan.name.clone(), scan.fingerprint.clone());
    }
    st.bases.insert(base, record);
    st.save(state_path)
        .context("installed, but the state could not be saved")?;
    println!(":: Zapisano odcisk w {}", state_path.display());
    Ok(Outcome::Done)
}

/// What `install --ask` is going to build, AUR dependencies before their dependents.
#[derive(Default)]
struct Plan {
    order: Vec<Prepared>,
    /// Bases installed only because something else needs them.
    deps: BTreeSet<String>,
    visiting: BTreeSet<String>,
}

fn plan_packages(
    names: &[String],
    is_dep: bool,
    cache: &Path,
    st: &State,
    plan: &mut Plan,
) -> Result<()> {
    for (base, infos) in lookup(names)? {
        if plan.visiting.contains(&base) {
            bail!("zależności z AUR tworzą pętlę przy {base}");
        }
        if let Some(done) = plan.order.iter_mut().find(|p| p.base == base) {
            for info in infos {
                if !done.infos.iter().any(|i| i.name == info.name) {
                    done.infos.push(info);
                }
            }
        } else {
            plan.visiting.insert(base.clone());
            let prepared = prepare_base(&base, &infos, cache, st)?;
            let mut from_aur = Vec::new();
            for dep in sandbox::unsatisfied_deps(&prepared.srcinfo.build_deps)? {
                let name = sandbox::dep_name(&dep).to_string();
                if !prepared.srcinfo.pkgnames.contains(&name) && !sandbox::in_repos(&dep)? {
                    from_aur.push(name);
                }
            }
            if !from_aur.is_empty() {
                plan_packages(&from_aur, true, cache, st, plan)
                    .with_context(|| format!("zależności z AUR paczki {base}"))?;
            }
            plan.visiting.remove(&base);
            if is_dep {
                plan.deps.insert(base.clone());
            }
            plan.order.push(prepared);
        }
        if !is_dep {
            plan.deps.remove(&base);
        }
    }
    Ok(())
}

/// Everything poligraf knows before building.
fn print_plan(plan: &Plan) -> Result<()> {
    report::reset_terminal();
    println!("\n:: Poligraf: sprawdzenie przed budowaniem");
    for p in &plan.order {
        let kind = if plan.deps.contains(&p.base) {
            "zależność z AUR"
        } else {
            "wybrana paczka"
        };
        println!(
            "\n{} {}  [{kind}]",
            p.base,
            report::clean(&p.srcinfo.full_version())
        );
        println!(
            "  opiekun:        {}",
            report::clean(maintainer_label(p.infos[0].maintainer.as_deref()))
        );
        println!(
            "  zmieniona:      {}",
            report::format_date(p.infos[0].last_modified)
        );
        match &p.prev {
            Some(r) => println!("  zatwierdzona:   {}", report::clean(&r.version)),
            None => println!("  zatwierdzona:   nigdy (nowa dla Poligrafa)"),
        }
        for domain in &p.domains {
            println!("  źródło:         {}", report::clean(domain));
        }
        let missing = sandbox::unsatisfied_deps(&p.srcinfo.build_deps)?;
        if !missing.is_empty() {
            println!("  doinstaluje:    {}", report::clean(&missing.join(" ")));
        }
        println!("  PKGBUILD:       {}", p.repo.join("PKGBUILD").display());
        warn_unverified(&p.srcinfo);
        if !p.meta.is_empty() {
            println!("{}", metadata_report(p));
        }
    }
    println!("\n:: Co dokładnie robi instalacja, widać dopiero po zbudowaniu. Zapytam drugi raz.");
    Ok(())
}

fn ask_and_install(packages: &[String], state_path: &Path) -> Result<bool> {
    let cache = state::cache_dir()?;
    let mut st = State::load(state_path)?;
    let mut plan = Plan::default();
    plan_packages(packages, false, &cache, &st, &mut plan)?;
    print_plan(&plan)?;
    if !report::confirm("Zbudować?") {
        println!(":: Przerwano: nic nie zbudowano ani nie zainstalowano");
        return Ok(false);
    }
    let mut installed_now = Vec::new();
    for prepared in plan.order {
        let base = prepared.base.clone();
        let ask = Ask::Always {
            as_deps: plan.deps.contains(&base),
        };
        println!(":: {base}");
        if build_and_gate(prepared, Mode::Install, ask, &mut st, state_path)? == Outcome::Declined {
            println!(":: {base}: przerwano, tej paczki nie zainstalowano");
            if !installed_now.is_empty() {
                println!(
                    ":: Wcześniej zainstalowane zależności zostają: {}",
                    installed_now.join(" ")
                );
            }
            return Ok(false);
        }
        installed_now.push(base);
    }
    Ok(true)
}

fn info(packages: &[String], state_path: &Path) -> Result<()> {
    let by_base = lookup(packages)?;
    let cache = state::cache_dir()?;
    let st = State::load(state_path)?;
    for (base, infos) in &by_base {
        let repo = aur::sync_repo(base, &cache)?;
        let committed = aur::read_srcinfo(&repo)?;
        let srcinfo = aur::parse_srcinfo(&sandbox::print_srcinfo(&repo)?, std::env::consts::ARCH);
        let drift = aur::srcinfo_mismatch(&committed, &srcinfo);
        warn_version_mismatch(&infos[0], &srcinfo);
        let domains = aur::source_domains(&srcinfo.sources);
        let prev = st.bases.get(base);
        let names: Vec<&str> = infos.iter().map(|i| i.name.as_str()).collect();
        println!("{base}  ({})", names.join(", "));
        println!("  wersja AUR:     {}", srcinfo.full_version());
        println!(
            "  opiekun:        {}",
            maintainer_label(infos[0].maintainer.as_deref())
        );
        println!(
            "  zmieniona:      {}",
            report::format_date(infos[0].last_modified)
        );
        match prev {
            Some(r) => println!(
                "  zatwierdzona:   {} (opiekun: {})",
                r.version,
                maintainer_label(r.maintainer.as_deref())
            ),
            None => println!("  zatwierdzona:   — (brak w stanie poligrafa)"),
        }
        println!("  domeny źródeł:");
        for d in &domains {
            let new = prev.is_some_and(|r| !r.domains.contains(d));
            println!("    {d}{}", if new { "  [NOWA]" } else { "" });
        }
        warn_unverified(&srcinfo);
        let mut meta = report::compare_meta(prev, infos[0].maintainer.as_deref(), &domains);
        meta.extend(drift.into_iter().map(Finding::SrcinfoMismatch));
        if !meta.is_empty() {
            println!(
                "{}",
                report::render(&format!("{base}: zmiany w metadanych"), &meta)
            );
        }
    }
    Ok(())
}

fn status(state_path: &Path) -> Result<()> {
    let st = State::load(state_path)?;
    if st.bases.is_empty() {
        println!("Brak zatwierdzonych paczek ({}).", state_path.display());
        return Ok(());
    }
    for (base, r) in &st.bases {
        let pkgs: Vec<&str> = r.packages.keys().map(String::as_str).collect();
        println!(
            "{base} {}  opiekun: {}  zatwierdzona: {}  [{}]",
            r.version,
            maintainer_label(r.maintainer.as_deref()),
            report::format_date(r.recorded_at as i64),
            pkgs.join(", ")
        );
    }
    Ok(())
}
