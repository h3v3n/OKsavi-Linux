//! `poligraf install --ask` against a fake AUR on localhost: the report covers AUR
//! dependencies and, without a terminal, the answer is "no" before anything is built.
//! Needs bwrap, makepkg, git and pacman (no root); skipped where they are missing.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};

fn have(tool: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {tool}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-C", dir.to_str().unwrap()])
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

/// A package base served over "dumb" HTTP as `<root>/<name>.git`.
fn aur_repo(root: &Path, name: &str, depends: &str) {
    let dir = root.join(format!("work-{name}"));
    std::fs::create_dir(&dir).unwrap();
    let depends_line = if depends.is_empty() {
        String::new()
    } else {
        format!("\tdepends = {depends}\n")
    };
    std::fs::write(
        dir.join("PKGBUILD"),
        format!(
            "pkgname={name}\npkgver=1\npkgrel=1\narch=(any)\ndepends=({depends})\n\
             package() {{ install -d \"$pkgdir/usr/share/{name}\"; }}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join(".SRCINFO"),
        format!(
            "pkgbase = {name}\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = any\n{depends_line}\n\
             pkgname = {name}\n"
        ),
    )
    .unwrap();
    git(&dir, &["init", "-q", "-b", "master"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "1"]);
    let bare = root.join(format!("{name}.git"));
    git(
        root,
        &[
            "clone",
            "-q",
            "--bare",
            dir.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
}

/// The AUR RPC. Git is redirected to the local bare repositories (see the test).
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let target = request.split_whitespace().nth(1).unwrap_or("/");
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            let body = (path == "/rpc/v5/info").then(|| {
                let results: Vec<String> = ["pg-top", "pg-dep"]
                    .iter()
                    .filter(|n| query.split('&').any(|q| q.ends_with(&format!("={n}"))))
                    .map(|n| {
                        format!(
                            "{{\"Name\":\"{n}\",\"PackageBase\":\"{n}\",\"Version\":\"1-1\",\
                             \"Maintainer\":\"ktos\",\"LastModified\":0}}"
                        )
                    })
                    .collect();
                format!(
                    "{{\"type\":\"multiinfo\",\"results\":[{}]}}",
                    results.join(",")
                )
                .into_bytes()
            });
            let status = if body.is_some() {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let body = body.unwrap_or_default();
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    url
}

#[test]
fn ask_shows_aur_dependencies_and_defaults_to_no() {
    if !["bwrap", "makepkg", "git", "pacman"].into_iter().all(have) {
        eprintln!("pomijam: brak bwrap/makepkg/git/pacman");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("aur");
    let home = dir.path().join("home");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&home).unwrap();
    aur_repo(&root, "pg-top", "pg-dep");
    aur_repo(&root, "pg-dep", "");

    let url = serve();
    let out = Command::new(env!("CARGO_BIN_EXE_poligraf"))
        .args(["install", "--ask", "pg-top"])
        .env("HOME", &home)
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_DATA_HOME")
        .env("POLIGRAF_AUR_URL", &url)
        .env("GIT_CONFIG_COUNT", "1")
        .env(
            "GIT_CONFIG_KEY_0",
            format!("url.file://{}/.insteadOf", root.display()),
        )
        .env("GIT_CONFIG_VALUE_0", format!("{url}/"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(1), "{text}");
    let dep = text.find("pg-dep 1-1  [zależność z AUR]");
    let top = text.find("pg-top 1-1  [wybrana paczka]");
    assert!(dep.is_some() && dep < top, "{text}");
    assert!(
        text.contains("Zbudować? [t/N] — brak terminala, przyjmuję: nie"),
        "{text}"
    );
    assert!(!text.contains("Budowanie bez sieci"), "{text}");
}
