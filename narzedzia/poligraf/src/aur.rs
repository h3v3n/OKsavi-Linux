//! AUR access: RPC v5 metadata, the package base git repository and `.SRCINFO` parsing.
//!
//! RPC `info` does not return `source=` entries, so sources always come from the `.SRCINFO` of
//! the cloned repository (the exact file `makepkg` will build from).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::fetch;

const AUR_URL: &str = "https://aur.archlinux.org";

/// The AUR, or `POLIGRAF_AUR_URL` (a mirror or a test server). Never used silently.
fn aur_url() -> String {
    match std::env::var("POLIGRAF_AUR_URL") {
        Ok(url) if !url.is_empty() => {
            let url = url.trim_end_matches('/').to_string();
            eprintln!(":: Uwaga: zamiast AUR używam {url} (POLIGRAF_AUR_URL)");
            url
        }
        _ => AUR_URL.to_string(),
    }
}

/// One package from the RPC `info` response.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AurInfo {
    pub name: String,
    pub package_base: String,
    pub version: String,
    /// `None` = orphaned package.
    pub maintainer: Option<String>,
    pub last_modified: i64,
}

#[derive(Debug, Deserialize)]
struct RpcResponse {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    results: Vec<AurInfo>,
}

pub fn http_client() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .user_agent(concat!("poligraf/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .build()
        .context("cannot create HTTP client")
}

/// Fetches RPC metadata for `names`. Names missing from the AUR are reported as an error.
pub fn fetch_info(client: &reqwest::blocking::Client, names: &[String]) -> Result<Vec<AurInfo>> {
    let query: Vec<(&str, &str)> = names.iter().map(|n| ("arg[]", n.as_str())).collect();
    let resp: RpcResponse = client
        .get(format!("{}/rpc/v5/info", aur_url()))
        .query(&query)
        .send()
        .context("AUR RPC request failed")?
        .error_for_status()
        .context("AUR RPC returned an HTTP error")?
        .json()
        .context("AUR RPC returned invalid JSON")?;
    if resp.kind == "error" {
        bail!("AUR RPC error: {}", resp.error.unwrap_or_default());
    }
    let missing: Vec<&String> = names
        .iter()
        .filter(|n| !resp.results.iter().any(|r| &r.name == *n))
        .collect();
    if !missing.is_empty() {
        bail!(
            "not found in the AUR: {}",
            missing
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    for info in &resp.results {
        validate_name(&info.package_base)?;
    }
    Ok(resp.results)
}

/// Package (base) names allowed by Arch packaging rules. Guards every path and URL built from them.
pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "@._+-".contains(c));
    if ok {
        Ok(())
    } else {
        Err(anyhow!("invalid package name: {name:?}"))
    }
}

fn git(args: &[&str], dir: Option<&Path>) -> Result<()> {
    let mut cmd = Command::new("git");
    if let Some(dir) = dir {
        cmd.arg("-C").arg(dir);
    }
    let status = cmd.args(args).status().context("cannot run git")?;
    if !status.success() {
        bail!("git {} failed ({status})", args.join(" "));
    }
    Ok(())
}

/// Clones or updates `https://aur.archlinux.org/<base>.git` into `cache/<base>` and returns its
/// path. The working tree is reset to the remote state and cleaned (old builds, stray files).
pub fn sync_repo(base: &str, cache: &Path) -> Result<PathBuf> {
    validate_name(base)?;
    let dir = cache.join(base);
    let url = format!("{}/{base}.git", aur_url());
    if dir.join(".git").is_dir() {
        let updated = git(&["fetch", "--quiet", "--depth", "1", &url], Some(&dir))
            .and_then(|_| git(&["reset", "--quiet", "--hard", "FETCH_HEAD"], Some(&dir)))
            .and_then(|_| git(&["clean", "--quiet", "-ffdx"], Some(&dir)));
        if updated.is_ok() {
            return Ok(dir);
        }
        std::fs::remove_dir_all(&dir)
            .with_context(|| format!("cannot remove broken clone {}", dir.display()))?;
    }
    std::fs::create_dir_all(cache)?;
    git(
        &[
            "clone",
            "--quiet",
            "--depth",
            "1",
            &url,
            &dir.to_string_lossy(),
        ],
        None,
    )?;
    Ok(dir)
}

/// The parts of `.SRCINFO` poligraf needs.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SrcInfo {
    pub pkgbase: String,
    pub pkgver: String,
    pub pkgrel: String,
    pub epoch: Option<String>,
    pub pkgnames: Vec<String>,
    /// `source` plus `source_<arch>` for the build architecture.
    pub sources: Vec<String>,
    /// Every `source*` line (all architectures) as `key = value`, for drift detection.
    pub all_sources: Vec<String>,
    /// Every checksum line (`sha256sums`, `b2sums_x86_64`, ...) as `key = value`.
    pub checksums: Vec<String>,
    /// Union of depends / makedepends / checkdepends of the base and every split package
    /// (all of them must be present for an offline `--nodeps` build).
    pub build_deps: Vec<String>,
}

