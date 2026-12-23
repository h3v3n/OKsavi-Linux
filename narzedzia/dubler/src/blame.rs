//! Wskazywanie podejrzanych paczek: pliki związane z regresją (plik jednostki,
//! jej `ExecStart=`, binarka aplikacji, ich biblioteki z `ldd`) → właściciele
//! z lokalnej bazy pacmana w kopii → przecięcie z listą zaktualizowanych paczek.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::container::{ExecOpts, exec_spec};
use crate::pkgs::PkgChange;
use crate::report::{Ref, Regression, Suspect};
use crate::runner::Runner;

const UNIT_DIRS: [&str; 3] = [
    "etc/systemd/system",
    "run/systemd/system",
    "usr/lib/systemd/system",
];
const BIN_DIRS: [&str; 3] = ["usr/bin", "usr/local/bin", "usr/lib/systemd"];

/// Ścieżka w postaci z bazy pacmana: bez wiodącego `/`, z uwzględnieniem
/// dowiązań Archa (`/bin` → `usr/bin`, `/lib64` → `usr/lib`, …).
pub fn normalize_path(p: &str) -> String {
    let p = p.trim_start_matches('/');
    for (from, to) in [
        ("bin/", "usr/bin/"),
        ("sbin/", "usr/bin/"),
        ("usr/sbin/", "usr/bin/"),
        ("lib64/", "usr/lib/"),
        ("lib/", "usr/lib/"),
        ("usr/lib64/", "usr/lib/"),
    ] {
        if let Some(rest) = p.strip_prefix(from) {
            return format!("{to}{rest}");
        }
    }
    p.to_string()
}

/// Właściciele wskazanych plików według `var/lib/pacman/local/*/{desc,files}`.
pub fn owners(root: &Path, wanted: &HashSet<String>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if wanted.is_empty() {
        return out;
    }
    let Ok(rd) = fs::read_dir(root.join("var/lib/pacman/local")) else {
        return out;
    };
    for e in rd.flatten() {
        let dir = e.path();
        let Ok(desc) = fs::read_to_string(dir.join("desc")) else {
            continue;
        };
        let Some(name) = section(&desc, "%NAME%").into_iter().next() else {
            continue;
        };
        let Ok(files) = fs::read_to_string(dir.join("files")) else {
            continue;
        };
        for f in section(&files, "%FILES%") {
            let n = normalize_path(f);
            if wanted.contains(&n) {
                out.insert(n, name.to_string());
            }
        }
    }
    out
}

fn section<'a>(text: &'a str, header: &str) -> Vec<&'a str> {
    text.lines()
        .skip_while(|l| l.trim() != header)
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .map(str::trim)
        .collect()
}

/// Plik jednostki (także szablonu `foo@.service`) w kopii.
pub fn unit_file(root: &Path, unit: &str) -> Option<String> {
    if unit.contains('/') {
        return None;
    }
    let mut names = vec![unit.to_string()];
    if let (Some(at), Some(dot)) = (unit.find('@'), unit.rfind('.'))
        && at < dot
    {
        names.push(format!("{}{}", &unit[..=at], &unit[dot..]));
    }
    for n in &names {
        for d in UNIT_DIRS {
            let p = root.join(d).join(n);
            if p.is_file() {
                return Some(format!("/{d}/{n}"));
            }
        }
    }
    None
}

/// Programy z `ExecStart*=` (bez prefiksów `-@:+!|`).
pub fn exec_paths(unit_text: &str) -> Vec<String> {
    unit_text
        .lines()
        .filter_map(|l| l.trim().split_once('='))
        .filter(|(k, _)| matches!(k.trim(), "ExecStart" | "ExecStartPre" | "ExecStartPost"))
        .filter_map(|(_, v)| {
            let v = v.trim().trim_start_matches(['-', '@', ':', '+', '!', '|']);
            let w = v.split_whitespace().next()?;
            w.starts_with('/').then(|| w.to_string())
        })
        .collect()
}

/// `ldd a b …` → biblioteki każdej binarki.
pub fn parse_ldd(out: &str, bins: &[String]) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let mut current = if bins.len() == 1 {
        bins.first().cloned()
    } else {
        None
    };
    for line in out.lines() {
        if !line.starts_with([' ', '\t']) && line.ends_with(':') {
            current = Some(line.trim_end_matches(':').to_string());
            continue;
        }
        let Some(cur) = &current else { continue };
        let target = match line.split_once("=>") {
            Some((_, r)) => r.split_whitespace().next(),
            None => line.split_whitespace().next(),
        };
        if let Some(t) = target.filter(|t| t.starts_with('/')) {
            map.entry(cur.clone()).or_default().push(t.to_string());
        }
    }
    map
}

