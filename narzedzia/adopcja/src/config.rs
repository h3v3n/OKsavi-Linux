//! Konfiguracja (`/etc/adopcja.toml`) i filtr ścieżek.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};

/// Pliki tymczasowe i generowane (cache, bazy, stan usług) – nigdy nie są
/// „ręczną instalacją”, nawet gdy zapisze je proces spoza pacmana.
const DEFAULT_EXCLUDE: &[&str] = &[
    "**/*.tmp",
    "**/*.temp",
    "**/*.swp",
    "**/*~",
    "**/.#*",
    "**/*.part",
    "**/__pycache__/**",
    "**/*.pyc",
    "**/.cache/**",
    "**/*.cache",
    "/usr/lib/locale/locale-archive",
    "/usr/lib/modules/**",
    "/usr/lib/udev/hwdb.bin",
    "/usr/share/mime/*",
    "/usr/share/mime/[!p]*/**",
    "/usr/share/glib-2.0/schemas/gschemas.compiled",
    "/usr/share/info/dir",
    "/usr/share/fonts/**/fonts.dir",
    "/usr/share/fonts/**/fonts.scale",
    "/usr/share/fonts/**/.uuid",
    "/etc/ld.so.cache",
    "/etc/resolv.conf",
    "/etc/adjtime",
    "/etc/machine-id",
    "/etc/localtime",
    "/etc/mtab",
    "/etc/.pwd.lock",
    "/etc/*-",
    "/etc/udev/hwdb.bin",
    "/etc/pacman.d/gnupg/**",
    "/etc/pacman.d/dubler-ignore.conf",
    "/etc/oksavi/**",
    "/etc/systemd/system/*.wants/**",
    "/etc/systemd/system/*.requires/**",
    "/etc/systemd/user/*.wants/**",
    "/etc/ssl/certs/**",
    "/etc/ca-certificates/extracted/**",
    "/etc/ssh/ssh_host_*",
    "/etc/NetworkManager/system-connections/**",
    "/etc/cups/**",
    "/etc/lvm/archive/**",
    "/etc/lvm/backup/**",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Obserwowane katalogi (rekurencyjnie).
    pub watch: Vec<PathBuf>,
    /// Wzorce glob (na pełnej ścieżce) – pliki pomijane.
    pub exclude: Vec<String>,
    /// Po tylu sekundach bez nowych zapisów sesja jest zamykana.
    pub idle_timeout_secs: u64,
    /// Procesy (lub ich przodkowie), których zapisy są ignorowane.
    pub ignore_processes: Vec<String>,
    /// Prefiks nazw paczek tworzonych bez `--name`.
    pub package_prefix: String,
}

impl Default for Config {
    fn default() -> Self {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        Self {
            watch: ["/usr", "/etc", "/opt"].iter().map(PathBuf::from).collect(),
            exclude: s(DEFAULT_EXCLUDE),
            idle_timeout_secs: 10,
            ignore_processes: s(&[
                "pacman",
                "makepkg",
                "yay",
                "paru",
                "pamac",
                "pamac-daemon",
                "pikaur",
                "aura",
                "trizen",
                "packagekitd",
                "adopcja",
            ]),
            package_prefix: "adopcja-".into(),
        }
    }
}

impl Config {
    /// Wczytuje konfigurację; brak pliku = wartości domyślne.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("błąd w {}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("nie można odczytać {}", path.display())),
        }
    }
}

/// Wzorce plików tymczasowych i generowanych. Same nie tworzą kandydata, ale jeśli leżą
/// w katalogu założonym przez śledzoną instalację, należą do niej – inaczej zostałyby na dysku
/// po `pacman -R`. Pozostałe wykluczenia (także własne użytkownika) obowiązują zawsze.
const SOFT_EXCLUDE: &[&str] = &[
    "**/*.tmp",
    "**/*.temp",
    "**/*.swp",
    "**/*~",
    "**/.#*",
    "**/*.part",
    "**/__pycache__/**",
    "**/*.pyc",
    "**/.cache/**",
    "**/*.cache",
];

/// Decyduje, które ścieżki (logiczne) w ogóle nas interesują.
pub struct Filter {
    watch: Vec<PathBuf>,
    exclude: GlobSet,
    hard: GlobSet,
}

impl Filter {
    pub fn new(cfg: &Config) -> Result<Self> {
        let (mut b, mut hard) = (GlobSetBuilder::new(), GlobSetBuilder::new());
        for pat in &cfg.exclude {
            let glob = GlobBuilder::new(pat)
                .literal_separator(true)
                .build()
                .with_context(|| format!("niepoprawny wzorzec wykluczenia `{pat}`"))?;
            if !SOFT_EXCLUDE.contains(&pat.as_str()) {
                hard.add(glob.clone());
            }
            b.add(glob);
        }
        Ok(Self {
            watch: cfg.watch.clone(),
            exclude: b.build()?,
            hard: hard.build()?,
        })
    }

