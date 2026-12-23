//! Behavioral features of a package: install scriptlet, persistence paths, setuid/setgid files and
//! file capabilities.
//!
//! * [`scan_package`] checks every tar header of a built `.pkg.tar.zst`, then extracts it with
//!   bsdtar into a temporary directory and scans the real file tree.
//! * [`scan_installed`] builds the same fingerprint from the local pacman database, as a baseline
//!   for packages installed before poligraf (e.g. with yay / paru).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Normalized, comparable feature set of one package.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub version: String,
    /// Full `.INSTALL` text (small; kept so changes can be shown and diffed).
    pub install_script: Option<String>,
    pub persistence: BTreeSet<String>,
    /// Content of every persistence file (see [`content_of`]). An unchanged path may start
    /// something else: `ExecStart=` of a known service is as good as a new service.
    #[serde(default)]
    pub contents: BTreeMap<String, String>,
    pub setuid: BTreeSet<String>,
    pub setgid: BTreeSet<String>,
    /// Files with a `security.capability` xattr (file capabilities).
    pub capabilities: BTreeSet<String>,
    /// Entries with names that do not mean what they say (`..`, `//`, absolute, written
    /// through a symlink). Always reported, regardless of the baseline.
    #[serde(default)]
    pub unsafe_paths: BTreeSet<String>,
}

/// A scanned package file.
#[derive(Debug, Clone)]
pub struct PackageScan {
    pub name: String,
    /// SHA-256 of exactly the bytes that were scanned (see [`scan_package`]).
    pub sha256: String,
    pub fingerprint: Fingerprint,
}

const EXACT: &[(&str, &str)] = &[
    (
        "/etc/ld.so.preload",
        "ld.so.preload (wstrzykiwanie biblioteki do każdego procesu)",
    ),
    ("/etc/ld.so.conf", "ścieżka bibliotek ld.so"),
    ("/etc/sudoers", "reguła sudo"),
    ("/etc/sudo.conf", "konfiguracja sudo (wtyczki)"),
    ("/etc/doas.conf", "reguła doas"),
    ("/etc/environment", "zmienne środowiska każdej sesji"),
    ("/etc/profile", "skrypt logowania powłoki"),
    ("/etc/bash.bashrc", "skrypt startowy basha"),
    ("/etc/bash.bash_logout", "skrypt startowy basha"),
    ("/etc/crontab", "zadanie cron"),
    ("/etc/anacrontab", "zadanie cron"),
    ("/etc/pacman.conf", "konfiguracja pacmana"),
    ("/etc/makepkg.conf", "konfiguracja makepkg (kod powłoki)"),
    ("/etc/mkinitcpio.conf", "initramfs (kod przy starcie)"),
    ("/etc/default/grub", "konfiguracja GRUB-a (kod powłoki)"),
    ("/etc/sysctl.conf", "ustawienia jądra (sysctl)"),
    ("/etc/gitconfig", "globalna konfiguracja gita (polecenia)"),
    ("/etc/passwd", "baza kont"),
    ("/etc/shadow", "baza kont"),
    ("/etc/group", "baza kont"),
    ("/etc/rc.local", "skrypt startowy"),
];

/// (directory, category). A symlink that takes the place of such a directory counts too.
const PREFIXES: &[(&str, &str)] = &[
    ("/etc/systemd/", "konfiguracja lub usługa systemd"),
    ("/usr/lib/systemd/system/", "usługa systemd (systemowa)"),
    ("/usr/lib/systemd/user/", "usługa systemd (użytkownika)"),
    (
        "/usr/lib/systemd/system-generators/",
        "generator systemd (uruchamiany przy starcie)",
    ),
    (
        "/usr/lib/systemd/user-generators/",
        "generator systemd użytkownika",
    ),
    (
        "/usr/lib/systemd/system-environment-generators/",
        "generator środowiska systemd",
    ),
    (
        "/usr/lib/systemd/user-environment-generators/",
        "generator środowiska systemd",
    ),
    (
        "/usr/lib/systemd/system-sleep/",
        "skrypt uśpienia (uruchamiany jako root)",
    ),
    (
        "/usr/lib/systemd/system-shutdown/",
        "skrypt wyłączania (uruchamiany jako root)",
    ),
    (
        "/usr/lib/systemd/system-preset/",
        "preset systemd (włączanie usług)",
    ),
    (
        "/usr/lib/systemd/user-preset/",
        "preset systemd (włączanie usług)",
    ),
    ("/usr/lib/systemd/system.conf.d/", "konfiguracja systemd"),
    ("/usr/lib/systemd/user.conf.d/", "konfiguracja systemd"),
    ("/usr/lib/environment.d/", "zmienne środowiska każdej sesji"),
    ("/etc/environment.d/", "zmienne środowiska każdej sesji"),
    (
        "/usr/lib/tmpfiles.d/",
        "tmpfiles.d (tworzy/zmienia pliki jako root przy starcie)",
    ),
    (
        "/etc/tmpfiles.d/",
        "tmpfiles.d (tworzy/zmienia pliki jako root przy starcie)",
    ),
    ("/usr/lib/sysusers.d/", "sysusers.d (tworzy konta)"),
    ("/etc/sysusers.d/", "sysusers.d (tworzy konta)"),
    ("/usr/lib/sysctl.d/", "ustawienia jądra (sysctl)"),
    ("/etc/sysctl.d/", "ustawienia jądra (sysctl)"),
    ("/usr/lib/binfmt.d/", "binfmt (interpreter plików)"),
    ("/etc/binfmt.d/", "binfmt (interpreter plików)"),
    ("/etc/xdg/autostart/", "autostart sesji graficznej"),
    ("/usr/share/gnome/autostart/", "autostart sesji graficznej"),
    (
        "/etc/xdg/plasma-workspace/",
        "autostart sesji graficznej (Plasma)",
    ),
    ("/etc/X11/", "skrypty i konfiguracja X11"),
    ("/usr/share/xsessions/", "sesja graficzna"),
    ("/usr/share/wayland-sessions/", "sesja graficzna"),
    ("/etc/profile.d/", "skrypt logowania powłoki"),
    ("/etc/zsh/", "skrypt startowy zsh"),
    ("/etc/fish/", "skrypt startowy fish"),
    ("/usr/share/fish/vendor_conf.d/", "skrypt startowy fish"),
    ("/etc/skel/", "wzór katalogu domowego"),
    ("/root/", "katalog domowy roota"),
    ("/home/", "katalog domowy użytkownika"),
    ("/etc/pam.d/", "konfiguracja PAM (logowanie / sudo)"),
    ("/usr/lib/pam.d/", "konfiguracja PAM (logowanie / sudo)"),
    ("/etc/security/", "konfiguracja PAM (logowanie / sudo)"),
    ("/usr/lib/security/", "moduł PAM (kod w procesie logowania)"),
    ("/etc/sudoers.d/", "reguła sudo"),
    (
        "/usr/share/polkit-1/",
        "reguła lub akcja polkit (uprawnienia)",
    ),
    ("/etc/polkit-1/", "reguła polkit (uprawnienia)"),
    ("/etc/ssh/", "konfiguracja SSH"),
    ("/usr/lib/modules-load.d/", "ładowanie modułów jądra"),
    ("/etc/modules-load.d/", "ładowanie modułów jądra"),
    (
        "/usr/lib/modprobe.d/",
        "konfiguracja modprobe (polecenia install)",
    ),
    (
        "/etc/modprobe.d/",
        "konfiguracja modprobe (polecenia install)",
    ),
    ("/etc/udev/", "reguła udev"),
    ("/usr/lib/udev/rules.d/", "reguła udev"),
    ("/usr/lib/initcpio/", "initramfs (kod przy starcie)"),
    ("/etc/initcpio/", "initramfs (kod przy starcie)"),
    ("/etc/mkinitcpio.conf.d/", "initramfs (kod przy starcie)"),
    ("/etc/mkinitcpio.d/", "initramfs (kod przy starcie)"),
    ("/usr/lib/kernel/install.d/", "skrypt instalacji jądra"),
    ("/etc/kernel/", "skrypt instalacji jądra"),
    ("/etc/grub.d/", "skrypt GRUB-a (uruchamiany jako root)"),
    ("/boot/", "plik startowy systemu"),
    ("/etc/cron.d/", "zadanie cron"),
    ("/etc/cron.hourly/", "zadanie cron"),
    ("/etc/cron.daily/", "zadanie cron"),
    ("/etc/cron.weekly/", "zadanie cron"),
    ("/etc/cron.monthly/", "zadanie cron"),
    ("/var/spool/cron/", "zadanie cron"),
    ("/var/spool/at/", "zadanie at"),
    (
        "/usr/lib/NetworkManager/",
        "skrypt lub wtyczka NetworkManagera",
    ),
    (
        "/etc/NetworkManager/",
        "skrypt lub ustawienia NetworkManagera",
    ),
    ("/etc/acpi/", "skrypt zdarzeń ACPI"),
    ("/usr/share/libalpm/", "hook pacmana"),
    ("/etc/pacman.d/", "hook lub konfiguracja pacmana"),
    ("/etc/makepkg.conf.d/", "konfiguracja makepkg (kod powłoki)"),
    ("/etc/ld.so.conf.d/", "ścieżka bibliotek ld.so"),
    (
        "/usr/share/dbus-1/system-services/",
        "usługa D-Bus uruchamiana jako root",
    ),
    (
        "/usr/share/dbus-1/services/",
        "usługa D-Bus sesji użytkownika",
    ),
    ("/usr/share/dbus-1/system.d/", "uprawnienia D-Bus"),
    ("/etc/dbus-1/", "uprawnienia D-Bus"),
    (
        "/usr/local/",
        "/usr/local (wyprzedza programy systemowe w PATH)",
    ),
];

