//! Logika komend.

use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use chrono::Utc;

use crate::cli::{Cli, Command as Cmd, Naming, RunArgs};
use crate::collect::{self, ctime, rfc3339};
use crate::config::{Config, Filter};
use crate::naming;
use crate::pacdb::{OwnedIndex, Pacman};
use crate::paths::{CONFIG, PACKAGES_DIR, Paths, STATE_DIR};
use crate::pkg::{self, PkgMeta};
use crate::state::{Adopted, Candidate, Origin, Store};

pub struct App {
    pub paths: Paths,
    pub config: Config,
    pub pacman: Pacman,
    pub store: Store,
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

fn origin_text(o: &Origin) -> String {
    let cmd = if o.cmdline.is_empty() {
        &o.comm
    } else {
        &o.cmdline
    };
    match &o.cwd {
        Some(cwd) => format!("`{}` w {}", shorten(cmd, 120), cwd.display()),
        None => format!("`{}`", shorten(cmd, 120)),
    }
}

impl App {
    pub fn new(root: PathBuf, config: Option<PathBuf>, pacman: PathBuf) -> Result<Self> {
        let paths = Paths::new(root);
        let config = Config::load(&config.unwrap_or_else(|| paths.host(CONFIG)))?;
        Ok(Self {
            pacman: Pacman::new(pacman, paths.clone()),
            store: Store::new(paths.clone()),
            paths,
            config,
        })
    }

    fn require_root(&self, what: &str) -> Result<()> {
        let uid = fs::metadata("/proc/self").map(|m| m.uid()).ok();
        if self.paths.is_system_root() && uid != Some(0) {
            bail!("{what} wymaga uprawnień roota (użyj sudo)");
        }
        Ok(())
    }

    pub fn cmd_daemon(&self) -> Result<()> {
        self.require_root("daemon")?;
        crate::daemon::run(&self.paths, &self.config)
    }

    pub fn cmd_list(&self) -> Result<()> {
        let pending = self.store.pending()?;
        // Paczkę mógł już usunąć zwykły `pacman -R`; o tym, co istnieje, decyduje jego baza.
        let owned = OwnedIndex::load(&self.paths)?;
        let mut adopted = self.store.adopted()?;
        adopted.retain(|a| owned.has_package(&a.name));
        if pending.candidates.is_empty() {
            println!("Brak kandydatów do adopcji.");
        } else {
            println!("Kandydaci do adopcji:");
            for c in &pending.candidates {
                println!(
                    "  #{:<4} {} {}  plików: {}  [{}, {}]",
                    c.id,
                    c.name_guess,
                    c.version_guess,
                    c.files.len(),
                    c.source,
                    c.detected
                );
                println!("        z: {}", origin_text(&c.origin));
                for f in c.files.iter().take(5) {
                    println!("        {}", f.display());
                }
                if c.files.len() > 5 {
                    println!(
                        "        … i {} więcej (adopcja inspect {})",
                        c.files.len() - 5,
                        c.id
                    );
                }
            }
        }
        if !adopted.is_empty() {
            println!("\nZaadoptowane paczki:");
            for a in &adopted {
                println!(
                    "  {} {}  plików: {}  [{}]  usuwanie: pacman -R {}",
                    a.name,
                    a.version,
                    a.files.len(),
                    a.adopted,
                    a.name
                );
            }
        }
        Ok(())
    }

    pub fn cmd_inspect(&self, id: u64) -> Result<()> {
        let c = self.store.get(id)?;
        let owned = OwnedIndex::load(&self.paths)?;
        println!("Kandydat #{}", c.id);
        println!("  wykryto:   {} ({})", c.detected, c.source);
        println!("  proces:    {} (PID {})", c.origin.comm, c.origin.pid);
        println!(
            "  polecenie: {}",
            if c.origin.cmdline.is_empty() {
                "?"
            } else {
                &c.origin.cmdline
            }
        );
        if let Some(cwd) = &c.origin.cwd {
            println!("  katalog:   {}", cwd.display());
        }
        println!(
            "  paczka:    {}{} {}",
            self.config.package_prefix, c.name_guess, c.version_guess
        );
        println!("  pliki ({}):", c.files.len());
        for f in &c.files {
            let mark = if owned.owns(f) {
                "  (należy już do paczki – zostanie pominięty)"
            } else if fs::symlink_metadata(self.paths.host(f)).is_err() {
                "  (nie istnieje – zostanie pominięty)"
            } else {
                ""
            };
            println!("    {}{mark}", f.display());
        }
        Ok(())
    }

