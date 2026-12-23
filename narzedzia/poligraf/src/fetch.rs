//! Downloading sources without running any PKGBUILD code.
//!
//! makepkg cannot download "with network for the download only": before downloading it
//! `source`s the PKGBUILD, so top-level PKGBUILD code (and `pkgver()` with VCS sources) would
//! run with network access. Poligraf therefore downloads the `source=` entries of the
//! `.SRCINFO` generated offline itself, under the names makepkg expects (`get_filename` from
//! libmakepkg), into a
//! private cache copied to `SRCDEST`. Afterwards `makepkg --verifysource --holdver` runs in the
//! sandbox **without** network: it only finds the files, verifies the checksums and stops.
//!
//! Supported: `http(s)://` files and `git` repositories (`git+https://…`, `git://…`).
//! Other VCS (svn, hg, bzr, fossil) and ftp are refused with an explanation.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};

#[derive(Debug, PartialEq, Eq)]
pub enum Source {
    /// A file from the package repository (no `://`); makepkg finds it in startdir.
    Local(String),
    /// A file downloaded over http(s), stored as `SRCDEST/<name>`.
    File { url: String, name: String },
    /// A git repository, stored as a bare mirror in `SRCDEST/<dir>`.
    Git { url: String, dir: String },
}

/// A name that is safe to join to `SRCDEST`: one normal path component.
fn checked_name(name: &str, entry: &str) -> Result<String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        bail!("niebezpieczna nazwa pliku źródłowego {name:?} we wpisie {entry:?}");
    }
    Ok(name.to_string())
}

/// Interprets one `source=` entry the way makepkg does (`get_protocol`, `get_url`,
/// `get_filename`).
pub fn classify(entry: &str) -> Result<Source> {
    let (alias, url) = match entry.split_once("::") {
        Some((name, url)) => (Some(name), url),
        None => (None, entry),
    };
    let Some((scheme, _)) = url.split_once("://") else {
        return Ok(Source::Local(checked_name(alias.unwrap_or(url), entry)?));
    };
    let proto = scheme.split('+').next().unwrap_or(scheme);
    match proto {
        "http" | "https" => {
            let name = alias.unwrap_or_else(|| url.rsplit('/').next().unwrap_or(""));
            Ok(Source::File {
                url: url.to_string(),
                name: checked_name(name, entry)?,
            })
        }
        "git" => {
            // get_url strips `git+`; the clone URL loses `#fragment` and `?query`.
            let clean = url.strip_prefix("git+").unwrap_or(url);
            let clean = clean.split(['#', '?']).next().unwrap_or(clean);
            let dir = match alias {
                Some(name) => name.to_string(),
                None => {
                    let base = clean.trim_end_matches('/');
                    let base = base.rsplit('/').next().unwrap_or("");
                    match base.find(".git") {
                        Some(i) => base[..i].to_string(),
                        None => base.to_string(),
                    }
                }
            };
            Ok(Source::Git {
                url: clean.to_string(),
                dir: checked_name(&dir, entry)?,
            })
        }
        other => bail!(
            "źródło {entry:?}: protokół {other:?} nie jest obsługiwany przez poligraf \
             (pobieranie odbywa się poza makepkg, żeby kod PKGBUILD nie dostał sieci)"
        ),
    }
}