/// Compatibility directory names of the merged `/usr` layout.
fn merged_usr(path: &str) -> std::borrow::Cow<'_, str> {
    for (alias, real) in [
        ("/lib/", "/usr/lib/"),
        ("/lib64/", "/usr/lib/"),
        ("/usr/lib64/", "/usr/lib/"),
    ] {
        if let Some(rest) = path.strip_prefix(alias) {
            return format!("{real}{rest}").into();
        }
    }
    path.into()
}

/// Where a persistence path leads (for the human report).
pub fn persistence_category(path: &str) -> Option<&'static str> {
    let path = merged_usr(path);
    if let Some((_, label)) = EXACT.iter().find(|(p, _)| *p == path) {
        return Some(label);
    }
    if let Some((_, tail)) = path.rsplit_once("/site-packages/")
        && !tail.contains('/')
        && (tail.ends_with(".pth") || tail == "sitecustomize.py" || tail == "usercustomize.py")
    {
        return Some("kod uruchamiany przy każdym starcie Pythona");
    }
    PREFIXES
        .iter()
        .find(|(prefix, _)| path.starts_with(prefix))
        .map(|(_, label)| *label)
}

/// Whether a symlink at `path` would stand in for a persistence directory (or its parent).
fn replaces_persistence_dir(path: &str) -> bool {
    let dir = format!("{}/", merged_usr(path));
    PREFIXES.iter().any(|(prefix, _)| prefix.starts_with(&dir))
}

/// Absolute target of the symlink `link` -> `target`, resolved lexically.
fn link_target(link: &str, target: &str) -> String {
    let base = if target.starts_with('/') {
        ""
    } else {
        link.rsplit_once('/').map_or("", |(dir, _)| dir)
    };
    let mut parts: Vec<&str> = Vec::new();
    for comp in base.split('/').chain(target.split('/')) {
        match comp {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Every parent directory of `path`, from the longest (`a/b/c` -> `a/b`, `a`).
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.rmatch_indices('/').map(|(i, _)| &path[..i])
}

/// The persistence files among `paths`, following symlinks: a link inside a persistence
/// directory (or in place of one) makes whatever it points to persistence as well.
/// `link` returns the target of a symlink, `None` for other files.
fn persistence_paths(paths: &[String], link: &dyn Fn(&str) -> Option<String>) -> BTreeSet<String> {
    let mut found: BTreeSet<String> = BTreeSet::new();
    let mut targets: BTreeSet<String> = BTreeSet::new();
    loop {
        let before = found.len();
        for p in paths {
            if found.contains(p) {
                continue;
            }
            let pointed_at = targets.contains("/")
                || targets.contains(p)
                || ancestors(p).any(|a| targets.contains(a));
            let known = pointed_at || persistence_category(p).is_some();
            let target = link(p);
            if known || (target.is_some() && replaces_persistence_dir(p)) {
                if let Some(t) = target {
                    targets.insert(link_target(p, &t));
                }
                found.insert(p.clone());
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

/// Longest text kept in the fingerprint (to show a diff); larger files are hashed.
const MAX_TEXT: usize = 64 * 1024;

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(data))
}

/// Comparable content of a file: `link:<target>`, `elf`, `text:<content>` or `sha256:<hex>`.
/// ELF modules differ in every version, so only the fact that it is ELF is recorded.
fn content_of(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_symlink() {
        let target = std::fs::read_link(path).ok()?;
        return Some(format!("link:{}", target.to_string_lossy()));
    }
    if !meta.is_file() {
        return Some("special".into());
    }
    let data = std::fs::read(path).ok()?;
    if data.starts_with(b"\x7fELF") {
        return Some("elf".into());
    }
    if data.len() <= MAX_TEXT
        && let Ok(text) = std::str::from_utf8(&data)
    {
        return Some(format!("text:{text}"));
    }
    Some(format!("sha256:{}", sha256_hex(&data)))
}

/// Whether two [`content_of`] values describe the same file content.
pub fn same_content(a: &str, b: &str) -> bool {
    let hashed = |c: &str| match c.strip_prefix("text:") {
        Some(text) => format!("sha256:{}", sha256_hex(text.as_bytes())),
        None => c.to_string(),
    };
    a == b || hashed(a) == hashed(b)
}

const S_ISUID: u32 = 0o4000;
const S_ISGID: u32 = 0o2000;

/// Records a regular file / symlink at absolute `path` with `mode` into `fp`.
fn classify(fp: &mut Fingerprint, path: &str, mode: u32) {
    if persistence_category(path).is_some() {
        fp.persistence.insert(path.to_string());
    }
    if mode & S_ISUID != 0 {
        fp.setuid.insert(path.to_string());
    }
    if mode & S_ISGID != 0 {
        fp.setgid.insert(path.to_string());
    }
}

/// Every value of `key`, read like pacman does: split at the first `=`, spaces trimmed.
fn pkginfo_values<'a>(pkginfo: &'a str, key: &str) -> impl Iterator<Item = &'a str> {
    pkginfo.lines().filter_map(move |l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim())
    })
}

