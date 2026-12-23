//! Testy integracyjne: uruchamiają binarkę na sztucznym systemie w katalogu
//! tymczasowym (`--root`), z atrapą `pacman` i prawdziwymi paczkami
//! `.pkg.tar.zst`. Prawdziwy `/etc` nigdy nie jest dotykany.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use intencje::base::pkgfile::build_test_package;
use tempfile::TempDir;

const BASE: &str = "\
#
# /etc/pacman.conf
#
[options]
HoldPkg     = pacman glibc
#Color
#ParallelDownloads = 5
CheckSpace

[core]
Include = /etc/pacman.d/mirrorlist

#[multilib]
#Include = /etc/pacman.d/mirrorlist
";

const USER: &str = "\
#
# /etc/pacman.conf
#
[options]
HoldPkg     = pacman glibc
Color
ParallelDownloads = 10
CheckSpace

[core]
Include = /etc/pacman.d/mirrorlist

[multilib]
Include = /etc/pacman.d/mirrorlist
";

const NEW: &str = "\
#
# /etc/pacman.conf (v2)
#
[options]
HoldPkg     = pacman glibc
#Color
#ParallelDownloads = 5
DownloadUser = alpm
CheckSpace

[core]
Include = /etc/pacman.d/mirrorlist

#[multilib]
#Include = /etc/pacman.d/mirrorlist
";

const MERGED: &str = "\
#
# /etc/pacman.conf (v2)
#
[options]
HoldPkg     = pacman glibc
Color
ParallelDownloads = 10
DownloadUser = alpm
CheckSpace

[core]
Include = /etc/pacman.d/mirrorlist

[multilib]
Include = /etc/pacman.d/mirrorlist
";

const FAKE_PACMAN: &str = r#"#!/bin/sh
case " $* " in
  *" -Qoq "*) echo testpkg ;;
  *" -Qi "*) printf 'Name            : testpkg\nArchitecture    : x86_64\n' ;;
  *" -Q "*) echo "testpkg 2.0-1" ;;
  *) exit 1 ;;
esac
"#;

struct Sys {
    dir: TempDir,
}

impl Sys {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let s = Sys { dir };
        for d in [
            "root/etc",
            "root/var/log",
            "root/var/cache/pacman/pkg",
            "bin",
        ] {
            fs::create_dir_all(s.dir.path().join(d)).unwrap();
        }
        let pacman = s.dir.path().join("bin/pacman");
        fs::write(&pacman, FAKE_PACMAN).unwrap();
        fs::set_permissions(&pacman, fs::Permissions::from_mode(0o755)).unwrap();
        s.write(
            "var/log/pacman.log",
            "[2026-12-01T10:00:00+0100] [ALPM] upgraded testpkg (1.0-1 -> 2.0-1)\n",
        );
        s
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root().join(rel)
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    fn exists(&self, rel: &str) -> bool {
        self.path(rel).exists()
    }

    /// Stara wersja pakietu (baza) w cache'u pacmana.
    fn cache_package(&self, files: &[(&str, &str)]) {
        build_test_package(
            &self.path("var/cache/pacman/pkg/testpkg-1.0-1-x86_64.pkg.tar.zst"),
            files,
        )
        .unwrap();
    }

    fn pacman_scenario(&self) {
        self.cache_package(&[("etc/pacman.conf", BASE)]);
        self.write("etc/pacman.conf", USER);
        self.write("etc/pacman.conf.pacnew", NEW);
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_intencje"));
        c.arg("--root").arg(self.root());
        c.arg("--pacman").arg(self.dir.path().join("bin/pacman"));
        for v in ["INTENCJE_ROOT", "INTENCJE_PACMAN", "INTENCJE_ARCHIVE_URL"] {
            c.env_remove(v);
        }
        c.args(args).stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut full = vec!["--offline"];
        full.extend_from_slice(args);
        self.cmd(&full).output().unwrap()
    }

    /// Migawka całego drzewa (ścieżka → zawartość) do porównań.
    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        walkdir::WalkDir::new(self.root())
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| (e.path().to_path_buf(), fs::read(e.path()).unwrap()))
            .collect()
    }
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn assert_ok(o: &Output) {
    assert!(
        o.status.success(),
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        o.status,
        stdout(o),
        String::from_utf8_lossy(&o.stderr)
    );
}