/// git with only network transports allowed: no `ext::` (runs commands), no `file://`.
fn git() -> Command {
    let mut cmd = Command::new("git");
    cmd.env("GIT_ALLOW_PROTOCOL", "https:http:git")
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn fetch_git(url: &str, dest: &Path) -> Result<()> {
    if dest.join("HEAD").is_file() {
        let out = git()
            .arg(format!("--git-dir={}", dest.display()))
            .args(["config", "--get", "remote.origin.url"])
            .output()
            .context("cannot run git")?;
        if String::from_utf8_lossy(&out.stdout).trim() == url {
            let status = git()
                .arg(format!("--git-dir={}", dest.display()))
                .args(["fetch", "--all", "-p"])
                .status()
                .context("cannot run git fetch")?;
            if !status.success() {
                bail!("git fetch {url} nie powiodło się");
            }
            return Ok(());
        }
        // Another repository under the same name: start over.
        std::fs::remove_dir_all(dest)?;
    }
    let status = git()
        .args(["clone", "--origin=origin", "--mirror", "--"])
        .arg(url)
        .arg(dest)
        .status()
        .context("cannot run git clone")?;
    if !status.success() {
        bail!("git clone {url} nie powiodło się");
    }
    Ok(())
}

fn fetch_file(url: &str, dest: &Path) -> Result<()> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(None)
        .user_agent(concat!("poligraf/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let mut resp = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .with_context(|| format!("pobieranie {url}"))?;
    let part = dest.with_extension("poligraf-part");
    let mut file = std::fs::File::create(&part)?;
    resp.copy_to(&mut file)
        .with_context(|| format!("pobieranie {url}"))?;
    file.sync_all()?;
    std::fs::rename(&part, dest)?;
    Ok(())
}

/// Downloads every source not yet present into `srcdest`. Local files must exist in `repo`.
pub fn fetch_all(sources: &[String], repo: &Path, srcdest: &Path) -> Result<()> {
    for entry in sources {
        match classify(entry)? {
            Source::Local(name) => {
                if !repo.join(&name).exists() {
                    bail!("brak lokalnego pliku źródłowego {name:?} w repozytorium paczki");
                }
            }
            Source::File { url, name } => {
                // makepkg uses a file from startdir first, then from SRCDEST.
                if repo.join(&name).is_file() || srcdest.join(&name).is_file() {
                    continue;
                }
                println!("   -> {name}");
                fetch_file(&url, &srcdest.join(&name))?;
            }
            Source::Git { url, dir } => {
                println!("   -> {dir} (git)");
                fetch_git(&url, &srcdest.join(&dir))?;
            }
        }
    }
    Ok(())
}

/// Copies the downloaded entries from the cache into the build's `SRCDEST`. Real copies, not
/// hard links: the sandbox may write to `srcdest`, never to the cache.
pub fn copy_all(sources: &[String], cache: &Path, srcdest: &Path) -> Result<()> {
    for entry in sources {
        let name = match classify(entry)? {
            Source::Local(_) => continue,
            Source::File { name, .. } => name,
            Source::Git { dir, .. } => dir,
        };
        let from = cache.join(&name);
        // Absent = a file of that name in the package repository is used instead. Present in
        // srcdest = the same name listed twice.
        if !from.exists() || srcdest.join(&name).exists() {
            continue;
        }
        let status = Command::new("cp")
            .args(["-a", "--reflink=auto", "--"])
            .args([&from, &srcdest.join(&name)])
            .status()
            .context("cannot run cp")?;
        if !status.success() {
            bail!("nie udało się skopiować źródła {name:?}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(url: &str, name: &str) -> Source {
        Source::File {
            url: url.into(),
            name: name.into(),
        }
    }

    #[test]
    fn names_follow_makepkg() {
        assert_eq!(
            classify("https://e.org/a/foo-1.tar.gz").unwrap(),
            file("https://e.org/a/foo-1.tar.gz", "foo-1.tar.gz")
        );
        assert_eq!(
            classify("bar.tgz::https://e.org/dl?id=3").unwrap(),
            file("https://e.org/dl?id=3", "bar.tgz")
        );
        assert_eq!(
            classify("git+https://github.com/x/proj.git#tag=v1").unwrap(),
            Source::Git {
                url: "https://github.com/x/proj.git".into(),
                dir: "proj".into()
            }
        );
        assert_eq!(
            classify("src::git+https://github.com/x/proj/").unwrap(),
            Source::Git {
                url: "https://github.com/x/proj/".into(),
                dir: "src".into()
            }
        );
        assert_eq!(
            classify("fix.patch").unwrap(),
            Source::Local("fix.patch".into())
        );
    }

    #[test]
    fn hostile_names_and_protocols_are_refused() {
        for entry in [
            "../../.bashrc::https://e.org/x",
            "a/b::https://e.org/x",
            "https://e.org/",
            "..::git+https://e.org/x",
            "svn+https://e.org/repo",
            "ftp://e.org/x.tar",
            "file:///etc/shadow",
            "../outside",
        ] {
            assert!(classify(entry).is_err(), "{entry} powinno zostać odrzucone");
        }
    }

    #[test]
    fn git_only_allows_network_transports() {
        let cmd = git();
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(
            envs.iter().any(
                |(k, v)| *k == "GIT_ALLOW_PROTOCOL" && v.is_some_and(|v| v == "https:http:git")
            )
        );
    }
}