/// Why an archive entry name is unsafe, or `None` for a normal relative path.
///
/// Anything that the kernel would resolve to a different path than the literal string
/// (`//`, `/./`, `..`, a leading `/`) is rejected outright: comparing such names with the
/// persistence prefixes would let `etc//xdg/autostart/x` slip through.
pub fn unsafe_name(raw: &str) -> Option<&'static str> {
    if raw.starts_with('/') {
        return Some("ścieżka absolutna");
    }
    let rel = raw.strip_prefix("./").unwrap_or(raw);
    let rel = rel.strip_suffix('/').unwrap_or(rel);
    if rel.is_empty() {
        return None;
    }
    for comp in rel.split('/') {
        match comp {
            "" => return Some("pusty komponent ścieżki (//)"),
            "." => return Some("komponent „.” w ścieżce"),
            ".." => return Some("komponent „..” w ścieżce"),
            _ => {}
        }
    }
    None
}

/// What the tar headers say, before anything is written to disk.
#[derive(Debug, Default)]
struct Listing {
    pkgname: Option<String>,
    version: String,
    install_script: Option<String>,
    /// `"/path  (reason)"` for every unsafe entry.
    unsafe_paths: BTreeSet<String>,
    /// Normalized absolute path -> mode, for every non-directory entry.
    modes: BTreeMap<String, u32>,
    capabilities: BTreeSet<String>,
}

/// Whether a pax key carries an extended attribute pacman would write to disk. Any attribute
/// outside `user.*` counts: libarchive decodes `%XX` in the names, and packages have no
/// legitimate use for other system attributes.
fn is_system_xattr(key: &str) -> bool {
    ["SCHILY.xattr.", "LIBARCHIVE.xattr."]
        .iter()
        .find_map(|p| key.strip_prefix(p))
        .is_some_and(|name| !name.starts_with("user."))
}

fn list_archive<R: Read>(reader: R) -> Result<Listing> {
    let mut archive = tar::Archive::new(reader);
    let mut l = Listing::default();
    let mut symlinks: BTreeSet<String> = BTreeSet::new();
    for entry in archive.entries().context("invalid tar archive")? {
        let mut entry = entry.context("invalid tar entry")?;
        let raw = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        if let Some(why) = unsafe_name(&raw) {
            l.unsafe_paths.insert(format!("{raw}  ({why})"));
            continue;
        }
        let rel = raw.strip_prefix("./").unwrap_or(&raw);
        let rel = rel.strip_suffix('/').unwrap_or(rel).to_string();
        match rel.as_str() {
            "" => continue,
            ".PKGINFO" => {
                if l.pkgname.is_some() {
                    l.unsafe_paths.insert(format!("{raw}  (podwójny wpis)"));
                }
                let mut text = String::new();
                entry
                    .read_to_string(&mut text)
                    .context("unreadable .PKGINFO")?;
                for key in ["pkgname", "pkgver"] {
                    if pkginfo_values(&text, key).count() != 1 {
                        l.unsafe_paths.insert(format!(
                            ".PKGINFO  (pole {key} musi wystąpić dokładnie raz)"
                        ));
                    }
                }
                l.pkgname = pkginfo_values(&text, "pkgname").last().map(str::to_string);
                l.version = pkginfo_values(&text, "pkgver")
                    .last()
                    .unwrap_or_default()
                    .to_string();
                continue;
            }
            ".INSTALL" => {
                if l.install_script.is_some() {
                    l.unsafe_paths.insert(format!("{raw}  (podwójny wpis)"));
                }
                let mut text = String::new();
                entry
                    .read_to_string(&mut text)
                    .context("unreadable .INSTALL")?;
                l.install_script = Some(text);
                continue;
            }
            // Other package metadata (.BUILDINFO, .MTREE, ...) is not installed.
            meta if meta.starts_with('.') && !meta.contains('/') => continue,
            _ => {}
        }
        if let Some(link) = ancestors(&rel).find(|a| symlinks.contains(*a)) {
            l.unsafe_paths
                .insert(format!("{raw}  (zapis przez dowiązanie /{link})"));
            continue;
        }
        let kind = entry.header().entry_type();
        if kind.is_symlink() {
            symlinks.insert(rel.clone());
        }
        if kind.is_hard_link() {
            let target = entry
                .link_name_bytes()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            if let Some(why) = unsafe_name(&target) {
                l.unsafe_paths.insert(format!(
                    "{raw} -> {target}  (cel twardego dowiązania: {why})"
                ));
                continue;
            }
        }
        if kind.is_dir() {
            continue;
        }
        let abs = format!("/{rel}");
        if let Some(exts) = entry.pax_extensions().ok().flatten() {
            for ext in exts {
                match ext.as_ref().map(|e| e.key()) {
                    Ok(Ok(k)) if is_system_xattr(k) => {
                        l.capabilities.insert(abs.clone());
                    }
                    Ok(Ok(_)) => {}
                    _ => {
                        l.unsafe_paths
                            .insert(format!("{raw}  (nieczytelny nagłówek pax)"));
                    }
                }
            }
        }
        match entry.header().mode() {
            // Duplicated entries: keep every bit ever seen.
            Ok(mode) => *l.modes.entry(abs).or_default() |= mode,
            Err(_) => {
                l.unsafe_paths
                    .insert(format!("{raw}  (nieczytelne uprawnienia)"));
            }
        }
    }
    Ok(l)
}