impl SrcInfo {
    pub fn full_version(&self) -> String {
        match &self.epoch {
            Some(e) if !e.is_empty() => format!("{e}:{}-{}", self.pkgver, self.pkgrel),
            _ => format!("{}-{}", self.pkgver, self.pkgrel),
        }
    }
}

pub fn read_srcinfo(repo: &Path) -> Result<SrcInfo> {
    let text = std::fs::read_to_string(repo.join(".SRCINFO"))
        .with_context(|| format!("no .SRCINFO in {}", repo.display()))?;
    let info = parse_srcinfo(&text, std::env::consts::ARCH);
    if info.pkgbase.is_empty() || info.pkgnames.is_empty() {
        bail!(".SRCINFO in {} has no pkgbase / pkgname", repo.display());
    }
    Ok(info)
}

pub fn parse_srcinfo(text: &str, arch: &str) -> SrcInfo {
    let mut info = SrcInfo::default();
    let arch_source = format!("source_{arch}");
    let dep_keys: Vec<String> = ["depends", "makedepends", "checkdepends"]
        .iter()
        .flat_map(|k| [k.to_string(), format!("{k}_{arch}")])
        .collect();
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once(" = ") else {
            continue;
        };
        let value = value.trim().to_string();
        let k = key.trim();
        if k == "source" || k.starts_with("source_") {
            info.all_sources.push(format!("{k} = {value}"));
        }
        if is_checksum_key(k) {
            info.checksums.push(format!("{k} = {value}"));
        }
        match k {
            "pkgbase" => info.pkgbase = value,
            "pkgname" => info.pkgnames.push(value),
            "pkgver" => info.pkgver = value,
            "pkgrel" => info.pkgrel = value,
            "epoch" => info.epoch = Some(value),
            k if k == "source" || k == arch_source => info.sources.push(value),
            k if dep_keys.iter().any(|d| d == k) && !info.build_deps.contains(&value) => {
                info.build_deps.push(value);
            }
            _ => {}
        }
    }
    info
}

