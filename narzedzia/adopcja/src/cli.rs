//! Interfejs wiersza poleceń.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "adopcja",
    version,
    about = "Oksavi Linux: adopcja ręcznie zainstalowanych plików jako paczek pacmana",
    long_about = "Wykrywa pliki zainstalowane poza pacmanem (make install, skrypty, wrzucone binarki) \
                  i rejestruje je jako paczki w lokalnej bazie pacmana, żeby dało się je usunąć \
                  przez `pacman -R`."
)]
pub struct Cli {
    /// Katalog główny systemu (chroot, testy)
    #[arg(long, global = true, env = "ADOPCJA_ROOT", default_value = "/")]
    pub root: PathBuf,

    /// Plik konfiguracji (domyślnie <root>/etc/adopcja.toml)
    #[arg(long, global = true, env = "ADOPCJA_CONFIG")]
    pub config: Option<PathBuf>,

    /// Program pacman
    #[arg(long, global = true, env = "ADOPCJA_PACMAN", default_value = "pacman")]
    pub pacman: PathBuf,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Uruchom daemona fanotify (wymaga roota)
    Daemon,
    /// Pokaż kandydatów i zaadoptowane paczki
    List,
    /// Pokaż wszystkie pliki kandydata
    Inspect { id: u64 },
    /// Zbuduj paczkę z kandydata i zarejestruj ją w bazie pacmana
    Adopt(AdoptArgs),
    /// Odrzuć kandydata
    Ignore { id: u64 },
    /// Uruchom polecenie, śledź utworzone pliki i zaproponuj adopcję
    Run(RunArgs),
    /// Usuń zaadoptowaną paczkę z bazy pacmana, zostawiając pliki na dysku
    /// (np. przed instalacją prawdziwej paczki z repozytorium)
    Resolve { package: String },
}

#[derive(Debug, Args)]
pub struct AdoptArgs {
    pub id: u64,
    #[command(flatten)]
    pub naming: Naming,
}

#[derive(Debug, Clone, Default, Args)]
pub struct Naming {
    /// Nazwa paczki (domyślnie adopcja-<zgadnięta nazwa>)
    #[arg(long)]
    pub name: Option<String>,
    /// Wersja, np. 1.2 albo 1.2-3 (domyślnie zgadnięta albo data)
    #[arg(long = "version", id = "pkgver", value_name = "WERSJA")]
    pub pkgver: Option<String>,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    #[command(flatten)]
    pub naming: Naming,
    /// Adoptuj bez pytania
    #[arg(short, long)]
    pub yes: bool,
    /// Tylko zapisz kandydata, nie adoptuj
    #[arg(long, conflicts_with = "yes")]
    pub no_adopt: bool,
    /// Polecenie do uruchomienia (po `--`)
    #[arg(trailing_var_arg = true, required = true, num_args = 1.., value_name = "POLECENIE")]
    pub command: Vec<String>,
}