    pub fn cmd_ignore(&self, id: u64) -> Result<()> {
        let _l = self.store.lock()?;
        let c = self.store.remove(id)?;
        println!("Odrzucono kandydata #{} ({} plików).", c.id, c.files.len());
        Ok(())
    }

    fn package_name(&self, c: &Candidate, naming: &Naming) -> Result<(String, String)> {
        let name = naming
            .name
            .clone()
            .unwrap_or_else(|| format!("{}{}", self.config.package_prefix, c.name_guess));
        naming::validate_name(&name)?;
        let version = naming::full_version(naming.pkgver.as_deref().unwrap_or(&c.version_guess))?;
        Ok((name, version))
    }

    pub fn cmd_adopt(&self, id: u64, naming: &Naming) -> Result<Adopted> {
        self.require_root("adopt")?;
        let _l = self.store.lock()?;
        let c = self.store.get(id)?;
        let (name, version) = self.package_name(&c, naming)?;
        let owned = OwnedIndex::load(&self.paths)?;
        if owned.has_package(&name) {
            bail!("paczka `{name}` już jest w bazie pacmana – podaj inną nazwę przez --name");
        }
        let (taken, files): (Vec<PathBuf>, Vec<PathBuf>) =
            c.files.iter().cloned().partition(|f| owned.owns(f));
        for f in &taken {
            println!("  pomijam {} – należy już do innej paczki", f.display());
        }

        let arch = pkg::native_arch().to_string();
        let now = Utc::now();
        let meta = PkgMeta {
            name: name.clone(),
            version: version.clone(),
            arch: arch.clone(),
            desc: format!(
                "Zaadoptowane przez adopcja z {} ({})",
                origin_text(&c.origin),
                now.format("%Y-%m-%d")
            ),
            packager: "adopcja (Oksavi Linux)".into(),
            builddate: now.timestamp(),
        };
        let pkg_logical =
            Path::new(PACKAGES_DIR).join(format!("{name}-{version}-{arch}.pkg.tar.zst"));
        let built = pkg::build(&self.paths, &meta, &files, &self.paths.host(&pkg_logical))?;
        for f in &built.skipped {
            println!("  pomijam {} – nie istnieje", f.display());
        }
        println!(
            "Zbudowano {} ({} plików, {} B).",
            pkg_logical.display(),
            built.files.len(),
            built.installed_size
        );

        self.pacman.register(&built.path)?;

        self.store.remove(id)?;
        let adopted = Adopted {
            name: name.clone(),
            version: version.clone(),
            arch,
            package: pkg_logical,
            adopted: rfc3339(SystemTime::now()),
            candidate_id: id,
            origin: c.origin,
            files: built.files,
        };
        let mut all = self.store.adopted()?;
        // Wpisy o paczkach usuniętych pacmanem (`owned` jest sprzed tej rejestracji).
        all.retain(|a| owned.has_package(&a.name));
        all.push(adopted.clone());
        self.store.save_adopted(&all)?;
        println!("✓ Zaadoptowano {name} {version}. Usuwanie: sudo pacman -R {name}");
        Ok(adopted)
    }

    /// Zdejmuje paczkę-ducha z bazy pacmana (`pacman -R --dbonly`); pliki
    /// zostają na dysku i przestają mieć właściciela. Działa tylko dla paczek
    /// z `adopted.json` – zwykłej paczce osierociłoby to pliki.
    pub fn cmd_resolve(&self, name: &str) -> Result<Adopted> {
        self.require_root("resolve")?;
        let _l = self.store.lock()?;
        let mut all = self.store.adopted()?;
        let Some(pos) = all.iter().position(|a| a.name == name) else {
            bail!(
                "`{name}` nie jest paczką zaadoptowaną przez adopcję (brak w adopted.json) – nic nie zmieniam"
            );
        };
        self.pacman.unregister(name)?;
        let a = all.remove(pos);
        self.store.save_adopted(&all)?;
        println!(
            "✓ {name} {} usunięta z bazy pacmana; {} plików zostało na dysku bez właściciela.",
            a.version,
            a.files.len()
        );
        println!(
            "  Teraz np.: sudo pacman -S <paczka>   (pliki, które ją blokują, wskaże pacman; \
             usuń je albo użyj --overwrite)"
        );
        println!(
            "  Zbudowana paczka zostaje w {} (ponowna rejestracja: sudo pacman -U --dbonly …).",
            a.package.display()
        );
        Ok(a)
    }

