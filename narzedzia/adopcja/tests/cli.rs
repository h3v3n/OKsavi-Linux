//! Testy integracyjne binarki na sztucznym systemie w katalogu tymczasowym
//! (`--root`). Prawdziwe `/usr` i `/var/lib/pacman` nie są dotykane:
//! pacman jest albo atrapą, albo (gdy dostępny `fakeroot`) prawdziwym
//! pacmanem z `--root`/`--dbpath`/`--config` wskazującymi na katalog tymczasowy.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use adopcja::pkg;
use tempfile::TempDir;

struct Sys {
    dir: TempDir,
}

const FAKE_PACMAN: &str =
    "#!/bin/sh\necho \"$@\" >> \"$(dirname \"$0\")/pacman.log\"\nexit ${FAKE_PACMAN_EXIT:-0}\n";

impl Sys {
    fn new() -> Self {
        let s = Sys {
            dir: tempfile::tempdir().unwrap(),
        };
        for d in [
            "root/usr/local/bin",
            "root/usr/lib",
            "root/opt",
            "root/var/lib/pacman/local",
            "bin",
            "work",
        ] {
            fs::create_dir_all(s.dir.path().join(d)).unwrap();
        }
        s.write_exec("bin/pacman", FAKE_PACMAN);
        s.fake_pkg(
            "filesystem",
            &["usr/", "usr/lib/", "usr/local/", "usr/local/bin/", "opt/"],
        );
        s.fake_pkg("owner", &["usr/local/bin/owned"]);
        s
    }

