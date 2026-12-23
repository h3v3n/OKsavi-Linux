//! Testy integracyjne binarki `dubler` z atrapami narzędzi systemowych
//! (`btrfs`, `systemd-nspawn`, `systemctl`, `journalctl`, `machinectl`,
//! `systemd-analyze`, `stat`, `systemd-run`, `coredumpctl`) w PATH i katalogiem głównym w tempdir.
//! Nic nie dotyka prawdziwego `/`, `/etc` ani bazy pacmana.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const NSPAWN: &str = r#"#!/bin/sh
D=""; BOOT=0
while [ $# -gt 0 ]; do
  case "$1" in
    --directory=*) D="${1#--directory=}" ;;
    --boot) BOOT=1 ;;
    --setenv=XDG_RUNTIME_DIR=*) export XDG_RUNTIME_DIR="$D/xdg" ;;
    --setenv=*) export "${1#--setenv=}" ;;
    --) shift; break ;;
  esac
  shift
done
echo "nspawn $*" >> "$FAKE_ROOT/calls.log"
if [ "$BOOT" = 1 ]; then
  echo $$ > "$FAKE_ROOT/boot.pid"
  trap 'kill $SP 2>/dev/null; echo "Container stopped"; exit 0' TERM
  echo "Booting container"
  sleep 300 & SP=$!
  wait
  exit 0
fi
case "$1 $2" in
  "pacman -Sy")
    if [ -n "$FAKE_SLOW_SYNC" ]; then sleep 60 & wait; fi
    echo ":: Synchronizing package databases..."; exit 0 ;;
  "pacman -Qu")
    printf 'fakeapp 1-1 -> 2-1\nlinux 6.1-1 -> 6.2-1\n'; exit 0 ;;
  "pacman -Q")
    if [ -f "$D/.upgraded" ]; then printf 'fakeapp 2-1\nlinux 6.2-1\nbash 5-1\n'
    else printf 'fakeapp 1-1\nlinux 6.1-1\nbash 5-1\n'; fi
    exit 0 ;;
  "pacman -Su")
    touch "$D/.upgraded"; exit 0 ;;
esac
if [ "$1" = ldd ]; then exit 0; fi
# Aplikacje uruchamiamy naprawdę: prawdziwy wrapper sh + prawdziwy timeout.
export DUBLER_FAKE_SNAPSHOT="$D"
exec "$@"
"#;

const BTRFS: &str = r#"#!/bin/sh
echo "btrfs $*" >> "$FAKE_ROOT/calls.log"
case "$1 $2" in
  "subvolume snapshot")
    case "$4" in "$FAKE_ROOT"/*) ;; *) echo "odmowa: $4" >&2; exit 1 ;; esac
    mkdir -p "$4/usr/bin" "$4/etc" "$4/var/lib/pacman/local/fakeapp-1-1"
    touch "$4/usr/bin/pacman" "$4/usr/bin/fakeapp"
    printf '%%NAME%%\nfakeapp\n\n' > "$4/var/lib/pacman/local/fakeapp-1-1/desc"
    printf '%%FILES%%\nusr/bin/fakeapp\n\n' > "$4/var/lib/pacman/local/fakeapp-1-1/files"
    echo "Create a snapshot of '$3' in '$4'" ;;
  "subvolume delete")
    case "$3" in "$FAKE_ROOT"/*) rm -rf "$3" ;; *) echo "odmowa: $3" >&2; exit 1 ;; esac
    echo "Delete subvolume '$3'" ;;
  *) exit 1 ;;
esac
"#;

const SYSTEMCTL: &str = r#"#!/bin/sh
echo "systemctl $*" >> "$FAKE_ROOT/calls.log"
case "$*" in
  *is-system-running*) echo running ;;
  *--failed*)
    if [ -n "$FAKE_FAIL_UNIT" ] && ls "$FAKE_ROOT"/var/lib/dubler/snapshots/*/.upgraded >/dev/null 2>&1; then
      echo "broken.service loaded failed failed Broken"
    fi ;;
esac
exit 0
"#;

const JOURNALCTL: &str = r#"#!/bin/sh
echo "journalctl $*" >> "$FAKE_ROOT/calls.log"
case "$*" in
  *_SYSTEMD_USER_UNIT=init.scope*)
    echo '{"USER_UNIT":"app-sway-foot-123.scope"}'
    echo '{"USER_UNIT":"app-flatpak-org.x.Y-1.scope"}' ;;
esac
exit 0
"#;