fn fingerprint_from(l: &Listing) -> Fingerprint {
    let mut fp = Fingerprint {
        version: l.version.clone(),
        install_script: l.install_script.clone(),
        capabilities: l.capabilities.clone(),
        unsafe_paths: l.unsafe_paths.clone(),
        ..Fingerprint::default()
    };
    for (path, mode) in &l.modes {
        classify(&mut fp, path, *mode);
    }
    fp
}

/// Lists the package as libarchive sees it: bsdtar re-encodes the archive (nothing is written
/// to disk) and the clean copy is listed. pacman uses the same library, so a header that our
/// tar parser and libarchive read differently cannot hide a setuid bit or a capability.
fn list_canonical(pkg: &Path) -> Result<Listing> {
    let mut source = std::ffi::OsString::from("@");
    source.push(std::fs::canonicalize(pkg)?);
    let mut child = std::process::Command::new("bsdtar")
        .args(["-c", "-P", "--format=pax", "-f", "-"])
        .arg(source)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .context("cannot run bsdtar (libarchive)")?;
    let stdout = child.stdout.take().context("bsdtar has no stdout")?;
    let mut stdout = std::io::BufReader::new(stdout);
    let listing = list_archive(&mut stdout);
    // Drain the padding after the end marker, or bsdtar could die of SIGPIPE.
    let _ = std::io::copy(&mut stdout, &mut std::io::sink());
    let status = child.wait()?;
    let listing = listing?;
    if !status.success() {
        bail!("bsdtar cannot read {}", pkg.display());
    }
    Ok(listing)
}

/// Scans a built package: header listing first, then (if every name is safe) a real
/// extraction with bsdtar into a private temporary directory and a walk of the actual tree.
///
/// Setuid/setgid bits and capabilities come from the headers: an unprivileged extraction
/// drops them, so the tree cannot show them.
/// Hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn scan_package(path: &Path) -> Result<PackageScan> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !name.ends_with(".pkg.tar.zst") {
        bail!("{name}: only .pkg.tar.zst is supported (set PKGEXT='.pkg.tar.zst' in makepkg.conf)");
    }
    // Scan a private copy: the original lives in a user-writable directory and could change
    // between the header listing, the extraction and the installation. The hash of the copy
    // is checked again right before `pacman -U` (sandbox::install_verified).
    let private_dir = tempfile::tempdir().context("cannot create a temporary directory")?;
    let private = private_dir.path().join(&name);
    std::fs::copy(path, &private).with_context(|| format!("cannot copy {}", path.display()))?;
    let sha256 = sha256_file(&private)?;
    let file = File::open(&private)?;
    let decoder = zstd::stream::read::Decoder::new(file).context("not a zstd stream")?;
    let mut listing =
        list_archive(decoder).with_context(|| format!("cannot scan {}", path.display()))?;
    let canonical = list_canonical(&private)?;
    if canonical.pkgname != listing.pkgname || canonical.install_script != listing.install_script {
        listing
            .unsafe_paths
            .insert("metadane paczki czytane inaczej przez libarchive".into());
    }
    listing.unsafe_paths.extend(canonical.unsafe_paths);
    listing.capabilities.extend(canonical.capabilities);
    for (path, mode) in canonical.modes {
        *listing.modes.entry(path).or_default() |= mode;
    }
    let pkgname = listing
        .pkgname
        .clone()
        .context("package has no .PKGINFO pkgname")?;
    let mut fp = fingerprint_from(&listing);
    if fp.unsafe_paths.is_empty() {
        let (tree, paths) = extracted_tree(&private)?;
        let on_disk = |p: &str| tree.path().join(&p[1..]);
        fp.persistence = persistence_paths(&paths, &|p| read_link(&on_disk(p)));
        for p in &fp.persistence {
            let content = content_of(&on_disk(p)).with_context(|| format!("cannot read {p}"))?;
            fp.contents.insert(p.clone(), content);
        }
    }
    Ok(PackageScan {
        name: pkgname,
        sha256,
        fingerprint: fp,
    })
}

/// Extracts the package with bsdtar (no owners, no xattrs/ACLs/flags; bsdtar refuses `..`,
/// absolute names and writing through symlinks without `-P`) and lists installed paths.
fn extracted_tree(pkg: &Path) -> Result<(tempfile::TempDir, Vec<String>)> {
    let dir = tempfile::Builder::new()
        .prefix("poligraf-scan-")
        .tempdir()
        .context("cannot create a temporary directory")?;
    let out = std::process::Command::new("bsdtar")
        .args([
            "-x",
            "--no-same-owner",
            "--no-xattrs",
            "--no-acls",
            "--no-fflags",
            "-f",
        ])
        .arg(pkg)
        .arg("-C")
        .arg(dir.path())
        .output()
        .context("cannot run bsdtar (libarchive)")?;
    if !out.status.success() {
        bail!(
            "bsdtar refused to extract {}: {}",
            pkg.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let mut paths = Vec::new();
    walk(dir.path(), dir.path(), &mut paths)?;
    paths.retain(|p| !(p[1..].starts_with('.') && !p[1..].contains('/')));
    Ok((dir, paths))
}

fn read_link(path: &Path) -> Option<String> {
    let target = std::fs::read_link(path).ok()?;
    Some(target.to_string_lossy().into_owned())
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            walk(root, &path, out)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(format!("/{}", rel.to_string_lossy()));
        }
    }
    Ok(())
}

/// Fingerprint from an uncompressed tar stream (headers only, nothing is extracted).
#[cfg(test)]
pub fn scan_archive<R: Read>(reader: R) -> Result<PackageScan> {
    let listing = list_archive(reader)?;
    let name = listing
        .pkgname
        .clone()
        .context("package has no .PKGINFO pkgname")?;
    Ok(PackageScan {
        name,
        sha256: String::new(),
        fingerprint: fingerprint_from(&listing),
    })
}

/// Fingerprint of an installed package from the pacman database under `db_root`
/// (normally `/var/lib/pacman/local`), with file modes read from `fs_root` (normally `/`).
/// File capabilities are not read in the baseline (no xattr access without extra crates).
pub fn scan_installed(name: &str, db_root: &Path, fs_root: &Path) -> Result<Option<Fingerprint>> {
    scan_installed_with(name, db_root, fs_root, &has_file_capability)
}

/// Whether a file carries a `security.capability` xattr (does not follow symlinks).
pub fn has_file_capability(path: &Path) -> bool {
    matches!(xattr::get(path, "security.capability"), Ok(Some(_)))
}