    fn write_exec(&self, rel: &str, content: &str) {
        let p = self.dir.path().join(rel);
        fs::write(&p, content).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn fake_pkg(&self, name: &str, files: &[&str]) {
        let d = self.root().join(format!("var/lib/pacman/local/{name}-1-1"));
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("desc"),
            format!("%NAME%\n{name}\n\n%VERSION%\n1-1\n\n"),
        )
        .unwrap();
        fs::write(
            d.join("files"),
            format!("%FILES%\n{}\n\n", files.join("\n")),
        )
        .unwrap();
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_adopcja"));
        c.arg("--root")
            .arg(self.root())
            .arg("--pacman")
            .arg(self.dir.path().join("bin/pacman"));
        for v in [
            "ADOPCJA_ROOT",
            "ADOPCJA_CONFIG",
            "ADOPCJA_PACMAN",
            "FAKE_PACMAN_EXIT",
        ] {
            c.env_remove(v);
        }
        c.current_dir(self.dir.path().join("work"))
            .args(args)
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    /// `adopcja run -- sh -c <skrypt>`; w skrypcie `$R` to katalog główny.
    fn install(&self, extra: &[&str], script: &str) -> Output {
        let mut args = vec!["run"];
        args.extend_from_slice(extra);
        args.extend(["--", "sh", "-c", script]);
        let mut c = self.cmd(&args);
        c.env("R", self.root());
        c.output().unwrap()
    }

    fn pacman_log(&self) -> String {
        fs::read_to_string(self.dir.path().join("bin/pacman.log")).unwrap_or_default()
    }

    fn state(&self, name: &str) -> serde_json::Value {
        let p = self.root().join("var/lib/adopcja").join(name);
        serde_json::from_str(&fs::read_to_string(p).unwrap_or_else(|_| "null".into())).unwrap()
    }
}

fn out(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn assert_ok(o: &Output) {
    assert!(o.status.success(), "status {:?}\n{}", o.status, out(o));
}

const MAKE_INSTALL: &str = r#"
set -e
install -Dm755 /dev/null "$R/usr/local/bin/foo"
echo 'echo foo' > "$R/usr/local/bin/foo"
install -Dm644 /dev/null "$R/usr/local/share/foo/data.txt"
mkdir -p "$R/usr/local/lib"
echo lib > "$R/usr/local/lib/libfoo.so.1"
ln -s libfoo.so.1 "$R/usr/local/lib/libfoo.so"
echo x > "$R/usr/local/bin/owned"
echo t > "$R/usr/local/bin/foo.tmp"
mkdir -p "$R/home/u" && echo h > "$R/home/u/outside"
"#;

const EXPECTED: [&str; 4] = [
    "/usr/local/bin/foo",
    "/usr/local/lib/libfoo.so",
    "/usr/local/lib/libfoo.so.1",
    "/usr/local/share/foo/data.txt",
];

fn files_of(v: &serde_json::Value) -> Vec<String> {
    v["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn run_tracks_install_and_adopts() {
    let s = Sys::new();
    let o = s.install(
        &["--yes", "--name", "foo", "--version", "1.2"],
        MAKE_INSTALL,
    );
    assert_ok(&o);
    assert!(out(&o).contains("wykryto 4 plików"), "{}", out(&o));

    let pkg_path = s
        .root()
        .join("var/lib/adopcja/packages/foo-1.2-1-x86_64.pkg.tar.zst");
    assert!(pkg_path.is_file(), "{}", out(&o));
    let log = s.pacman_log();
    assert!(
        log.contains(&format!("-U --dbonly --noconfirm {}", pkg_path.display())),
        "{log}"
    );
    assert!(log.contains(&format!("--root {}", s.root().display())));

    let adopted = s.state("adopted.json");
    assert_eq!(adopted[0]["name"], "foo");
    assert_eq!(adopted[0]["version"], "1.2-1");
    assert_eq!(files_of(&adopted[0]), EXPECTED);
    assert!(
        s.state("pending.json")["candidates"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let entries = pkg::read_package(&pkg_path).unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(&names[..2], [".PKGINFO", ".MTREE"]);
    assert!(
        names.contains(&"usr/local/share/foo/data.txt") && names.contains(&"usr/local/share/foo/")
    );
    assert!(
        !names
            .iter()
            .any(|n| n.contains("owned") || n.contains(".tmp") || n.contains("home"))
    );
    let info = String::from_utf8(entries[0].data.clone()).unwrap();
    assert!(info.contains("pkgname = foo\n") && info.contains("pkgver = 1.2-1\n"));
    assert!(
        info.contains("pkgdesc = Zaadoptowane przez adopcja z `sh -c"),
        "{info}"
    );
    let mtree = pkg::gunzip(&entries[1].data).unwrap();
    assert!(
        mtree.contains("./usr/local/lib/libfoo.so time=")
            && mtree.contains("type=link link=libfoo.so.1")
    );

    // Atrapa pacmana nie zmienia bazy: wpis dodajemy sami.
    s.fake_pkg("foo", &["usr/local/bin/foo"]);
    let list = out(&s.run(&["list"]));
    assert!(
        list.contains("Brak kandydatów") && list.contains("foo 1.2-1  plików: 4"),
        "{list}"
    );
}

#[test]
fn pending_flow_list_inspect_ignore_adopt() {
    let s = Sys::new();
    assert_ok(&s.install(&["--no-adopt"], "echo a > \"$R/opt/a\""));
    assert_ok(&s.install(
        &["--no-adopt"],
        "mkdir -p \"$R/opt/tool/bin\" && echo b > \"$R/opt/tool/bin/tool\"",
    ));
    assert!(s.pacman_log().is_empty(), "bez adopcji");

    let list = out(&s.run(&["list"]));
    assert!(
        list.contains("#1") && list.contains("#2") && list.contains("/opt/tool/bin/tool"),
        "{list}"
    );
    assert!(list.contains("z: `sh -c"), "{list}");
    let inspect = out(&s.run(&["inspect", "2"]));
    assert!(
        inspect.contains("Kandydat #2") && inspect.contains("/opt/tool/bin/tool"),
        "{inspect}"
    );
    assert!(
        inspect.contains("paczka:    adopcja-work"),
        "nazwa z katalogu roboczego: {inspect}"
    );

    assert_ok(&s.run(&["ignore", "1"]));
    assert!(!s.run(&["inspect", "1"]).status.success());
    assert_ok(&s.run(&["adopt", "2"]));
    assert!(
        s.root()
            .join("var/lib/adopcja/packages")
            .read_dir()
            .unwrap()
            .next()
            .is_some()
    );
    assert_eq!(s.state("adopted.json")[0]["name"], "adopcja-work");
    assert!(
        s.state("pending.json")["candidates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn name_and_version_guessed_from_cwd() {
    let s = Sys::new();
    let src = s.dir.path().join("src/MyTool-3.1");
    fs::create_dir_all(&src).unwrap();
    let mut c = s.cmd(&[
        "run",
        "--yes",
        "--",
        "sh",
        "-c",
        "echo t > \"$R/usr/local/bin/mytool\"",
    ]);
    c.current_dir(&src).env("R", s.root());
    assert_ok(&c.output().unwrap());
    let a = s.state("adopted.json");
    assert_eq!(
        (a[0]["name"].as_str(), a[0]["version"].as_str()),
        (Some("adopcja-mytool"), Some("3.1-1"))
    );
}

#[test]
fn refuses_existing_name_and_keeps_candidate_on_pacman_error() {
    let s = Sys::new();
    s.fake_pkg("adopcja-taken", &[]);
    assert_ok(&s.install(&["--no-adopt"], "echo a > \"$R/opt/a\""));
    let o = s.run(&["adopt", "1", "--name", "adopcja-taken"]);
    assert!(
        !o.status.success() && out(&o).contains("już jest w bazie pacmana"),
        "{}",
        out(&o)
    );
    let o = s.run(&["adopt", "1", "--name", "Zła Nazwa"]);
    assert!(!o.status.success() && out(&o).contains("niedozwolony znak"));

    let mut c = s.cmd(&["adopt", "1"]);
    c.env("FAKE_PACMAN_EXIT", "1");
    let o = c.output().unwrap();
    assert!(
        !o.status.success() && out(&o).contains("pacman -U --dbonly zakończył się błędem"),
        "{}",
        out(&o)
    );
    assert_eq!(
        s.state("pending.json")["candidates"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "kandydat zostaje"
    );
    assert!(s.state("adopted.json").is_null());
}

#[test]
fn failing_command_is_not_adopted_and_exit_code_is_kept() {
    let s = Sys::new();
    let o = s.install(&["--yes"], "echo a > \"$R/opt/half\"; exit 3");
    assert_eq!(o.status.code(), Some(3));
    assert!(out(&o).contains("zakończyło się błędem"));
    assert!(s.pacman_log().is_empty());
    assert_eq!(
        s.state("pending.json")["candidates"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn nothing_new_and_preexisting_files_are_ignored() {
    let s = Sys::new();
    fs::write(s.root().join("opt/old"), "x").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    let o = s.install(&["--yes"], "true");
    assert_ok(&o);
    assert!(out(&o).contains("nie wykryto nowych plików"));
    assert!(s.state("pending.json").is_null());
}

#[test]
fn custom_config_paths_and_excludes() {
    let s = Sys::new();
    fs::create_dir_all(s.root().join("srv/app")).unwrap();
    let cfg = s.dir.path().join("adopcja.toml");
    fs::write(
        &cfg,
        "watch = [\"/srv\"]\nexclude = [\"**/*.log\"]\npackage_prefix = \"local-\"\n",
    )
    .unwrap();
    let mut c = s.cmd(&[
        "--config",
        cfg.to_str().unwrap(),
        "run",
        "--no-adopt",
        "--",
        "sh",
        "-c",
        "echo a > \"$R/srv/app/bin\"; echo l > \"$R/srv/app/x.log\"; echo o > \"$R/opt/ignored\"",
    ]);
    c.env("R", s.root());
    assert_ok(&c.output().unwrap());
    let p = s.state("pending.json");
    assert_eq!(files_of(&p["candidates"][0]), vec!["/srv/app/bin"]);
    let mut c = s.cmd(&["--config", cfg.to_str().unwrap(), "inspect", "1"]);
    c.env("R", s.root());
    assert!(out(&c.output().unwrap()).contains("paczka:    local-work"));
}

fn have(tool: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {tool}")])
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// System z prawdziwym pacmanem (fakeroot, baza w katalogu tymczasowym)
/// i zaadoptowaną paczką `adopcja-demo 0.9-1`. `None`, gdy brak narzędzi.
fn real_pacman_sys() -> Option<Sys> {
    if !(have("pacman") && have("fakeroot") && have("bsdtar")) {
        return None;
    }
    let s = Sys::new();
    // Prawdziwy pacman nie zna atrap z Sys::new – zaczynamy od pustej bazy.
    fs::remove_dir_all(s.root().join("var/lib/pacman/local")).unwrap();
    fs::create_dir_all(s.root().join("var/lib/pacman/local")).unwrap();
    let t = s.dir.path();
    fs::write(
        t.join("pacman.conf"),
        "[options]\nArchitecture = auto\nSigLevel = Never\nLocalFileSigLevel = Never\n",
    )
    .unwrap();
    for d in ["hooks", "cache", "gnupg"] {
        fs::create_dir_all(t.join(d)).unwrap();
    }
    let wrapper = format!(
        "#!/bin/sh\nexec fakeroot -- pacman --config {t}/pacman.conf --logfile {t}/real.log --cachedir {t}/cache \
         --hookdir {t}/hooks --gpgdir {t}/gnupg \"$@\"\n",
        t = t.display()
    );
    s.write_exec("bin/pacman", &wrapper);

    // Bez pliku `owned` – w pustej bazie nie należy on do żadnej paczki.
    let script = MAKE_INSTALL.replace("echo x > \"$R/usr/local/bin/owned\"\n", "");
    fs::write(s.root().join("usr/local/bin/other"), "x").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    let o = s.install(
        &["--yes", "--name", "adopcja-demo", "--version", "0.9"],
        &script,
    );
    assert_ok(&o);
    Some(s)
}

/// Zapytanie (bez zmian w bazie) prawdziwego pacmana o system z [`real_pacman_sys`].
fn real_pac(s: &Sys, args: &[&str]) -> Output {
    Command::new("pacman")
        .args([
            "--config",
            &s.dir.path().join("pacman.conf").to_string_lossy(),
        ])
        .arg("--root")
        .arg(s.root())
        .arg("--dbpath")
        .arg(s.root().join("var/lib/pacman"))
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .unwrap()
}

/// `adopcja resolve`: paczka-duch znika z bazy prawdziwego pacmana, pliki zostają.
#[test]
fn real_pacman_resolve_drops_db_entry_keeps_files() {
    let Some(s) = real_pacman_sys() else {
        eprintln!("pomijam: brak pacman/fakeroot/bsdtar");
        return;
    };
    let root = s.root().display().to_string();
    assert!(real_pac(&s, &["-Q", "adopcja-demo"]).status.success());

    let o = s.run(&["resolve", "adopcja-demo"]);
    assert_ok(&o);

    let q = real_pac(&s, &["-Q", "adopcja-demo"]);
    assert!(!q.status.success(), "paczka nadal w bazie: {}", out(&q));
    for f in EXPECTED {
        assert!(
            fs::symlink_metadata(s.root().join(&f[1..])).is_ok(),
            "{f} powinien zostać na dysku"
        );
        let qo = real_pac(&s, &["-Qo", &format!("{root}{f}")]);
        assert!(
            !qo.status.success() && out(&qo).contains("No package owns"),
            "{f}: {}",
            out(&qo)
        );
    }
    let adopted = s.state("adopted.json");
    assert!(
        adopted.as_array().is_some_and(|a| a.is_empty()),
        "zapis o adopcji usunięty: {adopted}"
    );
}

/// Paczki spoza adopted.json (np. zwykłe z repozytorium) są nietykalne.
#[test]
fn resolve_refuses_packages_it_did_not_adopt() {
    let s = Sys::new();
    let o = s.run(&["resolve", "owner"]);
    assert!(!o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("nie jest paczką zaadoptowaną"),
        "{}",
        out(&o)
    );
    assert!(s.pacman_log().is_empty(), "pacman nie może zostać wywołany");
}

/// Pełny cykl na prawdziwym pacmanie (przez fakeroot, wszystko w katalogu
/// tymczasowym): rejestracja, `-Qi`, `-Ql`, `-Qo`, `-Qkk` (zgodność .MTREE
/// z dyskiem), a na koniec `pacman -R` usuwa zaadoptowane pliki.
#[test]
fn real_pacman_registers_verifies_and_removes() {
    let Some(s) = real_pacman_sys() else {
        eprintln!("pomijam: brak pacman/fakeroot/bsdtar");
        return;
    };
    let t = s.dir.path();
    let pkg_path = s
        .root()
        .join("var/lib/adopcja/packages/adopcja-demo-0.9-1-x86_64.pkg.tar.zst");

    let pac = |args: &[&str]| real_pac(&s, args);
    let qip = Command::new("pacman")
        .args(["-Qip"])
        .arg(&pkg_path)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(
        out(&qip).contains("Name            : adopcja-demo"),
        "{}",
        out(&qip)
    );
    assert!(out(&qip).contains("Version         : 0.9-1"));

    let mtree = t.join("mtree.gz");
    let x = Command::new("bsdtar")
        .arg("-xOf")
        .arg(&pkg_path)
        .arg(".MTREE")
        .output()
        .unwrap();
    fs::write(&mtree, x.stdout).unwrap();
    let listed = Command::new("bsdtar")
        .arg("-tf")
        .arg(&mtree)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("./usr/local/lib/libfoo.so"),
        "libarchive czyta .MTREE"
    );

    let ql = pac(&["-Qlq", "adopcja-demo"]);
    let ql = String::from_utf8_lossy(&ql.stdout).into_owned();
    let root = s.root().display().to_string();
    for f in EXPECTED {
        assert!(
            ql.contains(&format!("{root}{f}\n")),
            "pacman -Ql nie zawiera {f}:\n{ql}"
        );
    }
    // pacman -Qo: każdy zaadoptowany plik (także dowiązanie) ma właściciela,
    // a plik sprzed instalacji – nie.
    for f in EXPECTED {
        let qo = pac(&["-Qo", &format!("{root}{f}")]);
        assert!(
            qo.status.success() && out(&qo).contains("is owned by adopcja-demo 0.9-1"),
            "pacman -Qo {f}: {}",
            out(&qo)
        );
    }
    let qo = pac(&["-Qo", &format!("{root}/usr/local/bin/other")]);
    assert!(
        !qo.status.success() && out(&qo).contains("No package owns"),
        "plik sprzed instalacji nie należy do paczki: {}",
        out(&qo)
    );

    let qkk = pac(&["-Qkk", "adopcja-demo"]);
    assert!(
        qkk.status.success() && out(&qkk).contains("0 altered files"),
        "{}",
        out(&qkk)
    );

    let rm = Command::new("fakeroot")
        .args([
            "--",
            "pacman",
            "--config",
            &t.join("pacman.conf").to_string_lossy(),
        ])
        .arg("--root")
        .arg(s.root())
        .arg("--dbpath")
        .arg(s.root().join("var/lib/pacman"))
        .args([
            "--logfile",
            &t.join("real.log").to_string_lossy(),
            "--hookdir",
            &t.join("hooks").to_string_lossy(),
        ])
        .args(["-R", "--noconfirm", "adopcja-demo"])
        .output()
        .unwrap();
    assert_ok(&rm);
    for f in EXPECTED {
        assert!(
            fs::symlink_metadata(s.root().join(&f[1..])).is_err(),
            "{f} powinien zniknąć po pacman -R"
        );
    }
    assert!(
        s.root().join("usr/local/bin/other").exists(),
        "plik sprzed instalacji nietknięty"
    );
    assert!(Path::new(&s.root().join("home/u/outside")).exists());
}

/// Po `pacman -R` ma nie zostać nic: także bajtkod Pythona, pliki `*.cache` programu i puste
/// katalogi, które polecenie założyło.
#[test]
fn leftovers_of_the_install_belong_to_the_package() {
    let s = Sys::new();
    s.fake_pkg(
        "filesystem",
        &[
            "usr/",
            "usr/local/",
            "usr/local/share/",
            "usr/lib/",
            "usr/lib/py/",
            "opt/",
        ],
    );
    for d in ["usr/local/share", "usr/lib/py/__pycache__", "opt"] {
        fs::create_dir_all(s.root().join(d)).unwrap();
    }
    fs::write(
        s.root().join("usr/lib/py/__pycache__/obcy.cpython-314.pyc"),
        "x",
    )
    .unwrap();
    let o = s.install(
        &["-y", "--name", "demo"],
        "cd $R/usr && mkdir -p local/share/demo/pusty/katalog local/share/demo/__pycache__ && \
         echo 1 >local/share/demo/dane.cache && echo 1 >local/share/demo/__pycache__/m.pyc && \
         echo 1 >local/share/demo/m.py && echo 1 >lib/py/six.py && \
         echo 1 >lib/py/__pycache__/six.cpython-314.pyc && echo 1 >lib/py/__pycache__/obcy.cpython-314.pyc && \
         echo 1 >lib/py/smiec.tmp && mkdir -p $R/opt/sam-katalog",
    );
    assert_ok(&o);
    let files = files_of(&s.state("adopted.json")[0]);
    for want in [
        "/usr/local/share/demo/m.py",
        "/usr/local/share/demo/dane.cache",
        "/usr/local/share/demo/__pycache__/m.pyc",
        "/usr/local/share/demo/pusty/katalog",
        "/usr/lib/py/six.py",
        "/usr/lib/py/__pycache__/six.cpython-314.pyc",
        "/opt/sam-katalog",
    ] {
        assert!(
            files.iter().any(|f| f == want),
            "zostałoby po pacman -R: {want}\n{files:#?}"
        );
    }
    // We wspólnych katalogach dalej obowiązują wykluczenia: to nie musi być nasz plik.
    for foreign in [
        "/usr/lib/py/smiec.tmp",
        "/usr/lib/py/__pycache__/obcy.cpython-314.pyc",
    ] {
        assert!(
            !files.iter().any(|f| f == foreign),
            "cudzy plik w paczce: {foreign}"
        );
    }
}

#[test]
fn leftovers_alone_are_not_a_candidate() {
    let s = Sys::new();
    fs::create_dir_all(s.root().join("usr/share")).unwrap();
    let o = s.install(
        &["-y"],
        "mkdir -p $R/usr/share/x && echo 1 >$R/usr/share/x/a.cache",
    );
    assert!(out(&o).contains("nie wykryto nowych plików"), "{}", out(&o));
}

/// Po `pacman -R` paczki nie ma w bazie, więc lista nie może twierdzić, że jest zaadoptowana.
#[test]
fn list_forgets_packages_removed_with_pacman() {
    let s = Sys::new();
    assert_ok(&s.install(&["--yes", "--name", "foo"], MAKE_INSTALL));
    s.fake_pkg("foo", &["usr/local/bin/foo"]);
    assert!(out(&s.run(&["list"])).contains("pacman -R foo"));
    fs::remove_dir_all(s.root().join("var/lib/pacman/local/foo-1-1")).unwrap();
    let o = s.run(&["list"]);
    assert!(!out(&o).contains("pacman -R foo"), "{}", out(&o));
}

/// Skrypt instalacyjny, który dopisuje do istniejących plików, zastępuje jeden
/// (jak `sed -i`), przenosi drugi na bok i zmienia prawa pustego katalogu.
const TOUCHES_OLD: &str = r#"
set -e
echo dopisek >> "$R/opt/ustawienia.conf"
echo nowe > "$R/opt/podmieniany.tmp-x" && mv "$R/opt/podmieniany.tmp-x" "$R/opt/podmieniany.conf"
mv "$R/opt/przenoszony.conf" "$R/opt/przenoszony.conf.orig"
chmod 700 "$R/opt/pusty"
echo program > "$R/usr/local/bin/nowy"
"#;

fn old_files(s: &Sys) {
    for f in ["ustawienia.conf", "podmieniany.conf", "przenoszony.conf"] {
        fs::write(s.root().join("opt").join(f), "moje\n").unwrap();
    }
    fs::create_dir(s.root().join("opt/pusty")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
}

#[test]
fn files_that_existed_before_run_are_not_packaged() {
    let s = Sys::new();
    old_files(&s);
    let o = s.install(&["--yes", "--name", "demo"], TOUCHES_OLD);
    assert_ok(&o);
    assert_eq!(
        files_of(&s.state("adopted.json")[0]),
        ["/usr/local/bin/nowy"],
        "{}",
        out(&o)
    );
    assert!(out(&o).contains("/opt/ustawienia.conf"), "{}", out(&o));
}

#[test]
fn only_old_files_changed_means_no_candidate() {
    let s = Sys::new();
    old_files(&s);
    let o = s.install(&["--yes"], "echo x >> \"$R/opt/ustawienia.conf\"");
    assert_ok(&o);
    assert!(s.state("pending.json").is_null(), "{}", out(&o));
    assert!(s.pacman_log().is_empty());
}

/// To samo z prawdziwym `pacman -R`: stare pliki muszą przetrwać.
#[test]
fn real_pacman_remove_keeps_files_that_existed_before() {
    let Some(s) = real_pacman_sys() else {
        eprintln!("pomijam: brak pacman/fakeroot/bsdtar");
        return;
    };
    old_files(&s);
    let o = s.install(&["--yes", "--name", "demo2"], TOUCHES_OLD);
    assert_ok(&o);
    let t = s.dir.path().display().to_string();
    let rm = Command::new(s.dir.path().join("bin/pacman"))
        .arg("--root")
        .arg(s.root())
        .args(["--dbpath", &format!("{t}/root/var/lib/pacman")])
        .args(["-R", "--noconfirm", "demo2"])
        .output()
        .unwrap();
    assert_ok(&rm);
    for f in [
        "ustawienia.conf",
        "podmieniany.conf",
        "przenoszony.conf.orig",
        "pusty",
    ] {
        assert!(
            s.root().join("opt").join(f).exists(),
            "pacman -R skasował {f}"
        );
    }
    assert!(!s.root().join("usr/local/bin/nowy").exists());
}