const MACHINECTL: &str = r#"#!/bin/sh
echo "machinectl $*" >> "$FAKE_ROOT/calls.log"
case "$1" in
  poweroff|terminate) [ -f "$FAKE_ROOT/boot.pid" ] && kill -TERM "$(cat "$FAKE_ROOT/boot.pid")" 2>/dev/null ;;
esac
exit 0
"#;

const ANALYZE: &str = "#!/bin/sh\necho 'Startup finished in 1.234s (userspace)'\n";
const STAT: &str =
    "#!/bin/sh\necho \"stat $*\" >> \"$FAKE_ROOT/calls.log\"\necho \"${FAKE_FSTYPE:-btrfs}\"\n";
const FAKEAPP: &str = r#"#!/bin/sh
if [ -n "$FAKE_CRASH" ] && [ -f "$DUBLER_FAKE_SNAPSHOT/.upgraded" ]; then
  echo "fakeapp: fatal error: cannot load plugin" >&2
  kill -USR1 $$
fi
exec sleep 30
"#;

struct Env {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    bin: PathBuf,
}

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let bin = tmp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    for (name, body) in [
        ("systemd-nspawn", NSPAWN),
        ("btrfs", BTRFS),
        ("systemctl", SYSTEMCTL),
        ("journalctl", JOURNALCTL),
        ("machinectl", MACHINECTL),
        ("systemd-analyze", ANALYZE),
        ("stat", STAT),
        ("fakeapp", FAKEAPP),
        ("foot", "#!/bin/sh\nexec sleep 30\n"),
        // Transient scope: atrapa tylko uruchamia polecenie po `--`.
        (
            "systemd-run",
            "#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n",
        ),
        (
            "coredumpctl",
            "#!/bin/sh\necho 'No coredumps found.' >&2\nexit 1\n",
        ),
    ] {
        script(&bin.join(name), body);
    }
    for d in ["etc", "home/ala", "var/cache/pacman/pkg", "usr/bin"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    fs::write(root.join("usr/bin/foot"), "").unwrap();
    fs::write(
        root.join("etc/passwd"),
        "root:x:0:0::/root:/bin/bash\nala:x:1000:1000::/home/ala:/bin/bash\n",
    )
    .unwrap();
    fs::write(
        root.join("etc/pacman.conf"),
        "[options]\nHoldPkg = pacman glibc\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n",
    )
    .unwrap();
    fs::write(
        root.join("etc/dubler.toml"),
        "[timeouts]\napp = 1\nboot = 20\nshutdown = 10\n\n[apps]\nbackend = \"direct\"\n\n\
         [[apps.list]]\nname = \"fakeapp\"\ncommand = \"fakeapp --start\"\n",
    )
    .unwrap();
    Env {
        _tmp: tmp,
        root,
        bin,
    }
}

impl Env {
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_dubler"));
        c.arg("--root").arg(&self.root).args(args);
        c.env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .env("FAKE_ROOT", &self.root)
            .env_remove("FAKE_CRASH")
            .env_remove("FAKE_FAIL_UNIT")
            .env_remove("FAKE_FSTYPE")
            .env_remove("FAKE_SLOW_SYNC");
        c
    }

    fn run(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut c = self.cmd(args);
        for (k, v) in envs {
            c.env(k, v);
        }
        c.output().unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root.join("calls.log")).unwrap_or_default()
    }

    fn snapshots(&self) -> Vec<PathBuf> {
        fs::read_dir(self.root.join("var/lib/dubler/snapshots"))
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default()
    }

    fn reports(&self) -> Vec<PathBuf> {
        fs::read_dir(self.root.join("var/lib/dubler/reports"))
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default()
    }
}

fn text(o: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn run_green_end_to_end() {
    let e = env();
    let o = e.run(&["run"], &[]);
    let (out, err) = text(&o);
    assert_eq!(o.status.code(), Some(0), "stdout:\n{out}\nstderr:\n{err}");
    assert!(
        out.contains("2 paczki przetestowane: zero problemów, aktualizuj spokojnie."),
        "{out}"
    );
    assert!(out.contains("✔ fakeapp [direct] działa"), "{out}");
    assert!(out.contains("✔ foot [direct] działa"), "{out}");
    assert!(out.contains("po: running · 1.2 s"), "{out}");
    assert!(err.contains("Tworzę snapshot"), "{err}");
    assert!(
        e.snapshots().is_empty(),
        "snapshot powinien zostać usunięty"
    );
    assert_eq!(e.reports().len(), 1);

    let log = e.log();
    assert!(log.contains("stat -f -c %T"));
    assert!(log.contains("btrfs subvolume snapshot"));
    assert!(log.contains("nspawn pacman -Su --noconfirm"));
    assert!(log.contains("machinectl poweroff dubler-"));
    assert!(log.contains("btrfs subvolume delete"));
    assert!(!log.contains("flatpak"));
    // Kopia dostała nowy machine-id; prawdziwy /etc hosta nietknięty (wszystko w tempdir).
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&e.reports()[0]).unwrap()).unwrap();
    assert_eq!(json["verdict"], "green");
    assert_eq!(json["packages"].as_array().unwrap().len(), 2);
    assert_eq!(json["after"]["apps"][0]["outcome"], "alive");
}

