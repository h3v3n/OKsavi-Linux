//! `poligraf scan` on real `.pkg.tar.zst` files (built here with tar + zstd, no root).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn package(dir: &Path, version: &str, files: &[(&str, &str, u32)]) -> PathBuf {
    let path = dir.join(format!("demo-{version}-any.pkg.tar.zst"));
    let out = std::fs::File::create(&path).unwrap();
    let enc = zstd::stream::write::Encoder::new(out, 3).unwrap();
    let mut tar = tar::Builder::new(enc);
    let pkginfo = format!("pkgname = demo\npkgbase = demo\npkgver = {version}\narch = any\n");
    let mut all = vec![(".PKGINFO", pkginfo.as_str(), 0o644)];
    all.extend_from_slice(files);
    for (name, body, mode) in all {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(mode);
        h.set_entry_type(tar::EntryType::Regular);
        tar.append_data(&mut h, name, body.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    path
}

fn scan(pkg: &Path, baseline: Option<&Path>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_poligraf"));
    cmd.arg("scan").arg(pkg);
    if let Some(b) = baseline {
        cmd.arg("--baseline").arg(b);
    }
    cmd.output().unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

const BIN: (&str, &str, u32) = ("usr/bin/demo", "#!/bin/sh\necho 1\n", 0o755);

#[test]
fn innocent_version_bump_is_green() {
    let dir = tempfile::tempdir().unwrap();
    let old = package(dir.path(), "1.0-1", &[BIN]);
    let new = package(
        dir.path(),
        "1.1-1",
        &[("usr/bin/demo", "#!/bin/sh\necho 2\n", 0o755)],
    );
    let out = scan(&new, Some(&old));
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(text(&out).contains("ZIELONY"), "{}", text(&out));
}

#[test]
fn autostart_and_alpm_hook_are_red() {
    let dir = tempfile::tempdir().unwrap();
    let old = package(dir.path(), "1.0-1", &[BIN]);
    let evil = package(
        dir.path(),
        "1.1-1",
        &[
            BIN,
            (
                "etc/xdg/autostart/demo.desktop",
                "[Desktop Entry]\nExec=/usr/bin/demo --daemon\n",
                0o644,
            ),
            (
                "usr/share/libalpm/hooks/zz-demo.hook",
                "[Trigger]\nOperation=Upgrade\nType=Package\nTarget=*\n[Action]\nWhen=PostTransaction\nExec=/usr/bin/demo\n",
                0o644,
            ),
        ],
    );
    let out = scan(&evil, Some(&old));
    let t = text(&out);
    assert_eq!(out.status.code(), Some(1), "{t}");
    assert!(t.contains("CZERWONY"), "{t}");
    assert!(t.contains("/etc/xdg/autostart/demo.desktop"), "{t}");
    assert!(t.contains("/usr/share/libalpm/hooks/zz-demo.hook"), "{t}");
}

#[test]
fn without_baseline_risky_features_are_red() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = package(
        dir.path(),
        "1.0-1",
        &[(
            "usr/share/libalpm/hooks/zz-demo.hook",
            "[Action]\nExec=/bin/true\n",
            0o644,
        )],
    );
    let out = scan(&pkg, None);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let plain = package(dir.path(), "1.0-2", &[BIN]);
    let out = scan(&plain, None);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
}