fn mode(p: &Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o7777
}

#[test]
fn merge_applies_disjoint_changes_and_records_intents() {
    let s = Sys::new();
    s.pacman_scenario();
    fs::set_permissions(s.path("etc/pacman.conf"), fs::Permissions::from_mode(0o640)).unwrap();

    let out = s.run(&["merge", "--non-interactive"]);
    assert_ok(&out);
    let text = stdout(&out);
    assert!(text.contains("baza: cache:"), "{text}");
    assert!(text.contains("options.Color – Twoja zmiana"), "{text}");

    assert_eq!(s.read("etc/pacman.conf"), MERGED);
    assert!(!s.exists("etc/pacman.conf.pacnew"));
    assert_eq!(
        mode(&s.path("etc/pacman.conf")),
        0o640,
        "uprawnienia zachowane"
    );

    // Baza na przyszłość i czytelne intencje.
    assert_eq!(s.read("var/lib/oksavi/base/etc/pacman.conf"), NEW);
    let intents = s.read("etc/oksavi/intents/etc/pacman.conf.toml");
    assert!(intents.contains("[[intent]]"));
    assert!(intents.contains("\"ParallelDownloads = 10\""), "{intents}");
    assert!(intents.contains("recorded = "));
    assert_eq!(
        mode(&s.path("etc/oksavi/intents/etc/pacman.conf.toml")),
        0o640 & 0o644
    );

    let list = stdout(&s.run(&["list"]));
    assert!(list.contains("/etc/pacman.conf"));
    assert!(
        list.contains("options.ParallelDownloads = ParallelDownloads = 10"),
        "{list}"
    );
    assert!(list.contains("multilib.Include"));

    // Ponowne uruchomienie nie ma nic do zrobienia.
    let again = s.run(&["merge", "--non-interactive"]);
    assert_ok(&again);
    assert!(stdout(&again).contains("brak plików .pacnew"));
}

#[test]
fn rollback_restores_previous_state() {
    let s = Sys::new();
    s.pacman_scenario();
    assert_ok(&s.run(&["merge", "--non-interactive"]));

    let listing = stdout(&s.run(&["rollback", "--list"]));
    assert!(listing.contains("merge /etc/pacman.conf"));

    let out = s.run(&["rollback"]);
    assert_ok(&out);
    assert_eq!(s.read("etc/pacman.conf"), USER);
    assert_eq!(s.read("etc/pacman.conf.pacnew"), NEW);
    assert!(!s.exists("etc/oksavi/intents/etc/pacman.conf.toml"));
    assert!(!s.exists("var/lib/oksavi/base/etc/pacman.conf"));

    // Nie ma już czego wycofać.
    assert!(!s.run(&["rollback"]).status.success());
}

#[test]
fn conflict_is_left_for_user_without_terminal() {
    let s = Sys::new();
    s.pacman_scenario();
    let new = NEW.replace("#ParallelDownloads = 5", "ParallelDownloads = 8");
    s.write("etc/pacman.conf.pacnew", &new);

    let out = s.run(&["merge", "--non-interactive"]);
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    assert!(stdout(&out).contains("konflikty: 1"));
    assert_eq!(s.read("etc/pacman.conf"), USER, "plik nietknięty");
    assert!(s.exists("etc/pacman.conf.pacnew"));

    let out = s.run(&["merge", "--strategy", "mine"]);
    assert_ok(&out);
    let merged = s.read("etc/pacman.conf");
    assert!(
        merged.contains("ParallelDownloads = 10\nDownloadUser = alpm"),
        "{merged}"
    );
    assert!(!merged.contains("= 8"));
}

