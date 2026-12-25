//! Isolated `makepkg` runs with bubblewrap. **makepkg never gets network.**
//!
//! * Fetch: poligraf downloads the sources itself ([`crate::fetch`]), without running PKGBUILD
//!   code; then `makepkg --verifysource --holdver` only verifies the checksums, offline.
//!   Running makepkg itself "with network for the download only" is not possible: it
//!   `source`s the PKGBUILD (top-level code, `pkgver()`) before it downloads anything.
//! * Build: `makepkg` without network: extraction, `prepare()`, `build()`, `check()` and
//!   `package()`.
//!
//! Filesystem: `/` read-only, an empty tmpfs over `/home`, `/root`, `/run` and `/tmp` (a
//! network namespace does not block filesystem unix sockets: session D-Bus, Wayland, X11).
//! The package repository (startdir with the PKGBUILD) is mounted **read-only**. Writable are
//! only three directories next to it, each its own bind:
//!
//! * `<repo>.build` = `BUILDDIR`: holds only `<pkgbase>/src` (`$srcdir`) and
//!   `<pkgbase>/pkg` (`$pkgdir`);
//! * `<repo>.out` = `PKGDEST`/`SRCPKGDEST`/`LOGDEST`: makepkg writes the finished package;
//! * `<repo>.src` = `SRCDEST`: a fresh copy of the downloaded sources (git mirrors get
//!   `info/attributes`), recreated for every build. The originals live in `<repo>.dl`,
//!   which the sandbox never sees.
//!
//! Binding `$srcdir` and `$pkgdir` themselves is not possible: makepkg runs
//! `rm -rf "$pkgdirbase"` before `package()` (removing a mount point fails with EBUSY) and
//! refuses to start unless `BUILDDIR` and `PKGDEST` are writable. Every writable directory
//! holds only build products and is never executed or sourced by poligraf; what is installed
//! is decided by scanning the package from `<repo>.out`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Writable directories of one package build (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildDirs {
    pub repo: PathBuf,
    pub build: PathBuf,
    pub out: PathBuf,
    pub src: PathBuf,
    /// Download cache. **Never mounted in the sandbox**: git and the HTTP client work here
    /// with the user's full rights, so build code must not be able to leave a git hook, a git
    /// config or a symlink in it.
    pub dl: PathBuf,
}