#[test]
fn run_red_points_at_package() {
    let e = env();
    let o = e.run(&["run"], &[("FAKE_CRASH", "1"), ("FAKE_FAIL_UNIT", "1")]);
    let (out, err) = text(&o);
    assert_eq!(o.status.code(), Some(2), "stdout:\n{out}\nstderr:\n{err}");
    for want in [
        "REGRESJE",
        "Wykryto 2 regresje po aktualizacji 2 paczek",
        "✘ [jednostka] broken.service",
        "✘ [aplikacja] fakeapp: crash: SIGUSR1 — fakeapp: fatal error: cannot load plugin",
        "podejrzane: fakeapp 1-1 → 2-1",
        "dubler hold fakeapp --days 7",
    ] {
        assert!(out.contains(want), "brak {want:?} w:\n{out}");
    }
    assert!(e.snapshots().is_empty());
}

#[test]
fn auto_hold_holds_the_single_suspect_after_a_red_run() {
    let e = env();
    let o = e.run(
        &["run", "--auto-hold=3"],
        &[("FAKE_CRASH", "1"), ("FAKE_FAIL_UNIT", "1")],
    );
    let (out, err) = text(&o);
    assert_eq!(o.status.code(), Some(2), "stdout:\n{out}\nstderr:\n{err}");
    assert!(
        out.contains("Automatycznie wstrzymano fakeapp"),
        "stdout:\n{out}\nstderr:\n{err}"
    );
    let ignore = fs::read_to_string(e.root.join("etc/pacman.d/dubler-ignore.conf")).unwrap();
    assert!(ignore.contains("IgnorePkg = fakeapp"), "{ignore}");
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&e.reports()[0]).unwrap()).unwrap();
    assert!(
        json["notes"].as_array().unwrap().iter().any(|n| n
            .as_str()
            .unwrap()
            .contains("automatycznie wstrzymano fakeapp")),
        "{json}"
    );
}

#[test]
fn auto_hold_does_nothing_on_green() {
    let e = env();
    let o = e.run(&["run", "--auto-hold"], &[]);
    assert_eq!(o.status.code(), Some(0), "{:?}", text(&o));
    assert!(!e.root.join("etc/pacman.d/dubler-ignore.conf").exists());
}

#[test]
fn refuses_non_btrfs_root() {
    let e = env();
    let o = e.run(&["run"], &[("FAKE_FSTYPE", "ext2/ext3")]);
    let (out, _) = text(&o);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        out.contains("nie leży na Btrfs (wykryto: ext2/ext3)"),
        "{out}"
    );
    assert!(!e.log().contains("btrfs"));
    assert!(e.snapshots().is_empty());
}

#[test]
fn ctrl_c_cleans_up_snapshot() {
    let e = env();
    let child = e
        .cmd(&["run", "--no-apps"])
        .env("FAKE_SLOW_SYNC", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !e.log().contains("pacman -Sy") {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "pacman -Sy nie wystartował"
        );
        thread::sleep(Duration::from_millis(20));
    }
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(child.id()).unwrap()),
        nix::sys::signal::Signal::SIGINT,
    )
    .unwrap();
    let o = child.wait_with_output().unwrap();
    let (out, err) = text(&o);
    assert_eq!(o.status.code(), Some(130), "stdout:\n{out}\nstderr:\n{err}");
    assert!(out.contains("PRZERWANY"), "{out}");
    assert!(start.elapsed() < Duration::from_secs(30));
    assert!(
        e.snapshots().is_empty(),
        "snapshot powinien zniknąć po Ctrl+C"
    );
    assert!(e.log().contains("btrfs subvolume delete"));
}