    pub fn cmd_run(&self, args: &RunArgs) -> Result<u8> {
        self.require_root("run")?;
        let filter = Filter::new(&self.config)?;
        // Przed uruchomieniem: czego dotknąć można, ale zabrać do paczki nie wolno.
        let existing =
            collect::Existing::scan(&self.paths, &filter, &OwnedIndex::load(&self.paths)?);
        let marker = self.paths.host(STATE_DIR).join(".run-marker");
        crate::state::atomic_write(&marker, b"", 0o600)?;
        let since = ctime(&fs::metadata(&marker)?);

        println!("adopcja: uruchamiam: {}", args.command.join(" "));
        let status = Command::new(&args.command[0])
            .args(&args.command[1..])
            .status()
            .with_context(|| format!("nie można uruchomić `{}`", args.command[0]))?;
        let code = u8::try_from(status.code().unwrap_or(1)).unwrap_or(1);

        let owned = OwnedIndex::load(&self.paths)?;
        let changed = collect::changed_since(&self.paths, &filter, since);
        let _ = fs::remove_file(&marker);
        let old: Vec<&PathBuf> = changed
            .iter()
            .filter(|f| filter.accepts(f) && !owned.owns(f) && existing.contains(&self.paths, f))
            .filter(|f| fs::symlink_metadata(self.paths.host(f)).is_ok_and(|m| !m.is_dir()))
            .collect();
        if !old.is_empty() {
            println!(
                "adopcja: te pliki istniały wcześniej i zostały zmienione – nie trafią do paczki:"
            );
            for f in old.iter().take(20) {
                println!("    {}", f.display());
            }
            if old.len() > 20 {
                println!("    … i {} więcej", old.len() - 20);
            }
        }
        let files = collect::select(
            &self.paths,
            &filter,
            &owned,
            &existing,
            changed,
            since..=SystemTime::now() + std::time::Duration::from_secs(2),
        );
        if files.is_empty() {
            println!("adopcja: nie wykryto nowych plików spoza pacmana w obserwowanych katalogach");
            return Ok(code);
        }

        let origin = Origin {
            comm: Path::new(&args.command[0]).file_name().map_or_else(
                || args.command[0].clone(),
                |n| n.to_string_lossy().into_owned(),
            ),
            cmdline: args.command.join(" "),
            cwd: std::env::current_dir().ok(),
            pid: std::process::id(),
        };
        let id = self.store.add(collect::candidate(
            &self.paths,
            "run",
            origin,
            SystemTime::now(),
            files.clone(),
        ))?;
        println!("adopcja: wykryto {} plików (kandydat #{id}):", files.len());
        for f in files.iter().take(20) {
            println!("    {}", f.display());
        }
        if files.len() > 20 {
            println!("    … i {} więcej (adopcja inspect {id})", files.len() - 20);
        }

        if !status.success() {
            println!(
                "adopcja: polecenie zakończyło się błędem ({status}) – kandydat #{id} czeka na decyzję"
            );
            return Ok(code);
        }
        if args.no_adopt {
            println!("adopcja: zaadoptuj później: sudo adopcja adopt {id}");
            return Ok(0);
        }
        let (name, version) = self.package_name(&self.store.get(id)?, &args.naming)?;
        let go = args.yes
            || (io::stdin().is_terminal()
                && ask(&format!("Zaadoptować jako {name} {version}? [T/n] "))?);
        if go {
            self.cmd_adopt(id, &args.naming)?;
        } else {
            println!(
                "adopcja: kandydat #{id} zapisany – sudo adopcja adopt {id} [--name …] [--version …]"
            );
        }
        Ok(0)
    }
}

fn ask(prompt: &str) -> Result<bool> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    Ok(matches!(
        line.trim().to_lowercase().as_str(),
        "" | "t" | "tak" | "y" | "yes"
    ))
}

pub fn run(cli: Cli) -> Result<u8> {
    let app = App::new(cli.root, cli.config, cli.pacman)?;
    match &cli.command {
        Cmd::Daemon => app.cmd_daemon().map(|_| 0),
        Cmd::List => app.cmd_list().map(|_| 0),
        Cmd::Inspect { id } => app.cmd_inspect(*id).map(|_| 0),
        Cmd::Adopt(a) => app.cmd_adopt(a.id, &a.naming).map(|_| 0),
        Cmd::Ignore { id } => app.cmd_ignore(*id).map(|_| 0),
        Cmd::Run(r) => app.cmd_run(r),
        Cmd::Resolve { package } => app.cmd_resolve(package).map(|_| 0),
    }
}
