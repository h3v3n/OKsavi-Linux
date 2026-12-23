//! Definicja interfejsu wiersza poleceń.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::paths::DEFAULT_ARCHIVE_URL;
use crate::resolve::Strategy;

#[derive(Debug, Parser)]
#[command(
    name = "intencje",
    version,
    about = "Oksavi Linux: konfiguracja jako lista intencji – koniec z ręcznym pacdiff",
    long_about = "Scala pliki .pacnew automatycznie: Twoje zmiany (intencje) są nakładane na nowy \
                  plik domyślny, a pytanie pada tylko o pojedyncze klucze, które upstream zmienił \
                  w tym samym miejscu."
)]
pub struct Cli {
    /// Katalog główny systemu (chroot, testy)
    #[arg(long, global = true, env = "INTENCJE_ROOT", default_value = "/")]
    pub root: PathBuf,

    /// Program pacman używany do zapytań
    #[arg(long, global = true, env = "INTENCJE_PACMAN", default_value = "pacman")]
    pub pacman: PathBuf,

    /// Adres Arch Linux Archive
    #[arg(long, global = true, env = "INTENCJE_ARCHIVE_URL", default_value = DEFAULT_ARCHIVE_URL)]
    pub archive_url: String,

    /// Nie pobieraj paczek z sieci
    #[arg(long, global = true)]
    pub offline: bool,

    /// Nie weryfikuj podpisów paczek pobranych z archiwum (niezalecane)
    #[arg(long, global = true)]
    pub no_verify: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Pokaż wykryte pliki .pacnew / .pacsave
    Scan,
    /// Scal pliki .pacnew (wszystkie albo podane)
    Merge(MergeArgs),
    /// Pokaż zapisane intencje
    List {
        /// Tylko intencje dla tego pliku, np. /etc/pacman.conf
        path: Option<PathBuf>,
    },
    /// Eksportuj intencje do jednego pliku (przeniesienie na nową maszynę)
    Export {
        /// Plik wynikowy (domyślnie standardowe wyjście)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Nałóż wyeksportowane intencje na bieżący system
    Apply(ApplyArgs),
    /// Cofnij zmianę z automatycznej kopii zapasowej
    Rollback {
        /// Identyfikator kopii (domyślnie ostatnia zmiana)
        id: Option<String>,
        /// Wypisz dostępne kopie
        #[arg(long)]
        list: bool,
    },
    /// Wypisz lub zainstaluj hook ALPM
    Hook {
        /// Zapisz do /etc/pacman.d/hooks/90-oksavi-intencje.hook
        #[arg(long)]
        install: bool,
    },
}

#[derive(Debug, Args)]
pub struct MergeArgs {
    /// Pliki do scalenia (plik lub plik.pacnew); domyślnie wszystkie wykryte
    pub paths: Vec<PathBuf>,
    /// Pokaż wynik bez zapisywania czegokolwiek
    #[arg(long)]
    pub dry_run: bool,
    /// Nie zadawaj pytań
    #[arg(long)]
    pub non_interactive: bool,
    /// Co robić z konfliktami bez pytania
    #[arg(long, value_enum, default_value_t = Strategy::Ask)]
    pub strategy: Strategy,
    /// Tryb hooka pacmana: bez pytań, zawsze kod wyjścia 0
    #[arg(long)]
    pub hook: bool,
}

#[derive(Debug, Args)]
pub struct ApplyArgs {
    /// Plik z `intencje export`
    pub file: PathBuf,
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub non_interactive: bool,
    #[arg(long, value_enum, default_value_t = Strategy::Ask)]
    pub strategy: Strategy,
}