#[test]
fn strategy_upstream_takes_new_value_and_drops_intent() {
    let s = Sys::new();
    s.pacman_scenario();
    s.write(
        "etc/pacman.conf.pacnew",
        &NEW.replace("#ParallelDownloads = 5", "ParallelDownloads = 8"),
    );
    assert_ok(&s.run(&["merge", "--strategy", "upstream"]));
    assert!(s.read("etc/pacman.conf").contains("ParallelDownloads = 8"));
    let intents = s.read("etc/oksavi/intents/etc/pacman.conf.toml");
    assert!(!intents.contains("ParallelDownloads"), "{intents}");
    assert!(intents.contains("Color"));
}

#[test]
fn hook_mode_never_fails_and_never_asks() {
    let s = Sys::new();
    s.pacman_scenario();
    s.write(
        "etc/pacman.conf.pacnew",
        &NEW.replace("#ParallelDownloads = 5", "ParallelDownloads = 8"),
    );
    let out = s.run(&["merge", "--hook"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("sudo intencje merge"));
    assert!(s.exists("etc/pacman.conf.pacnew"));

    let empty = Sys::new();
    let out = empty.run(&["merge", "--hook"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), "");
}

/// Hook pacmana bierze pliki z pacman.log (od ostatniej pozycji), a nie z /etc.
#[test]
fn hook_takes_pacnew_files_from_pacman_log() {
    let s = Sys::new();
    // Pierwszy przebieg: brak stanu – przeszukanie /etc, zapamiętanie pozycji w logu.
    assert_ok(&s.run(&["merge", "--hook"]));
    s.pacman_scenario();
    s.write("etc/stray.conf", "a = 1\n");
    s.write("etc/stray.conf.pacnew", "a = 2\n");
    assert_ok(&s.run(&["merge", "--hook"]));
    assert!(
        s.exists("etc/pacman.conf.pacnew"),
        "bez wpisu w pacman.log plik nie jest ruszany"
    );

    let log = s.path("var/log/pacman.log");
    let mut text = fs::read_to_string(&log).unwrap();
    text.push_str(
        "[2026-12-20T10:00:00+0100] [ALPM] warning: /etc/pacman.conf installed as /etc/pacman.conf.pacnew\n",
    );
    fs::write(&log, text).unwrap();
    let out = s.run(&["merge", "--hook"]);
    assert_ok(&out);
    assert!(!s.exists("etc/pacman.conf.pacnew"), "{}", stdout(&out));
    assert!(s.read("etc/pacman.conf").contains("DownloadUser = alpm"));
    assert!(
        s.exists("etc/stray.conf.pacnew"),
        "plik spoza logu nietknięty"
    );
    assert_eq!(s.read("etc/stray.conf"), "a = 1\n");
}

#[test]
fn dry_run_writes_nothing() {
    let s = Sys::new();
    s.pacman_scenario();
    let before = s.snapshot();
    let out = s.run(&["merge", "--dry-run", "--non-interactive"]);
    assert_ok(&out);
    let text = stdout(&out);
    assert!(text.contains("+DownloadUser = alpm"), "{text}");
    assert!(text.contains("(dry-run) nic nie zapisano"));
    assert_eq!(before, s.snapshot());
}

#[test]
fn second_update_uses_base_store_without_cache() {
    let s = Sys::new();
    s.pacman_scenario();
    assert_ok(&s.run(&["merge", "--non-interactive"]));

    // Cache wyczyszczony (paccache), przychodzi kolejna wersja.
    fs::remove_file(s.path("var/cache/pacman/pkg/testpkg-1.0-1-x86_64.pkg.tar.zst")).unwrap();
    let v3 = NEW
        .replace("(v2)", "(v3)")
        .replace("DownloadUser = alpm", "DownloadUser = alpm\nNoProgressBar");
    s.write("etc/pacman.conf.pacnew", &v3);

    let out = s.run(&["merge", "--non-interactive"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("baza: magazyn baz"),
        "{}",
        stdout(&out)
    );
    let merged = s.read("etc/pacman.conf");
    assert!(
        merged.contains("(v3)") && merged.contains("NoProgressBar") && merged.contains("Color\n"),
        "{merged}"
    );
}

#[test]
fn intents_replace_missing_base() {
    let s = Sys::new();
    s.pacman_scenario();
    assert_ok(&s.run(&["merge", "--non-interactive"]));
    fs::remove_file(s.path("var/cache/pacman/pkg/testpkg-1.0-1-x86_64.pkg.tar.zst")).unwrap();
    fs::remove_file(s.path("var/lib/oksavi/base/etc/pacman.conf")).unwrap();
    s.write("etc/pacman.conf.pacnew", &NEW.replace("(v2)", "(v3)"));

    let out = s.run(&["merge", "--non-interactive"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("zapisanych intencji zamiast bazy"),
        "{}",
        stdout(&out)
    );
    assert_eq!(s.read("etc/pacman.conf"), MERGED.replace("(v2)", "(v3)"));
}

#[test]
fn downloads_base_from_archive() {
    let s = Sys::new();
    s.write("etc/pacman.conf", USER);
    s.write("etc/pacman.conf.pacnew", NEW);
    let ala = s.dir.path().join("ala");
    fs::create_dir_all(ala.join("t/testpkg")).unwrap();
    build_test_package(
        &ala.join("t/testpkg/testpkg-1.0-1-x86_64.pkg.tar.zst"),
        &[("etc/pacman.conf", BASE)],
    )
    .unwrap();
    let url = format!("file://{}", ala.display());

    let out = s
        .cmd(&[
            "--archive-url",
            &url,
            "--no-verify",
            "merge",
            "--non-interactive",
        ])
        .output()
        .unwrap();
    assert_ok(&out);
    assert!(
        stdout(&out).contains("baza: Arch Linux Archive: testpkg-1.0-1"),
        "{}",
        stdout(&out)
    );
    assert_eq!(s.read("etc/pacman.conf"), MERGED);
    assert!(s.exists("var/cache/oksavi/pkg/testpkg-1.0-1-x86_64.pkg.tar.zst"));
}

#[test]
fn no_base_and_no_intents_leaves_file_alone() {
    let s = Sys::new();
    s.write("etc/pacman.conf", USER);
    s.write("etc/pacman.conf.pacnew", NEW);
    let out = s.run(&["merge", "--non-interactive"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stdout(&out).contains("nie udało się odtworzyć wersji bazowej"));
    assert_eq!(s.read("etc/pacman.conf"), USER);
}

#[test]
fn several_formats_in_one_run_including_diff3_fallback() {
    let s = Sys::new();
    let sshd_base = "#Port 22\n#PermitRootLogin prohibit-password\nUsePAM yes\n";
    let sshd_user = "Port 2222\n#PermitRootLogin prohibit-password\nUsePAM yes\n";
    let sshd_new = "#Port 22\n#PermitRootLogin prohibit-password\nUsePAM yes\nKbdInteractiveAuthentication no\n";
    let mk_base = "CFLAGS=\"-O2 -pipe\"\n#MAKEFLAGS=\"-j2\"\n";
    let mk_user = "CFLAGS=\"-O2 -pipe\"\nMAKEFLAGS=\"-j16\"\n";
    let mk_new = "CFLAGS=\"-O2 -pipe\n        -fno-plt\"\n#MAKEFLAGS=\"-j2\"\n";
    let hosts_base = "127.0.0.1 localhost\n::1 localhost\n";
    let hosts_user = "127.0.0.1 localhost\n::1 localhost\n10.0.0.2 nas\n";
    let hosts_new = "# Static table lookup for hostnames.\n127.0.0.1 localhost\n::1 localhost\n";
    s.cache_package(&[
        ("etc/ssh/sshd_config", sshd_base),
        ("etc/makepkg.conf", mk_base),
        ("etc/hosts", hosts_base),
    ]);
    for (p, u, n) in [
        ("etc/ssh/sshd_config", sshd_user, sshd_new),
        ("etc/makepkg.conf", mk_user, mk_new),
        ("etc/hosts", hosts_user, hosts_new),
    ] {
        s.write(p, u);
        s.write(&format!("{p}.pacnew"), n);
    }

    let out = s.run(&["merge", "--non-interactive"]);
    assert_ok(&out);
    let text = stdout(&out);
    assert!(
        text.contains("format: sshd")
            && text.contains("format: shell")
            && text.contains("format: text (diff3)"),
        "{text}"
    );
    assert_eq!(
        s.read("etc/ssh/sshd_config"),
        "Port 2222\n#PermitRootLogin prohibit-password\nUsePAM yes\nKbdInteractiveAuthentication no\n"
    );
    assert_eq!(
        s.read("etc/makepkg.conf"),
        "CFLAGS=\"-O2 -pipe\n        -fno-plt\"\nMAKEFLAGS=\"-j16\"\n"
    );
    assert_eq!(
        s.read("etc/hosts"),
        "# Static table lookup for hostnames.\n127.0.0.1 localhost\n::1 localhost\n10.0.0.2 nas\n"
    );
    assert!(s.exists("etc/oksavi/intents/etc/ssh/sshd_config.toml"));
    assert!(
        !s.exists("etc/oksavi/intents/etc/hosts.toml"),
        "brak intencji dla formatu tekstowego"
    );
}

#[test]
fn export_and_apply_on_a_fresh_machine() {
    let a = Sys::new();
    a.pacman_scenario();
    assert_ok(&a.run(&["merge", "--non-interactive"]));
    let bundle = a.dir.path().join("intencje-export.toml");
    assert_ok(&a.run(&["export", "-o", bundle.to_str().unwrap()]));
    let text = fs::read_to_string(&bundle).unwrap();
    assert!(
        text.contains("[[file]]") && text.contains("[[file.intent]]"),
        "{text}"
    );

    // Nowa maszyna: świeży plik domyślny.
    let b = Sys::new();
    b.write("etc/pacman.conf", NEW);
    let dry = b.run(&[
        "apply",
        "--dry-run",
        "--non-interactive",
        bundle.to_str().unwrap(),
    ]);
    assert_ok(&dry);
    assert!(stdout(&dry).contains("+Color"));
    assert_eq!(b.read("etc/pacman.conf"), NEW);

    assert_ok(&b.run(&["apply", "--non-interactive", bundle.to_str().unwrap()]));
    assert_eq!(b.read("etc/pacman.conf"), MERGED);
    assert!(b.exists("etc/oksavi/intents/etc/pacman.conf.toml"));
    // Ponowne nałożenie jest idempotentne.
    assert_ok(&b.run(&["apply", "--non-interactive", bundle.to_str().unwrap()]));
    assert_eq!(b.read("etc/pacman.conf"), MERGED);
}

#[test]
fn apply_rejects_paths_outside_etc() {
    let s = Sys::new();
    let bundle = s.dir.path().join("evil.toml");
    fs::write(
        &bundle,
        "version = 1\nexported = \"T\"\n[[file]]\npath = \"/etc/../root/.bashrc\"\nformat = \"shell\"\nupdated = \"T\"\n",
    )
    .unwrap();
    let out = s.run(&["apply", "--non-interactive", bundle.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).contains("odrzucono ścieżkę"));
}

#[test]
fn scan_and_hook_commands() {
    let s = Sys::new();
    s.pacman_scenario();
    s.write("etc/old.conf.pacsave", "x");
    let out = stdout(&s.run(&["scan"]));
    assert!(
        out.contains(
            "pacnew   /etc/pacman.conf.pacnew  [format: ini, pakiet: testpkg, intencje: 0]"
        ),
        "{out}"
    );
    assert!(out.contains("pacsave  /etc/old.conf.pacsave"));

    let hook = stdout(&s.run(&["hook"]));
    assert!(
        hook.contains("When = PostTransaction")
            && hook.contains("Exec = /usr/bin/intencje merge --hook")
    );
    assert_ok(&s.run(&["hook", "--install"]));
    assert_eq!(s.read("etc/pacman.d/hooks/90-oksavi-intencje.hook"), hook);
}

#[test]
fn refuses_to_modify_real_system_without_root() {
    if fs::metadata("/proc/self")
        .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
        .unwrap_or(0)
        == 0
    {
        return; // jako root ten test nie ma sensu (i nie chcemy dotykać /etc)
    }
    let out = Command::new(env!("CARGO_BIN_EXE_intencje"))
        .args(["--root", "/", "--offline", "merge", "--non-interactive"])
        .env_remove("INTENCJE_ROOT")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("uprawnień roota"));
}
