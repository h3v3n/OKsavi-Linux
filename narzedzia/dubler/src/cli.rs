use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "dubler",
    version,
    about = "Wczesna wersja. Testuje pacman -Syu na efemerycznym snapshocie Btrfs uruchomionym w systemd-nspawn"
)]
pub struct Cli {
    /// Katalog główny systemu (do testów; domyślnie /).
    #[arg(long, global = true, default_value = "/", hide = true)]
    pub root: PathBuf,
    /// Plik konfiguracji (domyślnie /etc/dubler.toml).
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,
    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Przetestuj aktualizację na kopii systemu.
    Run {
        /// Pomiń testy aplikacji (tylko rozruch).
        #[arg(long)]
        no_apps: bool,
        /// Zostaw snapshot po teście (do ręcznej analizy).
        #[arg(long)]
        keep_snapshot: bool,
        /// Przy REGRESJACH z jedną wskazaną paczką wstrzymaj ją automatycznie
        /// na DNI dni (domyślnie 7).
        #[arg(long, value_name = "DNI", num_args = 0..=1, default_missing_value = "7")]
        auto_hold: Option<u32>,
    },
    /// Stan: ostatni test, wstrzymane paczki, pozostałe snapshoty.
    Status,
    /// Pokaż raport (domyślnie najnowszy).
    Report {
        id: Option<String>,
        /// Surowy JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pokaż aplikacje, które będą testowane.
    Apps,
    /// Wstrzymaj paczkę (tymczasowe IgnorePkg).
    Hold {
        pkg: String,
        /// Na ile dni.
        #[arg(long, default_value_t = 7)]
        days: u32,
    },
    /// Zdejmij wstrzymanie paczki.
    Unhold { pkg: String },
    /// Usuń wygasłe wstrzymania.
    PruneHolds,
    /// Usuń osierocone snapshoty i kontenery po przerwanych testach.
    Clean,
}