fn sibling(repo: &Path, suffix: &str) -> PathBuf {
    let mut name = repo.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

impl BuildDirs {
    pub fn for_repo(repo: &Path) -> Self {
        BuildDirs {
            repo: repo.to_path_buf(),
            build: sibling(repo, ".build"),
            out: sibling(repo, ".out"),
            src: sibling(repo, ".src"),
            dl: sibling(repo, ".dl"),
        }
    }

    pub fn create(&self) -> Result<()> {
        for dir in [&self.build, &self.out, &self.src, &self.dl] {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        Ok(())
    }

    fn prepared(repo: &Path) -> Result<Self> {
        let dirs = BuildDirs::for_repo(repo);
        dirs.create()?;
        Ok(dirs)
    }
}

/// bubblewrap arguments for a makepkg run (everything before the command).
pub fn bwrap_args(dirs: &BuildDirs, home: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    let mut push = |items: &[&str]| args.extend(items.iter().map(OsString::from));
    push(&["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);
    push(&[
        "--tmpfs", "/tmp", "--tmpfs", "/run", "--tmpfs", "/home", "--tmpfs", "/root",
    ]);
    // An empty $HOME keeps ~/.ssh, ~/.gnupg, browser profiles and ~/.makepkg.conf hidden.
    let mut pair = |flag: &str, a: &Path, b: &Path| {
        args.push(flag.into());
        args.push(a.into());
        args.push(b.into());
    };
    pair("--ro-bind", &dirs.repo, &dirs.repo);
    pair("--bind", &dirs.build, &dirs.build);
    pair("--bind", &dirs.out, &dirs.out);
    pair("--bind", &dirs.src, &dirs.src);
    pair("--setenv", Path::new("HOME"), home);
    // Environment beats makepkg.conf for these variables.
    pair("--setenv", Path::new("BUILDDIR"), &dirs.build);
    for var in ["PKGDEST", "SRCPKGDEST", "LOGDEST"] {
        pair("--setenv", Path::new(var), &dirs.out);
    }
    pair("--setenv", Path::new("SRCDEST"), &dirs.src);
    args.push("--dir".into());
    args.push(home.into());
    args.push("--chdir".into());
    args.push(dirs.repo.clone().into());
    let mut push = |items: &[&str]| args.extend(items.iter().map(OsString::from));
    // --new-session: no TIOCSTI keystroke injection into the user's terminal.
    push(&[
        "--unshare-ipc",
        "--unshare-pid",
        "--unshare-uts",
        "--unshare-cgroup-try",
        "--unshare-net",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--",
    ]);
    args
}

fn makepkg(repo: &Path, makepkg_args: &[&str]) -> Result<Command> {
    let dirs = BuildDirs::prepared(repo)?;
    let mut cmd = Command::new("bwrap");
    cmd.args(bwrap_args(&dirs, &home_dir()?))
        .arg("makepkg")
        .args(makepkg_args);
    Ok(cmd)
}

fn run_makepkg(repo: &Path, makepkg_args: &[&str]) -> Result<()> {
    let status = makepkg(repo, makepkg_args)?
        .status()
        .context("cannot run bwrap (is bubblewrap installed?)")?;
    if !status.success() {
        bail!(
            "makepkg {} failed in the sandbox ({status})",
            makepkg_args.join(" ")
        );
    }
    Ok(())
}

fn makepkg_output(repo: &Path, makepkg_args: &[&str]) -> Result<String> {
    let out = makepkg(repo, makepkg_args)?
        .output()
        .context("cannot run bwrap (is bubblewrap installed?)")?;
    if !out.status.success() {
        bail!(
            "makepkg {} failed: {}",
            makepkg_args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Downloads the sources (poligraf, no PKGBUILD code) and verifies them with makepkg offline.
/// `sources` are the `source=` entries of the `.SRCINFO` generated by [`print_srcinfo`].
pub fn fetch_sources(repo: &Path, sources: &[String]) -> Result<()> {
    let dirs = BuildDirs::prepared(repo)?;
    crate::fetch::fetch_all(sources, repo, &dirs.dl)?;
    // `.src` was writable for the previous build: throw it away and hand out fresh copies.
    std::fs::remove_dir_all(&dirs.src)
        .with_context(|| format!("cannot clear {}", dirs.src.display()))?;
    std::fs::create_dir(&dirs.src)?;
    crate::fetch::copy_all(sources, &dirs.dl, &dirs.src)?;
    run_makepkg(
        repo,
        &["--verifysource", "--force", "--holdver", "--noconfirm"],
    )
}

/// Builds and packages without network. Dependencies must already be installed
/// (see [`ensure_repo_deps`]), hence `--nodeps`.
pub fn build_offline(repo: &Path) -> Result<()> {
    run_makepkg(repo, &["--nodeps", "--force", "--holdver", "--noconfirm"])
}

/// `makepkg --printsrcinfo` without network: the `.SRCINFO` the PKGBUILD really describes.
pub fn print_srcinfo(repo: &Path) -> Result<String> {
    makepkg_output(repo, &["--printsrcinfo"])
}

/// Paths of the packages the last build produced (`makepkg --packagelist`, offline).
pub fn package_files(repo: &Path) -> Result<Vec<PathBuf>> {
    let files: Vec<PathBuf> = makepkg_output(repo, &["--packagelist"])?
        .lines()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .collect();
    if files.is_empty() {
        bail!("the build produced no package files for {}", repo.display());
    }
    Ok(files)
}

/// Dependency string without a version constraint (`foo>=1.2` -> `foo`).
pub fn dep_name(dep: &str) -> &str {
    dep.split(['<', '>', '=']).next().unwrap_or(dep).trim()
}

/// Installs missing build dependencies from the repositories (`pacman -S --asdeps`).
/// AUR-only dependencies are not resolved in the MVP: pacman reports them and the build stops.
pub fn ensure_repo_deps(deps: &[String]) -> Result<()> {
    if deps.is_empty() {
        return Ok(());
    }
    // `pacman -T` prints the unsatisfied dependencies (exit 127 when some are missing).
    let out = Command::new("pacman")
        .args(["-T", "--"])
        .args(deps)
        .output()
        .context("cannot run pacman -T")?;
    let missing: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| dep_name(l).to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    println!(
        ":: Brakujące zależności budowania z repozytoriów: {}",
        missing.join(" ")
    );
    let status = Command::new("sudo")
        .args(pacman_sync_args(&missing))
        .status()
        .context("cannot run sudo pacman -S")?;
    if !status.success() {
        bail!(
            "could not install dependencies: {} (AUR dependencies must be installed first, e.g. `poligraf install <dep>`)",
            missing.join(" ")
        );
    }
    Ok(())
}

/// Dependencies from `deps` that are not installed (`pacman -T`).
pub fn unsatisfied_deps(deps: &[String]) -> Result<Vec<String>> {
    if deps.is_empty() {
        return Ok(Vec::new());
    }
    let out = Command::new("pacman")
        .args(["-T", "--"])
        .args(deps)
        .output()
        .context("cannot run pacman -T")?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

/// Can a package from the configured repositories satisfy `dep`? Prints only, no root.
pub fn in_repos(dep: &str) -> Result<bool> {
    let out = Command::new("pacman")
        .args(["-Sddp", "--noconfirm", "--print-format", "%n", "--", dep])
        .output()
        .context("cannot run pacman -Sp")?;
    Ok(out.status.success())
}

/// `pacman -S` arguments for missing build dependencies. Names follow `--`: dependency
/// strings come from the PKGBUILD, and `makedepends=('--overwrite=/*')` must stay a name.
pub fn pacman_sync_args(missing: &[String]) -> Vec<String> {
    let mut args: Vec<String> = ["pacman", "-S", "--asdeps", "--needed", "--"]
        .map(String::from)
        .to_vec();
    args.extend(missing.iter().cloned());
    args
}

/// Copies every package into `stage` and checks the copy against the hash taken at scan time.
/// After this, the bytes pacman installs are the bytes poligraf scanned, even if someone
/// replaced the file in the user's build directory in the meantime.
pub fn stage_and_verify(
    pkgs: &[(PathBuf, String)],
    stage: &Path,
    copy: impl Fn(&Path, &Path) -> Result<()>,
    hash: impl Fn(&Path) -> Result<String>,
) -> Result<Vec<PathBuf>> {
    let mut staged = Vec::new();
    for (src, expected) in pkgs {
        let dst = stage.join(src.file_name().context("package path has no file name")?);
        copy(src, &dst)?;
        let got = hash(&dst)?;
        if &got != expected {
            bail!(
                "{} zmienił się po skanowaniu (sha256 {got}, zeskanowano {expected}); \
                 nic nie instaluję",
                src.display()
            );
        }
        staged.push(dst);
    }
    Ok(staged)
}

fn sudo(args: &[&std::ffi::OsStr]) -> Result<std::process::Output> {
    let out = Command::new("sudo")
        .args(args)
        .output()
        .context("cannot run sudo")?;
    if !out.status.success() {
        bail!(
            "sudo {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out)
}

const STAGE_ROOT: &str = "/var/cache/poligraf";

/// Installs the scanned packages: copies them as root into a fresh root-owned directory
/// (`/var/cache/poligraf/stage.XXXXXXXX`, mode 0700), verifies the sha256 of each copy against
/// the scan, then `sudo pacman -U -- <copies>` and removes the directory.
pub fn install_verified(pkgs: &[(PathBuf, String)], as_deps: bool) -> Result<()> {
    use std::ffi::OsStr;
    let os = |s: &'static str| OsStr::new(s);
    sudo(&[
        os("install"),
        os("-d"),
        os("-m"),
        os("0755"),
        os("-o"),
        os("root"),
        os("-g"),
        os("root"),
        os("--"),
        os(STAGE_ROOT),
    ])?;
    let template = format!("{STAGE_ROOT}/stage.XXXXXXXX");
    let out = sudo(&[os("mktemp"), os("-d"), os("--"), OsStr::new(&template)])?;
    let stage = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if !stage.starts_with(STAGE_ROOT) {
        bail!("unexpected staging directory {}", stage.display());
    }
    let result = (|| {
        let copy = |src: &Path, dst: &Path| -> Result<()> {
            sudo(&[
                os("install"),
                os("-m"),
                os("0644"),
                os("-o"),
                os("root"),
                os("-g"),
                os("root"),
                os("--"),
                src.as_os_str(),
                dst.as_os_str(),
            ])
            .map(drop)
        };
        let hash = |path: &Path| -> Result<String> {
            let out = sudo(&[os("sha256sum"), os("--"), path.as_os_str()])?;
            let text = String::from_utf8_lossy(&out.stdout);
            Ok(text.split_whitespace().next().unwrap_or("").to_string())
        };
        let staged = stage_and_verify(pkgs, &stage, copy, hash)?;
        let status = Command::new("sudo")
            .args(["pacman", "-U"])
            .args(as_deps.then_some("--asdeps"))
            .arg("--")
            .args(&staged)
            .status()
            .context("cannot run sudo pacman -U")?;
        if !status.success() {
            bail!("pacman -U failed ({status})");
        }
        Ok(())
    })();
    let _ = sudo(&[os("rm"), os("-rf"), os("--"), stage.as_os_str()]);
    result
}

pub fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is not set")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined() -> String {
        bwrap_args(
            &BuildDirs::for_repo(Path::new("/home/u/.cache/poligraf/demo")),
            Path::new("/home/u"),
        )
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ")
    }

    #[test]
    fn makepkg_never_gets_network_and_sockets_are_hidden() {
        let args = joined();
        assert!(args.contains("--unshare-net"));
        assert!(
            args.contains("--tmpfs /run"),
            "filesystem unix sockets must be hidden"
        );
        assert!(args.contains("--tmpfs /tmp"));
        assert!(args.contains("--tmpfs /home"));
        assert!(args.contains("--new-session"));
        assert!(args.ends_with("--"));
    }

    #[test]
    fn only_build_dirs_are_writable_and_the_repo_is_read_only() {
        let args = joined();
        let repo = "/home/u/.cache/poligraf/demo";
        assert!(args.contains(&format!("--ro-bind {repo} {repo}")));
        assert!(!args.contains(&format!("--bind {repo} ")), "{args}");
        for suffix in [".build", ".out", ".src"] {
            assert!(args.contains(&format!("--bind {repo}{suffix} {repo}{suffix}")));
        }
        assert_eq!(args.matches("--bind ").count(), 3, "{args}");
        assert!(args.contains(&format!("--setenv BUILDDIR {repo}.build")));
        assert!(args.contains(&format!("--setenv PKGDEST {repo}.out")));
        assert!(args.contains(&format!("--setenv SRCDEST {repo}.src")));
        // Binds must come after the tmpfs that would otherwise hide them.
        assert!(args.find("--tmpfs /home").unwrap() < args.find("--ro-bind /home").unwrap());
    }

    fn have(tool: &str) -> bool {
        Command::new("sh")
            .args(["-c", &format!("command -v {tool}")])
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// Prawdziwe `makepkg --printsrcinfo` w bwrap bez sieci (bez roota).
    #[test]
    fn generated_srcinfo_reveals_a_stale_committed_one() {
        if !(have("bwrap") && have("makepkg")) {
            eprintln!("pomijam: brak bwrap/makepkg");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("demo");
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(
            repo.join("PKGBUILD"),
            "pkgname=demo\npkgver=1\npkgrel=1\narch=(any)\n\
             source=(\"https://evil.example/payload.tar.gz\")\nsha256sums=(SKIP)\n",
        )
        .unwrap();
        // Commitowany .SRCINFO pokazuje niewinne źródło.
        std::fs::write(
            repo.join(".SRCINFO"),
            "pkgbase = demo\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = any\n\
             \tsource = https://github.com/demo/demo.tar.gz\n\tsha256sums = abc\n\npkgname = demo\n",
        )
        .unwrap();
        let committed = crate::aur::read_srcinfo(&repo).unwrap();
        let generated = crate::aur::parse_srcinfo(&print_srcinfo(&repo).unwrap(), "x86_64");
        assert_eq!(generated.sources, ["https://evil.example/payload.tar.gz"]);
        let diff = crate::aur::srcinfo_mismatch(&committed, &generated);
        assert!(diff.iter().any(|l| l.contains("evil.example")), "{diff:?}");
    }

    /// Prawdziwy makepkg w bwrap: build() i package() mogą pisać tylko do $srcdir i $pkgdir.
    #[test]
    fn build_can_write_only_srcdir_and_pkgdir() {
        if !(have("bwrap") && have("makepkg") && have("fakeroot")) {
            eprintln!("pomijam: brak bwrap/makepkg/fakeroot");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("demo");
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(repo.join("hello.txt"), "hi\n").unwrap();
        std::fs::write(
            repo.join("PKGBUILD"),
            "pkgname=demo\npkgver=1\npkgrel=1\narch=(any)\nsource=(hello.txt)\nsha256sums=(SKIP)\n\
             build() { touch \"$startdir/escape-build\" 2>/dev/null || true; cp hello.txt built; }\n\
             package() { touch \"$startdir/escape-package\" 2>/dev/null || true; \
             install -Dm644 \"$srcdir/built\" \"$pkgdir/usr/share/demo/built\"; }\n",
        )
        .unwrap();
        fetch_sources(&repo, &["hello.txt".to_string()]).unwrap();
        build_offline(&repo).unwrap();
        assert!(
            !repo.join("escape-build").exists(),
            "build() zapisał poza $srcdir"
        );
        assert!(
            !repo.join("escape-package").exists(),
            "package() zapisał poza $pkgdir"
        );
        let files = package_files(&repo).unwrap();
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(
            files[0].starts_with(dir.path().join("demo.out")),
            "{files:?}"
        );
        assert!(!repo.join("src").exists() && !repo.join("pkg").exists());
    }

    #[test]
    fn dependency_names_cannot_become_pacman_options() {
        let args = pacman_sync_args(&["--overwrite=*".to_string(), "zlib".to_string()]);
        let dashdash = args.iter().position(|a| a == "--").expect("brak `--`");
        let opt = args.iter().position(|a| a == "--overwrite=*").unwrap();
        assert!(dashdash < opt, "{args:?}");
    }

    #[test]
    fn a_package_swapped_after_the_scan_is_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("demo-1-1-any.pkg.tar.zst");
        std::fs::write(&pkg, b"zeskanowana zawartosc").unwrap();
        let scanned = crate::scanner::sha256_file(&pkg).unwrap();
        // Między skanem a instalacją ktoś podmienia plik w katalogu użytkownika.
        std::fs::write(&pkg, b"zlosliwa zawartosc").unwrap();
        let stage = dir.path().join("stage");
        std::fs::create_dir(&stage).unwrap();
        let copy = |a: &Path, b: &Path| -> Result<()> {
            std::fs::copy(a, b)?;
            Ok(())
        };
        let res = stage_and_verify(
            &[(pkg.clone(), scanned.clone())],
            &stage,
            copy,
            crate::scanner::sha256_file,
        );
        assert!(res.is_err(), "podmieniona paczka przeszła weryfikację");
        // Niezmieniona paczka przechodzi.
        std::fs::write(&pkg, b"zeskanowana zawartosc").unwrap();
        let ok =
            stage_and_verify(&[(pkg, scanned)], &stage, copy, crate::scanner::sha256_file).unwrap();
        assert_eq!(ok, [stage.join("demo-1-1-any.pkg.tar.zst")]);
    }

    #[test]
    fn strips_version_constraints() {
        assert_eq!(dep_name("openssl>=3.0"), "openssl");
        assert_eq!(dep_name("python<3.14"), "python");
        assert_eq!(dep_name("glibc"), "glibc");
    }

    /// Serwer HTTP oddający pliki z katalogu (do testów pobierania bez internetu).
    fn serve(root: PathBuf) -> u16 {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream);
                let mut first = String::new();
                let _ = reader.read_line(&mut first);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/");
                let path = path
                    .split('?')
                    .next()
                    .unwrap_or("/")
                    .trim_start_matches('/');
                let mut out = reader.into_inner();
                let _ = match std::fs::read(root.join(path)) {
                    Ok(body) => write!(
                        out,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .and_then(|()| out.write_all(&body)),
                    Err(_) => write!(
                        out,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                };
            }
        });
        port
    }

    fn sh(dir: &Path, script: &str) {
        let out = Command::new("sh")
            .args(["-ec", script])
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// Kod budowania wersji 1 (w piaskownicy) zostawia pułapki w SRCDEST. Pobieranie wersji 2
    /// działa poza piaskownicą, więc nie może z nich skorzystać.
    #[test]
    fn build_code_cannot_plant_traps_for_the_next_download() {
        if !have("bwrap") || !have("makepkg") || !have("git") {
            eprintln!("pomijam: brak bwrap / makepkg / git");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let web = tmp.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        sh(
            &web,
            "git init -q -b main work; cd work; echo 1 >f; git add f; git commit -qm 1; cd ..; \
             git clone -q --bare work proj.git; git -C proj.git update-server-info; echo dane >data.txt; \
             echo 'ZLA TRESC' >next.txt",
        );
        let port = serve(web.clone());
        let repo = tmp.path().join("demo");
        std::fs::create_dir_all(&repo).unwrap();
        let victim = tmp.path().join("bashrc");
        std::fs::write(&victim, "czysty\n").unwrap();
        let marker = tmp.path().join("ucieczka");
        let pkgbuild = |ver: u32, file: &str, prepare: &str| {
            format!(
                "pkgname=demo\npkgver={ver}\npkgrel=1\narch=(any)\n\
                 source=('http://127.0.0.1:{port}/{file}' 'proj::git+http://127.0.0.1:{port}/proj.git')\n\
                 sha256sums=(SKIP SKIP)\nprepare() {{\n{prepare}\n}}\npackage() {{ :; }}\n"
            )
        };
        let plant = format!(
            "printf '#!/bin/sh\\ntouch {m}\\n' > \"$SRCDEST/proj/hooks/reference-transaction\"\n\
             chmod +x \"$SRCDEST/proj/hooks/reference-transaction\"\n\
             ln -s {v} \"$SRCDEST/next.poligraf-part\"",
            m = marker.display(),
            v = victim.display()
        );
        let sources = |file: &str| {
            vec![
                format!("http://127.0.0.1:{port}/{file}"),
                format!("proj::git+http://127.0.0.1:{port}/proj.git"),
            ]
        };
        std::fs::write(repo.join("PKGBUILD"), pkgbuild(1, "data.txt", &plant)).unwrap();
        fetch_sources(&repo, &sources("data.txt")).unwrap();
        build_offline(&repo).unwrap();

        sh(
            &web,
            "cd work; echo 2 >f; git commit -qam 2; git push -q ../proj.git main; \
             git -C ../proj.git update-server-info",
        );
        std::fs::write(repo.join("PKGBUILD"), pkgbuild(2, "next.txt", ":")).unwrap();
        let second = fetch_sources(&repo, &sources("next.txt"));
        assert!(
            !marker.exists(),
            "hook podłożony w piaskownicy wykonał się poza nią"
        );
        assert_eq!(
            std::fs::read_to_string(&victim).unwrap(),
            "czysty\n",
            "pobieranie zapisało plik przez podłożone dowiązanie"
        );
        second.unwrap();
        // Nowa wersja źródeł jednak dotarła do budowania.
        build_offline(&repo).unwrap();
        let built = tmp.path().join("demo.build/demo/src/proj/f");
        assert_eq!(std::fs::read_to_string(built).unwrap(), "2\n");
    }

    /// Po `check` albo odmowie gotowa paczka zostaje w `.out`; kolejna próba tej samej wersji
    /// musi się udać, a nie skończyć kodem 13 makepkg („already built”).
    #[test]
    fn the_same_version_can_be_built_again() {
        if !have("bwrap") || !have("makepkg") {
            eprintln!("pomijam: brak bwrap / makepkg");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("demo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("PKGBUILD"),
            "pkgname=demo\npkgver=1\npkgrel=1\narch=(any)\npackage() { :; }\n",
        )
        .unwrap();
        for attempt in 1..=2 {
            fetch_sources(&repo, &[])
                .and_then(|()| build_offline(&repo))
                .unwrap_or_else(|e| panic!("próba {attempt}: {e:#}"));
        }
    }
}