    pub fn watch(&self) -> &[PathBuf] {
        &self.watch
    }

    pub fn watched(&self, p: &Path) -> bool {
        self.watch.iter().any(|w| p.starts_with(w))
    }

    pub fn excluded(&self, p: &Path) -> bool {
        self.exclude.is_match(p)
    }

    /// Czy ścieżka może trafić do paczki (choćby jako pozostałość, patrz [`SOFT_EXCLUDE`]).
    pub fn allows(&self, p: &Path) -> bool {
        self.watched(p) && !self.hard.is_match(p)
    }

    pub fn accepts(&self, p: &Path) -> bool {
        self.watched(p) && !self.excluded(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_filter() {
        let f = Filter::new(&Config::default()).unwrap();
        let ok = |p: &str| f.accepts(Path::new(p));
        assert!(ok("/usr/local/bin/foo"));
        assert!(ok("/opt/app/bin/app"));
        assert!(ok("/usr/lib/libfoo.so.1"));
        assert!(ok("/usr/share/applications/foo.desktop"));
        assert!(
            ok("/usr/share/doc/foo/README"),
            "cały /usr jest obserwowany"
        );
        assert!(!ok("/srv/foo"), "poza obserwowanymi");
        assert!(!ok("/optx/bin/foo"), "prefiks po komponentach");
        assert!(!ok("/home/u/foo"));
        assert!(!ok("/usr/local/bin/foo.tmp"));
        assert!(!ok("/usr/local/bin/.foo.swp"));
        assert!(!ok("/opt/app/lib/__pycache__/x.cpython-313.pyc"));
        assert!(!ok("/usr/lib/gio/modules/giomodule.cache"));
        assert!(!ok("/usr/share/applications/mimeinfo.cache"));
        assert!(!ok("/usr/lib/modules/6.18/modules.dep"));
        assert!(!ok("/usr/local/bin/foo~"));
    }

    /// Ręczne instalacje lądują też w /etc (pliki konfiguracyjne, jednostki, reguły udev)
    /// i w całym /usr, nie tylko w kilku podkatalogach.
    #[test]
    fn default_watch_covers_usr_etc_opt_without_cache_noise() {
        let f = Filter::new(&Config::default()).unwrap();
        let ok = |p: &str| f.accepts(Path::new(p));
        for p in [
            "/etc/systemd/system/app.service",
            "/etc/udev/rules.d/99-app.rules",
            "/etc/app/app.conf",
            "/usr/share/app/data.bin",
            "/usr/include/app.h",
            "/usr/bin/app",
            "/opt/app/app",
        ] {
            assert!(ok(p), "{p} powinno być obserwowane");
        }
        for p in [
            "/etc/ld.so.cache",
            "/etc/resolv.conf",
            "/etc/adjtime",
            "/etc/.pwd.lock",
            "/etc/shadow-",
            "/etc/pacman.d/gnupg/pubring.gpg",
            "/etc/systemd/system/multi-user.target.wants/app.service",
            "/usr/lib/modules/6.18.0/modules.dep",
            "/usr/share/icons/hicolor/icon-theme.cache",
            "/usr/share/mime/mime.cache",
            "/usr/share/glib-2.0/schemas/gschemas.compiled",
            "/usr/share/info/dir",
            "/usr/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache",
        ] {
            assert!(
                !ok(p),
                "{p} to plik generowany – nie powinien być kandydatem"
            );
        }
    }

    #[test]
    fn config_from_toml_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("adopcja.toml");
        assert_eq!(Config::load(&p).unwrap(), Config::default());
        fs::write(&p, "watch = [\"/srv\"]\nidle_timeout_secs = 3\n").unwrap();
        let c = Config::load(&p).unwrap();
        assert_eq!(c.watch, vec![PathBuf::from("/srv")]);
        assert_eq!(c.idle_timeout_secs, 3);
        assert_eq!(c.package_prefix, "adopcja-");
        fs::write(&p, "wach = []\n").unwrap();
        assert!(Config::load(&p).is_err(), "literówki w kluczach są błędem");
    }

    #[test]
    fn contrib_config_matches_defaults() {
        let text = include_str!("../contrib/adopcja.toml");
        let c: Config = toml::from_str(text).unwrap();
        assert_eq!(c, Config::default());
    }

    /// Pliki, które tworzą pozostałe narzędzia Oksavi, to nie ręczna instalacja.
    #[test]
    fn state_of_other_oksavi_tools_is_ignored() {
        let f = Filter::new(&Config::default()).unwrap();
        for p in [
            "/etc/oksavi/intents/etc/pacman.conf.toml",
            "/etc/pacman.d/dubler-ignore.conf",
        ] {
            assert!(!f.allows(Path::new(p)), "{p}");
        }
    }
}