/// [`scan_installed`] with an injectable capability check (tests cannot set the xattr
/// without CAP_SETFCAP).
pub fn scan_installed_with(
    name: &str,
    db_root: &Path,
    fs_root: &Path,
    has_cap: &dyn Fn(&Path) -> bool,
) -> Result<Option<Fingerprint>> {
    let Ok(entries) = std::fs::read_dir(db_root) else {
        return Ok(None);
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(desc) = std::fs::read_to_string(dir.join("desc")) else {
            continue;
        };
        if db_section(&desc, "%NAME%").first().map(String::as_str) != Some(name) {
            continue;
        }
        let mut fp = Fingerprint {
            version: db_section(&desc, "%VERSION%")
                .into_iter()
                .next()
                .unwrap_or_default(),
            install_script: std::fs::read_to_string(dir.join("install")).ok(),
            ..Fingerprint::default()
        };
        let files = std::fs::read_to_string(dir.join("files")).unwrap_or_default();
        let mut paths = Vec::new();
        for rel in db_section(&files, "%FILES%") {
            if rel.ends_with('/') {
                continue;
            }
            paths.push(format!("/{rel}"));
            let abs = format!("/{rel}");
            let on_disk = fs_root.join(&rel);
            let meta = std::fs::symlink_metadata(&on_disk);
            let mode = meta.as_ref().map(|m| m.permissions().mode()).unwrap_or(0);
            classify(&mut fp, &abs, mode);
            if meta.is_ok_and(|m| m.is_file()) && has_cap(&on_disk) {
                fp.capabilities.insert(abs);
            }
        }
        fp.persistence = persistence_paths(&paths, &|p| read_link(&fs_root.join(&p[1..])));
        let packaged = mtree_sha256(&dir.join("mtree"));
        for p in &fp.persistence {
            // The administrator may have edited the file (or it may be unreadable): what
            // counts is the content the package shipped.
            let disk = content_of(&fs_root.join(&p[1..]));
            let shipped = packaged.get(p).map(|h| format!("sha256:{h}"));
            let content = match (disk, shipped) {
                (Some(d), Some(s)) if d.starts_with("text:") || d.starts_with("sha256:") => {
                    Some(if same_content(&d, &s) { d } else { s })
                }
                (Some(d), _) => Some(d),
                (None, s) => s,
            };
            if let Some(c) = content {
                fp.contents.insert(p.clone(), c);
            }
        }
        return Ok(Some(fp));
    }
    Ok(None)
}

/// `/path` -> sha256 from the package's gzipped mtree in the local pacman database.
fn mtree_sha256(mtree: &Path) -> BTreeMap<String, String> {
    let Ok(out) = std::process::Command::new("gzip")
        .args(["-dc", "--"])
        .arg(mtree)
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return BTreeMap::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let path = unescape_mtree(words.next()?.strip_prefix('.')?);
            let sum = words.find_map(|w| w.strip_prefix("sha256digest="))?;
            Some((path, sum.to_string()))
        })
        .collect()
}