/// Non-git sources without any checksum (`SKIP` or missing in every checksum array): whoever
/// controls the server can swap such a file and the PKGBUILD does not change.
/// `source` and `source_<arch>` are matched with their own checksum arrays, by position.
pub fn unverified_sources(info: &SrcInfo, arch: &str) -> Vec<String> {
    let entries = |lines: &[String], want: &dyn Fn(&str) -> bool| -> Vec<(String, String)> {
        lines
            .iter()
            .filter_map(|l| l.split_once(" = "))
            .filter(|(k, _)| want(k))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let mut out = Vec::new();
    for suffix in [String::new(), format!("_{arch}")] {
        let sources = entries(&info.all_sources, &|k| k == format!("source{suffix}"));
        let mut sums: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (k, v) in entries(&info.checksums, &|k| {
            k.split_once("sums").is_some_and(|(_, rest)| rest == suffix)
        }) {
            sums.entry(k).or_default().push(v);
        }
        for (i, (_, source)) in sources.into_iter().enumerate() {
            let verified = sums
                .values()
                .any(|list| list.get(i).is_some_and(|v| v != "SKIP"));
            let git = matches!(fetch::classify(&source), Ok(fetch::Source::Git { .. }));
            if !verified && !git {
                out.push(source);
            }
        }
    }
    out
}

fn is_checksum_key(k: &str) -> bool {
    let base = k.split('_').next().unwrap_or(k);
    matches!(
        base,
        "md5sums"
            | "sha1sums"
            | "sha224sums"
            | "sha256sums"
            | "sha384sums"
            | "sha512sums"
            | "b2sums"
            | "cksums"
    )
}

/// Host of a `source=` entry, or `None` for local files.
/// Handles `name::url`, VCS prefixes (`git+https://`), user info, ports and `#fragment` / `?query`.
pub fn source_host(entry: &str) -> Option<String> {
    // `name::url`; the name is a file name, so a prefix with '/' means the `::` is inside the
    // URL itself (IPv6 literal such as `http://[::1]/`).
    let url = match entry.split_once("::") {
        Some((name, url)) if !name.contains('/') => url,
        _ => entry,
    };
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(v6) = host_port.strip_prefix('[') {
        v6.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// Differences in `source` / checksum fields between the committed `.SRCINFO` and the one
/// generated from the PKGBUILD. Any difference means the PKGBUILD builds something else
/// than what the metadata (and the AUR web page) shows.
pub fn srcinfo_mismatch(committed: &SrcInfo, generated: &SrcInfo) -> Vec<String> {
    let fields = |i: &SrcInfo| -> Vec<String> {
        i.all_sources.iter().chain(&i.checksums).cloned().collect()
    };
    let (c, g) = (fields(committed), fields(generated));
    let mut out: Vec<String> = g
        .iter()
        .filter(|l| !c.contains(l))
        .map(|l| format!("w PKGBUILD, brak w .SRCINFO: {l}"))
        .collect();
    out.extend(
        c.iter()
            .filter(|l| !g.contains(l))
            .map(|l| format!("w .SRCINFO, brak w PKGBUILD: {l}")),
    );
    if out.is_empty() && c != g {
        out.push("inna kolejność źródeł lub sum kontrolnych niż w .SRCINFO".into());
    }
    out
}

/// Where the sources come from: the host, and on forges that host everyone also the owner
/// (`github.com/owner`). `github.com` alone says nothing about who wrote the code.
pub fn source_domains(sources: &[String]) -> BTreeSet<String> {
    sources.iter().filter_map(|s| source_origin(s)).collect()
}

const SHARED_HOSTS: &[&str] = &[
    "github.com",
    "raw.githubusercontent.com",
    "codeload.github.com",
    "gist.github.com",
    "gist.githubusercontent.com",
    "gitlab.com",
    "codeberg.org",
    "bitbucket.org",
    "git.sr.ht",
    "gitea.com",
    "framagit.org",
    "salsa.debian.org",
    "gitlab.freedesktop.org",
    "gitlab.gnome.org",
    "launchpad.net",
    "sourceforge.net",
    "downloads.sourceforge.net",
    "registry.npmjs.org",
    "aur.archlinux.org",
    "huggingface.co",
    "archive.org",
];

fn source_origin(entry: &str) -> Option<String> {
    let host = source_host(entry)?;
    if !SHARED_HOSTS.contains(&host.as_str()) && !host.ends_with(".dl.sourceforge.net") {
        return Some(host);
    }
    let (_, rest) = entry.split_once("://")?;
    let path = rest.split(['?', '#']).next()?;
    let mut segments = path.split('/').skip(1).filter(|s| !s.is_empty());
    let Some(mut owner) = segments.next() else {
        return Some(host);
    };
    // sourceforge.net/project/<name>/..., archive.org/download/<item>/...
    if ["project", "projects", "p", "download"].contains(&owner) {
        owner = segments.next().unwrap_or(owner);
    }
    Some(format!("{host}/{}", owner.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRCINFO: &str = "\
pkgbase = demo
\tpkgdesc = demo split package
\tpkgver = 1.2.3
\tpkgrel = 2
\tepoch = 1
\tarch = x86_64
\tmakedepends = cargo
\tdepends = glibc
\tsource = demo-1.2.3.tar.gz::https://github.com/demo/demo/archive/v1.2.3.tar.gz
\tsource = local.patch
\tsource_x86_64 = https://cdn.Example.org/bin/demo-x86_64
\tsource_aarch64 = https://arm.example.net/demo-aarch64
\tcheckdepends_x86_64 = python

pkgname = demo
\tdepends = openssl

pkgname = demo-docs
";

    #[test]
    fn parses_split_package_and_arch_specific_fields() {
        let info = parse_srcinfo(SRCINFO, "x86_64");
        assert_eq!(info.pkgbase, "demo");
        assert_eq!(info.pkgnames, vec!["demo", "demo-docs"]);
        assert_eq!(info.full_version(), "1:1.2.3-2");
        assert_eq!(
            info.sources.len(),
            3,
            "aarch64 source must be skipped: {:?}",
            info.sources
        );
        assert_eq!(info.build_deps, vec!["cargo", "glibc", "python", "openssl"]);
    }

    #[test]
    fn extracts_hosts_from_source_entries() {
        assert_eq!(
            source_host("x.tar.gz::https://github.com/a/b.tar.gz").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            source_host("git+https://user@GitLab.com:8443/a/b.git#tag=v1").as_deref(),
            Some("gitlab.com")
        );
        assert_eq!(
            source_host("svn+ssh://svn.example.org/repo?rev=3").as_deref(),
            Some("svn.example.org")
        );
        assert_eq!(source_host("http://[::1]:8080/x").as_deref(), Some("::1"));
        assert_eq!(source_host("local.patch"), None);
        assert_eq!(source_host("name::local.patch"), None);
    }

    #[test]
    fn domains_are_a_deduplicated_set() {
        let info = parse_srcinfo(SRCINFO, "x86_64");
        let domains: Vec<String> = source_domains(&info.sources).into_iter().collect();
        assert_eq!(domains, vec!["cdn.example.org", "github.com/demo"]);
    }

    const PKGBUILD_SRCINFO: &str = "\
pkgbase = demo
\tpkgver = 1.2.3
\tpkgrel = 2
\tsource = https://github.com/demo/demo/archive/v1.2.3.tar.gz
\tsha256sums = aaaa

pkgname = demo
";

    #[test]
    fn detects_source_and_checksum_drift() {
        let committed = parse_srcinfo(PKGBUILD_SRCINFO, "x86_64");
        assert!(srcinfo_mismatch(&committed, &committed).is_empty());

        let evil_src = PKGBUILD_SRCINFO.replace("github.com/demo", "evil.example/demo");
        let d = srcinfo_mismatch(&committed, &parse_srcinfo(&evil_src, "x86_64"));
        assert!(d.iter().any(|l| l.contains("evil.example")), "{d:?}");

        let evil_sum = PKGBUILD_SRCINFO.replace("sha256sums = aaaa", "sha256sums = SKIP");
        let d = srcinfo_mismatch(&committed, &parse_srcinfo(&evil_sum, "x86_64"));
        assert!(d.iter().any(|l| l.contains("sha256sums")), "{d:?}");

        let extra = PKGBUILD_SRCINFO.replace(
            "\tsha256sums = aaaa",
            "\tsource_x86_64 = https://cdn.evil.example/x\n\tsha256sums = aaaa\n\tb2sums_x86_64 = bb",
        );
        let d = srcinfo_mismatch(&committed, &parse_srcinfo(&extra, "x86_64"));
        assert!(d.iter().any(|l| l.contains("cdn.evil.example")), "{d:?}");
        assert!(d.iter().any(|l| l.contains("b2sums_x86_64")), "{d:?}");
    }

    #[test]
    fn rejects_unsafe_names() {
        assert!(validate_name("yay-bin").is_ok());
        assert!(validate_name("lib32-foo++").is_ok());
        assert!(validate_name("../etc").is_err());
        assert!(validate_name("foo/bar").is_err());
        assert!(validate_name("-rf").is_err());
        assert!(validate_name("").is_err());
    }

    #[test]
    fn another_owner_on_the_same_forge_is_a_new_source() {
        let d = |url: &str| source_domains(&[url.to_string()]);
        for (old, new) in [
            (
                "https://github.com/legit/app/archive/v1.tar.gz",
                "https://github.com/evil/app/archive/v2.tar.gz",
            ),
            (
                "app::git+https://gitlab.com/legit/app.git#tag=1",
                "app::git+https://gitlab.com/evil/app.git#tag=2",
            ),
            (
                "https://raw.githubusercontent.com/legit/app/1/x",
                "https://raw.githubusercontent.com/evil/app/1/x",
            ),
            (
                "https://downloads.sourceforge.net/project/legit/a.tgz",
                "https://downloads.sourceforge.net/project/evil/a.tgz",
            ),
        ] {
            assert_ne!(d(old), d(new), "{new} wygląda jak ten sam nadawca co {old}");
        }
        // Ta sama paczka, nowa wersja: bez alarmu. Właściciel na GitHubie bez rozróżniania wielkości liter.
        assert_eq!(
            d("https://github.com/Legit/app/archive/v1.tar.gz"),
            d("https://github.com/legit/app/releases/download/v2/a.tgz")
        );
        assert_eq!(d("https://e.org/a/1"), d("https://e.org/b/2"));
    }

    #[test]
    fn sources_without_checksums() {
        let info = |text: &str| parse_srcinfo(text, "x86_64");
        let found = |text: &str| unverified_sources(&info(text), "x86_64");
        // SKIP: http and local are reported, git is not.
        assert_eq!(
            found(
                "source = https://a.test/x.tar\nsource = git+https://a.test/r.git\n\
                 source = local.patch\nsource = https://a.test/ok.tar\n\
                 sha256sums = SKIP\nsha256sums = SKIP\nsha256sums = SKIP\nsha256sums = abc\n"
            ),
            ["https://a.test/x.tar", "local.patch"]
        );
        // One real checksum in any array is enough.
        assert!(found("source = https://a.test/x\nsha256sums = SKIP\nb2sums = abc\n").is_empty());
        // Architecture arrays are matched with their own checksums; other architectures ignored.
        assert_eq!(
            found(
                "source = a\nsource_x86_64 = https://a.test/bin\nsource_aarch64 = https://a.test/arm\n\
                 sha256sums = abc\nsha256sums_x86_64 = SKIP\nsha256sums_aarch64 = SKIP\n"
            ),
            ["https://a.test/bin"]
        );
        // No checksum at all.
        assert_eq!(found("source = https://a.test/x\n"), ["https://a.test/x"]);
    }
}