#[test]
fn holds_lifecycle() {
    let e = env();
    let o = e.run(&["hold", "linux", "--days", "3"], &[]);
    let (out, err) = text(&o);
    assert!(o.status.success(), "{err}");
    assert!(out.contains("Wstrzymano linux do"), "{out}");
    assert!(
        err.contains("Include = /etc/pacman.d/dubler-ignore.conf"),
        "{err}"
    );
    let file = e.root.join("etc/pacman.d/dubler-ignore.conf");
    let content = fs::read_to_string(&file).unwrap();
    assert!(content.contains("IgnorePkg = linux"));
    assert!(content.contains("# dubler-hold linux "));

    // Po dodaniu Include ostrzeżenie znika.
    fs::write(
        e.root.join("etc/pacman.conf"),
        "[options]\nInclude = /etc/pacman.d/dubler-ignore.conf\n[core]\nInclude = /etc/pacman.d/mirrorlist\n",
    )
    .unwrap();
    let (out, _) = text(&e.run(&["status"], &[]));
    assert!(out.contains("linux do"), "{out}");
    assert!(!out.contains("uwaga"), "{out}");

    fs::write(
        &file,
        format!("{content}\n# dubler-hold mesa 2020-01-01T00:00:00+00:00\nIgnorePkg = mesa\n"),
    )
    .unwrap();
    let (out, _) = text(&e.run(&["prune-holds"], &[]));
    assert!(out.contains("Wygasło: mesa"), "{out}");
    let (out, _) = text(&e.run(&["prune-holds"], &[]));
    assert!(out.contains("Brak wygasłych"), "{out}");

    assert!(e.run(&["unhold", "linux"], &[]).status.success());
    assert!(!fs::read_to_string(&file).unwrap().contains("linux"));
    assert_eq!(e.run(&["unhold", "linux"], &[]).status.code(), Some(1));
    assert_eq!(e.run(&["hold", "../x"], &[]).status.code(), Some(1));
}

#[test]
fn report_and_status_after_run() {
    let e = env();
    assert_eq!(e.run(&["report"], &[]).status.code(), Some(1));
    assert!(e.run(&["run", "--no-apps"], &[]).status.success());
    let (out, _) = text(&e.run(&["report"], &[]));
    assert!(out.contains("ZIELONE ŚWIATŁO"), "{out}");
    assert!(out.contains("Aplikacje: nie testowano"), "{out}");
    let (json, _) = text(&e.run(&["report", "--json"], &[]));
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["verdict"], "green");
    let id = v["id"].as_str().unwrap().to_string();
    assert!(e.run(&["report", &id], &[]).status.success());
    assert_eq!(
        e.run(&["report", "../../etc/passwd"], &[]).status.code(),
        Some(1)
    );
    let (out, _) = text(&e.run(&["status"], &[]));
    assert!(out.contains(&format!("Ostatni test: {id}")), "{out}");
    assert!(out.contains("Test w toku: nie"), "{out}");
    assert!(out.contains("Snapshoty: brak"), "{out}");
}

#[test]
fn apps_lists_config_and_detected() {
    let e = env();
    let o = e.run(&["apps"], &[]);
    let (out, err) = text(&o);
    assert!(o.status.success(), "{err}");
    assert!(out.contains("Użytkownik w kontenerze: ala"), "{out}");
    assert!(out.contains("fakeapp"), "{out}");
    assert!(out.contains("konfiguracja"), "{out}");
    assert!(out.contains("wykryta, 1× w 30 dni"), "{out}");
    assert!(!out.contains("org.x.Y"), "{out}");
}

#[test]
fn clean_removes_orphans() {
    let e = env();
    let (out, _) = text(&e.run(&["clean"], &[]));
    assert!(out.contains("Nic do sprzątania"), "{out}");
    let orphan = e.root.join("var/lib/dubler/snapshots/20261219-010000");
    fs::create_dir_all(orphan.join("usr")).unwrap();
    let o = e.run(&["clean"], &[]);
    let (out, _) = text(&o);
    assert!(o.status.success(), "{out}");
    assert!(out.contains("Usunięto"), "{out}");
    assert!(!orphan.exists());
    assert!(
        e.log()
            .contains("machinectl terminate dubler-20261219-010000")
    );
}

#[test]
fn real_root_requires_root_privileges() {
    if fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0) == 0 {
        return; // jako root ten test mógłby dotknąć /etc — pomijamy
    }
    let o = Command::new(env!("CARGO_BIN_EXE_dubler"))
        .args(["hold", "linux"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("wymaga uprawnień roota"));
}