/// mtree writes unusual bytes as `\ooo` (three octal digits).
fn unescape_mtree(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let octal = (b[i] == b'\\')
            .then(|| s.get(i + 1..i + 4))
            .flatten()
            .and_then(|o| u8::from_str_radix(o, 8).ok());
        match octal {
            Some(byte) => {
                out.push(byte);
                i += 4;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Lines of a `%SECTION%` in a pacman database file.
fn db_section(text: &str, header: &str) -> Vec<String> {
    text.lines()
        .skip_while(|l| l.trim() != header)
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn add_file(b: &mut tar::Builder<Vec<u8>>, path: &str, mode: u32, data: &[u8]) {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_entry_type(tar::EntryType::Regular);
        h.set_cksum();
        b.append_data(&mut h, path, data).unwrap();
    }

    fn sample_package(with_caps: bool) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        add_file(
            &mut b,
            ".PKGINFO",
            0o644,
            b"pkgname = demo\npkgver = 1.0-1\n",
        );
        add_file(&mut b, ".INSTALL", 0o644, b"post_install() { echo hi; }\n");
        add_file(&mut b, ".MTREE", 0o644, b"x");
        add_file(&mut b, "usr/bin/demo", 0o4755, b"elf");
        add_file(&mut b, "usr/bin/demo-group", 0o2755, b"elf");
        add_file(
            &mut b,
            "usr/lib/systemd/system/demo.service",
            0o644,
            b"[Unit]",
        );
        add_file(&mut b, "etc/cron.daily/demo", 0o755, b"#!/bin/sh");
        add_file(&mut b, "usr/share/doc/demo/README", 0o644, b"doc");
        if with_caps {
            b.append_pax_extensions([(
                "SCHILY.xattr.security.capability",
                b"\x01\x00\x00\x02".as_slice(),
            )])
            .unwrap();
            add_file(&mut b, "usr/bin/demo-net", 0o755, b"elf");
        }
        b.into_inner().unwrap()
    }

    #[test]
    fn scans_tar_stream() {
        let scan = scan_archive(sample_package(true).as_slice()).unwrap();
        assert_eq!(scan.name, "demo");
        let fp = scan.fingerprint;
        assert_eq!(fp.version, "1.0-1");
        assert!(fp.install_script.unwrap().contains("post_install"));
        assert_eq!(
            fp.setuid.into_iter().collect::<Vec<_>>(),
            vec!["/usr/bin/demo"]
        );
        assert_eq!(
            fp.setgid.into_iter().collect::<Vec<_>>(),
            vec!["/usr/bin/demo-group"]
        );
        assert_eq!(
            fp.persistence.into_iter().collect::<Vec<_>>(),
            vec![
                "/etc/cron.daily/demo",
                "/usr/lib/systemd/system/demo.service"
            ]
        );
        assert_eq!(
            fp.capabilities.into_iter().collect::<Vec<_>>(),
            vec!["/usr/bin/demo-net"]
        );
    }

    #[test]
    fn scans_zstd_package_file() {
        let dir = std::env::temp_dir().join(format!("poligraf-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("demo-1.0-1-x86_64.pkg.tar.zst");
        std::fs::write(
            &path,
            zstd::encode_all(sample_package(false).as_slice(), 3).unwrap(),
        )
        .unwrap();
        let scan = scan_package(&path).unwrap();
        assert_eq!(scan.name, "demo");
        assert!(scan.fingerprint.capabilities.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(scan_package(&PathBuf::from("/x/demo.pkg.tar.xz")).is_err());
    }

    /// Paczka z surowymi nazwami wpisów (tak, jak mógłby ją zbudować złośliwy
    /// PKGBUILD nadpisujący funkcje makepkg). `link` = cel dowiązania symbolicznego.
    fn raw_package(entries: &[(&str, &[u8], Option<&str>)]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for (name, data, link) in entries {
            let mut h = tar::Header::new_ustar();
            h.set_mode(0o644);
            match link {
                Some(target) => {
                    h.set_entry_type(tar::EntryType::Symlink);
                    h.set_size(0);
                    h.as_old_mut().linkname[..target.len()].copy_from_slice(target.as_bytes());
                }
                None => {
                    h.set_entry_type(tar::EntryType::Regular);
                    h.set_size(data.len() as u64);
                }
            }
            h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            h.set_cksum();
            let body: &[u8] = if link.is_some() { &[] } else { data };
            b.append(&h, body).unwrap();
        }
        b.into_inner().unwrap()
    }

    fn scan_raw(entries: &[(&str, &[u8], Option<&str>)]) -> Fingerprint {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo-1-1-x86_64.pkg.tar.zst");
        std::fs::write(
            &path,
            zstd::encode_all(raw_package(entries).as_slice(), 3).unwrap(),
        )
        .unwrap();
        scan_package(&path).unwrap().fingerprint
    }

    const PKGINFO: &[u8] = b"pkgname = demo\npkgver = 1-1\n";

    #[test]
    fn unusual_entry_names_are_never_green() {
        let baseline = Fingerprint {
            version: "0-1".into(),
            ..Default::default()
        };
        for evil in [
            "etc//xdg/autostart/evil.desktop",
            "etc/./xdg/autostart/evil.desktop",
            "usr/share/libalpm//hooks/evil.hook",
            "usr/lib/../../etc/xdg/autostart/evil.desktop",
            "/etc/xdg/autostart/evil.desktop",
        ] {
            let fp = scan_raw(&[
                (".PKGINFO", PKGINFO, None),
                (evil, b"[Desktop Entry]\n", None),
            ]);
            let findings = crate::report::compare_package("demo", Some(&baseline), &fp);
            assert!(
                !findings.is_empty(),
                "{evil}: wynik ZIELONY dla podejrzanej nazwy wpisu"
            );
        }
    }

    #[test]
    fn writing_through_a_symlinked_directory_is_red() {
        let baseline = Fingerprint {
            version: "0-1".into(),
            ..Default::default()
        };
        let fp = scan_raw(&[
            (".PKGINFO", PKGINFO, None),
            ("usr/share/demo", b"", Some("/etc/xdg/autostart")),
            ("usr/share/demo/evil.desktop", b"[Desktop Entry]\n", None),
        ]);
        let findings = crate::report::compare_package("demo", Some(&baseline), &fp);
        assert!(
            !findings.is_empty(),
            "zapis przez dowiązanie do katalogu przeszedł jako ZIELONY"
        );
    }

    #[test]
    fn extended_persistence_paths() {
        for p in [
            "/usr/lib/tmpfiles.d/demo.conf",
            "/etc/tmpfiles.d/demo.conf",
            "/usr/lib/security/pam_demo.so",
            "/etc/sudoers",
            "/etc/sudoers.d/demo",
            "/usr/share/polkit-1/rules.d/50-demo.rules",
            "/etc/polkit-1/rules.d/50-demo.rules",
            "/usr/share/polkit-1/actions/org.demo.policy",
            "/usr/lib/modules-load.d/demo.conf",
            "/etc/modules-load.d/demo.conf",
            "/usr/lib/modprobe.d/demo.conf",
            "/etc/modprobe.d/demo.conf",
            "/usr/lib/systemd/system-generators/demo",
            "/etc/systemd/system-generators/demo",
            "/usr/lib/systemd/user-generators/demo",
            "/etc/systemd/user-generators/demo",
            "/etc/environment",
            "/etc/profile",
            "/etc/bash.bashrc",
        ] {
            assert!(
                persistence_category(p).is_some(),
                "{p} nie jest rozpoznane jako miejsce trwałości"
            );
        }
        for p in [
            "/etc/profile.bak",
            "/etc/environmentX",
            "/usr/lib/securityX/a",
            "/etc/sudoers2",
        ] {
            assert!(
                persistence_category(p).is_none(),
                "{p} fałszywie rozpoznane"
            );
        }
    }

    #[test]
    fn persistence_paths() {
        assert!(persistence_category("/etc/ld.so.preload").is_some());
        assert!(persistence_category("/etc/crontab").is_some());
        assert!(persistence_category("/etc/pam.d/sudo").is_some());
        assert!(persistence_category("/usr/share/libalpm/hooks/x.hook").is_some());
        assert!(persistence_category("/etc/ld.so.preloadX").is_none());
        assert!(persistence_category("/usr/bin/systemd").is_none());
        assert!(persistence_category("/usr/share/doc/x").is_none());
    }

    #[test]
    fn baseline_from_local_pacman_db() {
        let root = std::env::temp_dir().join(format!("poligraf-db-{}", std::process::id()));
        let db = root.join("db/demo-1.0-1");
        std::fs::create_dir_all(&db).unwrap();
        std::fs::create_dir_all(root.join("fs/usr/bin")).unwrap();
        std::fs::write(db.join("desc"), "%NAME%\ndemo\n\n%VERSION%\n1.0-1\n\n").unwrap();
        std::fs::write(
            db.join("files"),
            "%FILES%\nusr/\nusr/bin/\nusr/bin/demo\netc/profile.d/demo.sh\n\n",
        )
        .unwrap();
        std::fs::write(db.join("install"), "post_upgrade() { :; }\n").unwrap();
        let bin = root.join("fs/usr/bin/demo");
        std::fs::write(&bin, "x").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o4755)).unwrap();

        let fp = scan_installed("demo", &root.join("db"), &root.join("fs"))
            .unwrap()
            .unwrap();
        assert_eq!(fp.version, "1.0-1");
        assert!(fp.install_script.is_some());
        assert!(fp.setuid.contains("/usr/bin/demo"));
        assert!(fp.persistence.contains("/etc/profile.d/demo.sh"));
        assert!(
            scan_installed("other", &root.join("db"), &root.join("fs"))
                .unwrap()
                .is_none()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn installed_baseline_includes_file_capabilities() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("db/demo-1.0-1");
        std::fs::create_dir_all(&db).unwrap();
        std::fs::create_dir_all(root.path().join("fs/usr/bin")).unwrap();
        std::fs::write(db.join("desc"), "%NAME%\ndemo\n\n%VERSION%\n1.0-1\n\n").unwrap();
        std::fs::write(db.join("files"), "%FILES%\nusr/bin/ping\nusr/bin/true\n\n").unwrap();
        for f in ["ping", "true"] {
            std::fs::write(root.path().join("fs/usr/bin").join(f), "x").unwrap();
        }
        let caps = |p: &Path| p.ends_with("usr/bin/ping");
        let fp = scan_installed_with(
            "demo",
            &root.path().join("db"),
            &root.path().join("fs"),
            &caps,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            fp.capabilities.iter().collect::<Vec<_>>(),
            ["/usr/bin/ping"],
            "linia bazowa z lokalnej bazy bez capabilities"
        );
    }

    /// Prawdziwy odczyt xattr z systemu hosta (tylko odczyt; bez roota). Pomijany, gdy
    /// `newuidmap` nie ma capabilities na tej maszynie.
    #[test]
    fn reads_real_file_capabilities() {
        let path = Path::new("/usr/bin/newuidmap");
        let has = std::process::Command::new("getcap")
            .arg(path)
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("cap_"));
        if !has {
            eprintln!(
                "pomijam: {} bez capabilities albo brak getcap",
                path.display()
            );
            return;
        }
        assert!(has_file_capability(path));
        assert!(!has_file_capability(Path::new("/usr/bin/env")));
    }

    /// Jeden wpis ustar z dowolnymi bajtami w polu mode i opcjonalnym nagłówkiem pax przed nim.
    fn odd_entry(b: &mut tar::Builder<Vec<u8>>, name: &str, mode: &[u8; 8], data: &[u8]) {
        let mut h = tar::Header::new_ustar();
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(data.len() as u64);
        h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        h.as_old_mut().mode = *mode;
        h.set_cksum();
        b.append(&h, data).unwrap();
    }

    fn scan_bytes(tar: &[u8]) -> Result<PackageScan> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo-1-1-x86_64.pkg.tar.zst");
        std::fs::write(&path, zstd::encode_all(tar, 3).unwrap()).unwrap();
        scan_package(&path)
    }

    fn is_red(scan: &Result<PackageScan>) -> bool {
        let base = Fingerprint::default();
        match scan {
            Ok(s) => {
                !crate::report::compare_package("demo", Some(&base), &s.fingerprint).is_empty()
            }
            Err(_) => true,
        }
    }

    #[test]
    fn a_mode_only_libarchive_understands_is_not_green() {
        // libarchive (pacman) czyta cyfry do pierwszego obcego znaku: "004755x" to 04755.
        let mut b = tar::Builder::new(Vec::new());
        odd_entry(&mut b, ".PKGINFO", b"0000644\0", PKGINFO);
        odd_entry(&mut b, "usr/bin/demo", b"004755x\0", b"elf");
        let scan = scan_bytes(&b.into_inner().unwrap());
        assert!(
            is_red(&scan),
            "setuid ukryty w polu mode przeszedł jako ZIELONY"
        );
    }

    #[test]
    fn encoded_xattr_names_are_not_green() {
        // libarchive dekoduje %XX w kluczach LIBARCHIVE.xattr.*
        for key in [
            "LIBARCHIVE.xattr.security%2Ecapability",
            "LIBARCHIVE.xattr.security.capability",
            "SCHILY.xattr.security.capability",
        ] {
            let mut b = tar::Builder::new(Vec::new());
            add_file(&mut b, ".PKGINFO", 0o644, PKGINFO);
            b.append_pax_extensions([(key, b"AQAAAgAgAAAAAAAAAAAAAAAAAAA".as_slice())])
                .unwrap();
            add_file(&mut b, "usr/bin/demo", 0o755, b"elf");
            let scan = scan_bytes(&b.into_inner().unwrap());
            assert!(is_red(&scan), "{key}: ZIELONY");
        }
    }

    #[test]
    fn duplicated_metadata_is_not_green() {
        // pacman bierze .INSTALL do pre_install z pierwszego wpisu, a do bazy z ostatniego.
        let base = Fingerprint {
            install_script: Some("post_install() { :; }\n".into()),
            ..Default::default()
        };
        let mut b = tar::Builder::new(Vec::new());
        add_file(&mut b, ".PKGINFO", 0o644, PKGINFO);
        add_file(
            &mut b,
            ".INSTALL",
            0o644,
            b"pre_install() { touch /zle; }\n",
        );
        add_file(&mut b, ".INSTALL", 0o644, b"post_install() { :; }\n");
        let scan = scan_bytes(&b.into_inner().unwrap()).unwrap();
        let found = crate::report::compare_package("demo", Some(&base), &scan.fingerprint);
        assert!(
            !found.is_empty(),
            "podwójny .INSTALL przeszedł jako ZIELONY"
        );

        // Podwójne lub inaczej zapisane pkgname: pacman widzi inną paczkę niż poligraf.
        for text in [
            "pkgname = demo\npkgver = 1-1\npkgname = glibc\n",
            "pkgname=glibc\npkgname = demo\npkgver = 1-1\n",
        ] {
            let mut b = tar::Builder::new(Vec::new());
            add_file(&mut b, ".PKGINFO", 0o644, text.as_bytes());
            let scan = scan_bytes(&b.into_inner().unwrap());
            assert!(
                is_red(&scan),
                "podwójne pkgname przeszło jako ZIELONE: {text:?}"
            );
        }
    }

    #[test]
    fn more_places_that_run_code() {
        for p in [
            "/usr/lib/systemd/system-environment-generators/x",
            "/usr/lib/systemd/user-environment-generators/x",
            "/usr/lib/systemd/system-sleep/x",
            "/usr/lib/systemd/system-shutdown/x",
            "/usr/lib/systemd/system-preset/00-x.preset",
            "/etc/systemd/system.conf.d/x.conf",
            "/usr/lib/sysusers.d/x.conf",
            "/usr/lib/binfmt.d/x.conf",
            "/etc/sysctl.d/x.conf",
            "/usr/lib/sysctl.d/x.conf",
            "/usr/lib/environment.d/x.conf",
            "/usr/lib/NetworkManager/dispatcher.d/x",
            "/etc/NetworkManager/dispatcher.d/x",
            "/usr/lib/initcpio/hooks/x",
            "/usr/lib/initcpio/install/x",
            "/etc/mkinitcpio.conf.d/x.conf",
            "/usr/lib/kernel/install.d/x.install",
            "/etc/grub.d/99_x",
            "/boot/x.efi",
            "/usr/share/libalpm/scripts/x",
            "/etc/pacman.d/x",
            "/etc/pacman.conf",
            "/etc/makepkg.conf.d/x.conf",
            "/usr/share/dbus-1/services/x.service",
            "/usr/share/dbus-1/system.d/x.conf",
            "/etc/X11/xinit/xinitrc.d/50-x.sh",
            "/etc/xdg/plasma-workspace/env/x.sh",
            "/etc/skel/.bashrc",
            "/etc/zsh/zshenv",
            "/etc/fish/conf.d/x.fish",
            "/usr/share/fish/vendor_conf.d/x.fish",
            "/etc/ssh/sshd_config.d/x.conf",
            "/etc/ld.so.conf",
            "/etc/gitconfig",
            "/etc/anacrontab",
            "/var/spool/cron/root",
            "/usr/local/bin/ls",
            "/root/.bashrc",
            "/home/x/.bashrc",
            "/usr/lib/python3.14/site-packages/x.pth",
            "/usr/lib/python3.14/site-packages/sitecustomize.py",
            "/lib/systemd/system/x.service",
            "/usr/lib64/systemd/system/x.service",
        ] {
            assert!(
                persistence_category(p).is_some(),
                "{p} przeszłoby jako ZIELONE"
            );
        }
        for p in [
            "/usr/lib/python3.14/site-packages/demo/__init__.py",
            "/usr/share/bash-completion/completions/demo",
            "/usr/share/man/man1/demo.1.gz",
            "/usr/lib/demo/plugin.so",
            "/opt/demo/demo",
        ] {
            assert!(persistence_category(p).is_none(), "{p} fałszywy alarm");
        }
    }

    fn red_count(
        old: &[(&str, &[u8], Option<&str>)],
        new: &[(&str, &[u8], Option<&str>)],
    ) -> usize {
        crate::report::compare_package("demo", Some(&scan_raw(old)), &scan_raw(new)).len()
    }

    #[test]
    fn a_symlink_standing_in_for_a_persistence_directory_is_red() {
        let meta = (".PKGINFO", PKGINFO, None);
        let gen_file = ("usr/share/demo/gen", b"#!/bin/sh\n".as_slice(), None);
        for (link, target) in [
            ("etc/systemd/system-generators", "/usr/share/demo"),
            ("etc/systemd/system-generators", "../../usr/share/demo"),
        ] {
            let l = (link, b"".as_slice(), Some(target));
            assert!(
                red_count(&[meta], &[meta, l]) > 0,
                "{link} -> {target}: ZIELONY"
            );
            // Dowiązanie już zatwierdzone, a nowy plik trafia do wskazywanego katalogu.
            assert!(
                red_count(&[meta, l], &[meta, l, gen_file]) > 0,
                "nowy plik za dowiązaniem {link} -> {target}: ZIELONY"
            );
        }
    }

    #[test]
    fn changed_content_of_a_known_persistence_file_is_red() {
        let meta = (".PKGINFO", PKGINFO, None);
        let unit = "usr/lib/systemd/system/demo.service";
        let old = (
            unit,
            b"[Service]\nExecStart=/usr/bin/demo\n".as_slice(),
            None,
        );
        let new = (
            unit,
            b"[Service]\nExecStart=/bin/sh -c zlo\n".as_slice(),
            None,
        );
        assert_eq!(red_count(&[meta, old], &[meta, old]), 0);
        assert!(
            red_count(&[meta, old], &[meta, new]) > 0,
            "podmieniony ExecStart: ZIELONY"
        );
        // Moduły binarne zmieniają się w każdej wersji: sama zmiana ELF nie jest alarmem.
        let so = |b: &'static [u8]| ("usr/lib/security/pam_demo.so", b, None);
        assert_eq!(
            red_count(&[meta, so(b"\x7fELF1")], &[meta, so(b"\x7fELF2")]),
            0
        );
        // Dowiązanie przestawione na inny cel oraz plik, na który wskazuje dowiązanie.
        let link = |t| ("etc/xdg/autostart/d.desktop", b"".as_slice(), Some(t));
        assert!(red_count(&[meta, link("/usr/share/a")], &[meta, link("/usr/share/b")]) > 0);
        let a = |b: &'static [u8]| ("usr/share/a", b, None);
        assert!(
            red_count(
                &[meta, link("/usr/share/a"), a(b"Exec=x")],
                &[meta, link("/usr/share/a"), a(b"Exec=y")]
            ) > 0
        );
    }

    #[test]
    fn installed_baseline_knows_the_packaged_content() {
        // Użytkownik zmienił plik w /etc: liczy się treść z paczki (mtree), nie z dysku.
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("db/demo-1-1");
        std::fs::create_dir_all(&db).unwrap();
        std::fs::create_dir_all(root.path().join("fs/etc/profile.d")).unwrap();
        std::fs::write(db.join("desc"), "%NAME%\ndemo\n\n%VERSION%\n1-1\n\n").unwrap();
        std::fs::write(db.join("files"), "%FILES%\netc/profile.d/d.sh\n\n").unwrap();
        std::fs::write(
            root.path().join("fs/etc/profile.d/d.sh"),
            "zmiana lokalna\n",
        )
        .unwrap();
        let sum = |t: &str| {
            use sha2::Digest;
            format!("{:x}", sha2::Sha256::digest(t))
        };
        let mtree = format!(
            "#mtree\n/set type=file uid=0 gid=0 mode=644\n./etc/profile.d/d.sh time=1.0 size=9 sha256digest={}\n",
            sum("export A\n")
        );
        std::fs::write(root.path().join("m"), mtree).unwrap();
        let ok = std::process::Command::new("sh")
            .arg("-c")
            .arg("gzip -c \"$0\" >\"$1\"")
            .args([root.path().join("m"), db.join("mtree")])
            .status()
            .unwrap();
        assert!(ok.success());
        let base = scan_installed("demo", &root.path().join("db"), &root.path().join("fs"))
            .unwrap()
            .unwrap();
        let new = |t: &'static [u8]| {
            scan_raw(&[(".PKGINFO", PKGINFO, None), ("etc/profile.d/d.sh", t, None)])
        };
        let cmp = |fp: &Fingerprint| crate::report::compare_package("demo", Some(&base), fp).len();
        assert_eq!(
            cmp(&new(b"export A\n")),
            0,
            "fałszywy alarm po lokalnej zmianie"
        );
        assert!(cmp(&new(b"export B\n")) > 0, "zmiana treści: ZIELONY");
    }

    #[test]
    fn thousands_of_symlinks_are_scanned_quickly() {
        // breeze-icons: ~20 tys. dowiązań zawieszało skaner na minuty.
        let mut b = tar::Builder::new(Vec::new());
        for i in 0..20_000 {
            let mut h = tar::Header::new_ustar();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            h.set_mode(0o777);
            b.append_link(&mut h, format!("usr/share/icons/{i}.svg"), "x.svg")
                .unwrap();
        }
        let tar = b.into_inner().unwrap();
        let start = std::time::Instant::now();
        assert_eq!(list_archive(tar.as_slice()).unwrap().modes.len(), 20_000);
        let took = start.elapsed();
        assert!(took.as_secs() < 5, "skan 20 tys. dowiązań trwał {took:?}");
    }
}