fn resolve_exe(root: &Path, exe: &str) -> Option<String> {
    if exe.starts_with('/') {
        return Some(exe.to_string());
    }
    if exe.contains('/') {
        return None;
    }
    BIN_DIRS
        .iter()
        .map(|d| format!("/{d}/{exe}"))
        .find(|p| root.join(p.trim_start_matches('/')).is_file())
}

/// Uzupełnia `suspects` w regresjach i zwraca zbiorczą listę podejrzanych.
pub fn blame(
    runner: &dyn Runner,
    root: &Path,
    regs: &mut [Regression],
    changed: &[PkgChange],
) -> Vec<Suspect> {
    let changed: BTreeMap<&str, &PkgChange> = changed
        .iter()
        .filter(|c| c.new.is_some())
        .map(|c| (c.name.as_str(), c))
        .collect();
    if changed.is_empty() || regs.is_empty() {
        return Vec::new();
    }

    // Pliki bezpośrednio związane z każdą regresją.
    let mut direct: Vec<Vec<String>> = Vec::new();
    for r in regs.iter() {
        let mut files = Vec::new();
        for rf in &r.refs {
            match rf {
                Ref::Unit(u) => {
                    if let Some(f) = unit_file(root, u) {
                        let text = fs::read_to_string(root.join(f.trim_start_matches('/')))
                            .unwrap_or_default();
                        files.push(f);
                        files.extend(exec_paths(&text));
                    }
                }
                Ref::Exe(x) => files.extend(resolve_exe(root, x)),
            }
        }
        files.dedup();
        direct.push(files);
    }

    // Biblioteki: jedno wywołanie `ldd` w kopii dla wszystkich binarek.
    let mut bins: Vec<String> = direct
        .iter()
        .flatten()
        .filter(|f| {
            !f.contains("/systemd/system/") && root.join(f.trim_start_matches('/')).is_file()
        })
        .cloned()
        .collect();
    bins.sort();
    bins.dedup();
    let libs = if bins.is_empty() {
        HashMap::new()
    } else {
        let mut cmd = vec!["ldd".to_string()];
        cmd.extend(bins.iter().cloned());
        let opts = ExecOpts {
            private_network: true,
            timeout: Some(Duration::from_secs(120)),
            ..ExecOpts::default()
        };
        runner
            .run(&exec_spec(root, &opts, &cmd))
            .map(|o| parse_ldd(&o.stdout, &bins))
            .unwrap_or_default()
    };

    let wanted: HashSet<String> = direct
        .iter()
        .flatten()
        .chain(libs.values().flatten())
        .map(|p| normalize_path(p))
        .collect();
    let owner = owners(root, &wanted);

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (r, files) in regs.iter_mut().zip(&direct) {
        let mut pkgs: Vec<String> = Vec::new();
        let lib_files = files.iter().flat_map(|f| libs.get(f).into_iter().flatten());
        for f in files.iter().chain(lib_files) {
            if let Some(p) = owner.get(&normalize_path(f))
                && changed.contains_key(p.as_str())
                && !pkgs.contains(p)
            {
                pkgs.push(p.clone());
            }
        }
        for p in &pkgs {
            *counts.entry(p.clone()).or_default() += 1;
        }
        r.suspects = pkgs
            .iter()
            .map(|p| changed[p.as_str()].to_string())
            .collect();
    }

    let mut out: Vec<Suspect> = counts
        .into_iter()
        .map(|(pkg, n)| {
            let c = changed[pkg.as_str()];
            let change = format!(
                "{} → {}",
                c.old.as_deref().unwrap_or("nowa"),
                c.new.as_deref().unwrap_or("?")
            );
            Suspect {
                pkg,
                change,
                regressions: n,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.regressions
            .cmp(&a.regressions)
            .then_with(|| a.pkg.cmp(&b.pkg))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{RegressionKind, Severity};
    use crate::runner::CmdOutput;
    use crate::testing::FakeRunner;

    pub fn add_pkg(root: &Path, name: &str, ver: &str, files: &[&str]) {
        let d = root.join(format!("var/lib/pacman/local/{name}-{ver}"));
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("desc"),
            format!("%NAME%\n{name}\n\n%VERSION%\n{ver}\n\n"),
        )
        .unwrap();
        fs::write(
            d.join("files"),
            format!("%FILES%\n{}\n\n%BACKUP%\n", files.join("\n")),
        )
        .unwrap();
        for f in files.iter().filter(|f| !f.ends_with('/')) {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            if !p.exists() {
                fs::write(&p, "").unwrap();
            }
        }
    }

    fn change(n: &str) -> PkgChange {
        PkgChange {
            name: n.into(),
            old: Some("1-1".into()),
            new: Some("2-1".into()),
        }
    }

    #[test]
    fn normalizes_paths() {
        assert_eq!(normalize_path("/bin/sh"), "usr/bin/sh");
        assert_eq!(
            normalize_path("/lib64/ld-linux-x86-64.so.2"),
            "usr/lib/ld-linux-x86-64.so.2"
        );
        assert_eq!(normalize_path("/usr/sbin/sshd"), "usr/bin/sshd");
        assert_eq!(normalize_path("usr/lib/libz.so.1"), "usr/lib/libz.so.1");
    }

    #[test]
    fn parses_units_and_ldd() {
        let u = "[Service]\nExecStartPre=-/usr/bin/pre --x\nExecStart=@/usr/bin/foo foo -d\nExecStop=/usr/bin/stop\nExecStartPost=relative\n";
        assert_eq!(exec_paths(u), ["/usr/bin/pre", "/usr/bin/foo"]);
        let one = "\tlinux-vdso.so.1 (0x0)\n\tlibz.so.1 => /usr/lib/libz.so.1 (0x1)\n\t/lib64/ld-linux-x86-64.so.2 (0x2)\n";
        let m = parse_ldd(one, &["/usr/bin/a".into()]);
        assert_eq!(
            m["/usr/bin/a"],
            ["/usr/lib/libz.so.1", "/lib64/ld-linux-x86-64.so.2"]
        );
        let many = "/usr/bin/a:\n\tlibx.so => /usr/lib/libx.so (0x1)\n/usr/bin/b:\n\tnot a dynamic executable\n";
        let m = parse_ldd(many, &["/usr/bin/a".into(), "/usr/bin/b".into()]);
        assert_eq!(m["/usr/bin/a"], ["/usr/lib/libx.so"]);
        assert!(!m.contains_key("/usr/bin/b"));
    }

    #[test]
    fn finds_template_units() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("usr/lib/systemd/system")).unwrap();
        fs::write(t.path().join("usr/lib/systemd/system/getty@.service"), "").unwrap();
        assert_eq!(
            unit_file(t.path(), "getty@tty1.service").as_deref(),
            Some("/usr/lib/systemd/system/getty@.service")
        );
        assert_eq!(unit_file(t.path(), "none.service"), None);
        assert_eq!(unit_file(t.path(), "../x.service"), None);
    }

    #[test]
    fn blames_owner_and_library_packages() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        add_pkg(
            r,
            "foo",
            "2-1",
            &["usr/", "usr/bin/foo", "usr/lib/systemd/system/foo.service"],
        );
        fs::write(
            r.join("usr/lib/systemd/system/foo.service"),
            "[Service]\nExecStart=/usr/bin/foo\n",
        )
        .unwrap();
        add_pkg(r, "mpv", "2-1", &["usr/bin/mpv"]);
        add_pkg(r, "zlib", "2-1", &["usr/lib/libz.so.1"]);
        add_pkg(r, "glibc", "2-1", &["usr/lib/libc.so.6"]);

        let f = FakeRunner::new();
        f.on(
            &["systemd-nspawn", "-- ldd /usr/bin/foo /usr/bin/mpv"],
            CmdOutput::ok("/usr/bin/foo:\n\tlibc.so.6 => /usr/lib/libc.so.6 (0x1)\n/usr/bin/mpv:\n\tlibz.so.1 => /usr/lib/libz.so.1 (0x1)\n\tlibc.so.6 => /usr/lib/libc.so.6 (0x1)\n"),
        );
        let mut regs = vec![
            Regression::new(
                RegressionKind::FailedUnit,
                Severity::Red,
                "foo.service",
                "x",
            )
            .with_refs(vec![Ref::Unit("foo.service".into())]),
            Regression::new(RegressionKind::AppCrashed, Severity::Red, "mpv", "x")
                .with_refs(vec![Ref::Exe("mpv".into())]),
            Regression::new(RegressionKind::BootSlower, Severity::Warn, "rozruch", "x"),
        ];
        // glibc nie był aktualizowany — nie może być podejrzany.
        let sus = blame(
            &f,
            r,
            &mut regs,
            &[change("foo"), change("mpv"), change("zlib")],
        );
        assert_eq!(regs[0].suspects, ["foo 1-1 → 2-1"]);
        assert_eq!(regs[1].suspects, ["mpv 1-1 → 2-1", "zlib 1-1 → 2-1"]);
        assert!(regs[2].suspects.is_empty());
        let names: Vec<&str> = sus.iter().map(|s| s.pkg.as_str()).collect();
        assert_eq!(names, ["foo", "mpv", "zlib"]);
        assert_eq!(sus[0].change, "1-1 → 2-1");
        assert_eq!(f.count(&["ldd"]), 1);
    }

    #[test]
    fn nothing_to_blame_without_changes() {
        let f = FakeRunner::new();
        let mut regs = vec![Regression::new(
            RegressionKind::AppCrashed,
            Severity::Red,
            "x",
            "y",
        )];
        assert!(blame(&f, Path::new("/nonexistent"), &mut regs, &[]).is_empty());
        assert!(f.calls().is_empty());
    }
}
