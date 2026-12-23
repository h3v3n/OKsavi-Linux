//! Bezstratny, liniowy CST dla formatów INI/systemd/pacman.conf,
//! `sshd_config`, `klucz wartość` oraz przypisań powłoki.
//!
//! Dokument to lista linii logicznych (w formacie powłoki jedna linia
//! logiczna może obejmować wiele fizycznych, np. wieloliniowe tablice).
//! Każda linia zachowuje swój dokładny tekst, a klasyfikacja jest tylko
//! nakładką. Edycje podmieniają tekst pojedynczych linii, po czym dokument
//! jest ponownie klasyfikowany.
//!
//! Rozpoznawane są też *wyłączone* wpisy i sekcje – zakomentowane wartości
//! domyślne w stylu `#Color`, `#Port 22`, `#[multilib]`. Włączenie klucza
//! odkomentowuje taką linię w miejscu zamiast dopisywać nową na końcu.

use anyhow::{Result, bail};

use super::{Document, Entries, Format};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Trivia,
    Header(String),
    DisabledHeader(String),
    Entry { key: String, value: String },
    Disabled { key: String, value: String },
}

pub trait Dialect {
    /// Klasyfikacja linii, która nie jest komentarzem.
    fn classify_live(&self, text: &str) -> Kind;
    fn is_comment(&self, trimmed: &str) -> bool {
        trimmed.starts_with('#')
    }
    /// Czy linia rozpoczyna wpis, który może mieć kontynuację.
    fn starts_entry(&self, _line: &str) -> bool {
        false
    }
    /// Czy zebrana dotąd linia logiczna jest niedomknięta.
    fn continues(&self, _logical: &str) -> bool {
        false
    }
    fn has_sections(&self) -> bool {
        false
    }
    fn header_text(&self, section: &str) -> String {
        section.to_string()
    }
}

#[derive(Debug, Clone)]
struct Line {
    text: String,
    kind: Kind,
    section: String,
}

#[derive(Debug, Clone)]
pub struct LineDoc<D> {
    dialect: D,
    lines: Vec<Line>,
}

/// Tekst linii bez końcowego `\n` / `\r\n`.
fn body(text: &str) -> &str {
    let t = text.strip_suffix('\n').unwrap_or(text);
    t.strip_suffix('\r').unwrap_or(t)
}

pub(crate) fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Klucz, który może wystąpić w zakomentowanej wartości domyślnej.
fn is_ident(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || "_.-@:".contains(c))
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && !key
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '[' | ']' | '#' | ';' | '"' | '\''))
}

fn classify<D: Dialect>(d: &D, text: &str) -> Kind {
    let t = text.trim_start();
    if t.trim_end().is_empty() {
        return Kind::Trivia;
    }
    if d.is_comment(t) {
        // Znaki komentarza są jednobajtowe (ASCII).
        let rest = &t[1..];
        if rest.is_empty() || rest.starts_with(char::is_whitespace) || d.is_comment(rest) {
            return Kind::Trivia;
        }
        return match d.classify_live(rest) {
            Kind::Entry { key, value } if is_ident(&key) => Kind::Disabled { key, value },
            Kind::Header(s) => Kind::DisabledHeader(s),
            _ => Kind::Trivia,
        };
    }
    d.classify_live(text)
}

fn parse_lines<D: Dialect>(d: &D, text: &str) -> Vec<Line> {
    let phys: Vec<&str> = text.split_inclusive('\n').collect();
    let mut lines = Vec::with_capacity(phys.len());
    let mut section = String::new();
    let mut i = 0;
    while i < phys.len() {
        let mut buf = phys[i].to_string();
        i += 1;
        if d.starts_entry(body(&buf)) {
            while i < phys.len() && d.continues(body(&buf)) {
                buf.push_str(phys[i]);
                i += 1;
            }
        }
        let kind = classify(d, body(&buf));
        if let Kind::Header(s) = &kind {
            section = s.clone();
        }
        lines.push(Line {
            text: buf,
            kind,
            section: section.clone(),
        });
    }
    lines
}

/// Zakomentuj wpis: `#` po wcięciu pierwszej linii, `#` na początku kolejnych.
fn comment_out(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if i == 0 {
            let indent = line.len() - line.trim_start().len();
            out.push_str(&line[..indent]);
            out.push('#');
            out.push_str(&line[indent..]);
        } else {
            out.push('#');
            out.push_str(line);
        }
    }
    out
}

fn uncomment(text: &str) -> String {
    let indent = text.len() - text.trim_start().len();
    let rest = &text[indent..];
    match rest.strip_prefix('#').or_else(|| rest.strip_prefix(';')) {
        Some(r) => format!("{}{}", &text[..indent], r),
        None => text.to_string(),
    }
}

fn with_nl(raw: &str) -> String {
    format!("{raw}\n")
}

impl<D: Dialect> LineDoc<D> {
    pub fn parse(dialect: D, text: &str) -> Self {
        let lines = parse_lines(&dialect, text);
        Self { dialect, lines }
    }

    fn render_text(&self) -> String {
        self.lines.iter().map(|l| l.text.as_str()).collect()
    }

    fn reparse(&mut self) {
        let text = self.render_text();
        self.lines = parse_lines(&self.dialect, &text);
    }

    fn split_key<'k>(&self, key: &'k [String]) -> Result<(&'k str, &'k str)> {
        match (self.dialect.has_sections(), key) {
            (true, [s, k]) => Ok((s, k)),
            (false, [k]) => Ok(("", k)),
            _ => bail!("nieprawidłowa ścieżka klucza {key:?}"),
        }
    }

    fn is_entry(line: &Line, section: &str, key: &str) -> bool {
        line.section == section && matches!(&line.kind, Kind::Entry { key: k, .. } if k == key)
    }

    /// Zakres linii „należących” do sekcji: od nagłówka do następnego nagłówka
    /// (również wyłączonego, np. `#[core-testing]` w pacman.conf).
    fn range(&self, section: &str) -> Option<(usize, usize)> {
        let (start, from) = if section.is_empty() {
            (0, 0)
        } else {
            let h = self
                .lines
                .iter()
                .position(|l| matches!(&l.kind, Kind::Header(s) if s == section))?;
            (h, h + 1)
        };
        let end = self.lines[from..]
            .iter()
            .position(|l| matches!(l.kind, Kind::Header(_) | Kind::DisabledHeader(_)))
            .map_or(self.lines.len(), |p| p + from);
        Some((start, end))
    }

    fn value_of(&self, raw: &str) -> Option<String> {
        match self.dialect.classify_live(raw) {
            Kind::Entry { value, .. } => Some(value),
            _ => None,
        }
    }

    fn ensure_trailing_newline(&mut self) {
        if let Some(last) = self.lines.last_mut()
            && !last.text.ends_with('\n')
        {
            last.text.push('\n');
        }
    }

    fn push_raw(&mut self, text: String) {
        self.lines.push(Line {
            text,
            kind: Kind::Trivia,
            section: String::new(),
        });
    }

    fn ensure_section(&mut self, section: &str) {
        if !self.dialect.has_sections() || section.is_empty() || self.range(section).is_some() {
            return;
        }
        if let Some(idx) = self
            .lines
            .iter()
            .position(|l| matches!(&l.kind, Kind::DisabledHeader(s) if s == section))
        {
            self.lines[idx].text = uncomment(&self.lines[idx].text);
        } else {
            self.ensure_trailing_newline();
            if self.lines.last().is_some_and(|l| !l.text.trim().is_empty()) {
                self.push_raw("\n".into());
            }
            let header = self.dialect.header_text(section);
            self.push_raw(with_nl(&header));
        }
        self.reparse();
    }

    fn insertion_point(
        &self,
        section: &str,
        after: Option<&[String]>,
        start: usize,
        end: usize,
    ) -> usize {
        if let Some(after) = after
            && let Ok((s, k)) = self.split_key(after)
            && s == section
            && let Some(pos) = self
                .lines
                .iter()
                .rposition(|l| Self::is_entry(l, section, k))
        {
            return pos + 1;
        }
        let last_content = (start..end).rev().find(|&i| {
            matches!(
                &self.lines[i].kind,
                Kind::Entry { .. } | Kind::Disabled { .. }
            ) || matches!(&self.lines[i].kind, Kind::Header(s) if s == section)
        });
        match last_content {
            Some(i) => i + 1,
            None => end,
        }
    }
}

impl<D: Dialect> Document for LineDoc<D> {
    fn entries(&self) -> Entries {
        let mut map = Entries::new();
        for line in &self.lines {
            if let Kind::Entry { key, value } = &line.kind {
                let path = if self.dialect.has_sections() {
                    vec![line.section.clone(), key.clone()]
                } else {
                    vec![key.clone()]
                };
                let e = map.entry(path).or_default();
                e.norm.push(value.clone());
                e.raw.push(body(&line.text).to_string());
            }
        }
        map
    }

    fn set(&mut self, key: &[String], raws: &[String], after: Option<&[String]>) -> Result<()> {
        let (section, k) = self.split_key(key)?;
        let occ: Vec<usize> = (0..self.lines.len())
            .filter(|&i| Self::is_entry(&self.lines[i], section, k))
            .collect();

        if !occ.is_empty() {
            if raws.is_empty() {
                return self.remove(key);
            }
            if occ.len() == raws.len() {
                for (&idx, raw) in occ.iter().zip(raws) {
                    self.lines[idx].text = with_nl(raw);
                }
            } else {
                self.lines[occ[0]].text = with_nl(&raws.join("\n"));
                for &idx in occ[1..].iter().rev() {
                    self.lines.remove(idx);
                }
            }
            self.reparse();
            return Ok(());
        }
        if raws.is_empty() {
            return Ok(());
        }

        self.ensure_trailing_newline();
        self.ensure_section(section);
        let Some((start, end)) = self.range(section) else {
            bail!("nie udało się utworzyć sekcji `{section}`");
        };

        // Zakomentowane wartości domyślne tego klucza w obrębie sekcji.
        let disabled: Vec<usize> = (start..end)
            .filter(|&i| matches!(&self.lines[i].kind, Kind::Disabled { key: dk, .. } if dk == k))
            .collect();
        let mut used = vec![false; disabled.len()];
        let mut pending: Vec<&String> = Vec::new();
        let mut last_replaced: Option<usize> = None;

        for raw in raws {
            let value = self.value_of(raw);
            let hit = disabled.iter().enumerate().position(|(j, &i)| {
                !used[j]
                    && matches!(&self.lines[i].kind,
                        Kind::Disabled { value: dv, .. } if Some(dv) == value.as_ref())
            });
            match hit {
                Some(j) => {
                    used[j] = true;
                    let i = disabled[j];
                    self.lines[i].text = with_nl(raw);
                    last_replaced = Some(last_replaced.map_or(i, |p| p.max(i)));
                }
                None => pending.push(raw),
            }
        }

        if !pending.is_empty() {
            let at = if let Some(p) = last_replaced {
                p + 1
            } else if let Some(j) = used.iter().position(|u| !u) {
                // Użytkownik odkomentował wartość domyślną i ją zmienił.
                let i = disabled[j];
                self.lines[i].text = with_nl(pending.remove(0));
                i + 1
            } else {
                self.insertion_point(section, after, start, end)
            };
            let new_lines = pending.into_iter().map(|raw| Line {
                text: with_nl(raw),
                kind: Kind::Trivia,
                section: String::new(),
            });
            self.lines.splice(at..at, new_lines);
        }
        self.reparse();
        Ok(())
    }

    fn remove(&mut self, key: &[String]) -> Result<()> {
        let (section, k) = self.split_key(key)?;
        for i in 0..self.lines.len() {
            if Self::is_entry(&self.lines[i], section, k) {
                self.lines[i].text = comment_out(&self.lines[i].text);
            }
        }
        self.reparse();
        Ok(())
    }

    fn render(&self) -> String {
        self.render_text()
    }
}

// ───────────────────────────── dialekty ─────────────────────────────

/// INI / systemd / pacman.conf.
#[derive(Debug, Clone, Copy)]
pub struct Ini;

impl Dialect for Ini {
    fn classify_live(&self, text: &str) -> Kind {
        let t = text.trim();
        if let Some(inner) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            return Kind::Header(inner.trim().to_string());
        }
        if let Some((k, v)) = t.split_once('=') {
            let k = k.trim();
            return if valid_key(k) {
                Kind::Entry {
                    key: k.to_string(),
                    value: collapse_ws(v),
                }
            } else {
                Kind::Trivia
            };
        }
        if valid_key(t) {
            Kind::Entry {
                key: t.to_string(),
                value: String::new(),
            }
        } else {
            Kind::Trivia
        }
    }

    fn is_comment(&self, t: &str) -> bool {
        t.starts_with('#') || t.starts_with(';')
    }

    fn has_sections(&self) -> bool {
        true
    }

    fn header_text(&self, section: &str) -> String {
        format!("[{section}]")
    }
}

/// `Klucz wartość` / `klucz = wartość`, opcjonalnie z blokami jako sekcjami.
#[derive(Debug, Clone, Copy)]
pub struct KeyValue {
    case_insensitive: bool,
    section_keywords: &'static [&'static str],
}

impl KeyValue {
    pub const PLAIN: KeyValue = KeyValue {
        case_insensitive: false,
        section_keywords: &[],
    };
    pub const SSHD: KeyValue = KeyValue {
        case_insensitive: true,
        section_keywords: &["match", "host"],
    };
}

impl Dialect for KeyValue {
    fn classify_live(&self, text: &str) -> Kind {
        let t = text.trim();
        let end = t
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(t.len());
        let key = &t[..end];
        if !valid_key(key) {
            return Kind::Trivia;
        }
        let rest = t[end..].trim_start();
        let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
        let lower = key.to_ascii_lowercase();
        if self.section_keywords.contains(&lower.as_str()) {
            let mut kw = lower.clone();
            kw[..1].make_ascii_uppercase();
            return Kind::Header(format!("{kw} {}", collapse_ws(rest)).trim_end().to_string());
        }
        Kind::Entry {
            key: if self.case_insensitive {
                lower
            } else {
                key.to_string()
            },
            value: collapse_ws(rest),
        }
    }

    fn has_sections(&self) -> bool {
        !self.section_keywords.is_empty()
    }
}

/// Przypisania zmiennych powłoki, z wieloliniowymi tablicami i napisami.
#[derive(Debug, Clone, Copy)]
pub struct Shell;

/// `[export ]NAZWA=reszta` → `(NAZWA, reszta)`.
fn shell_assign(text: &str) -> Option<(&str, &str)> {
    let t = text.trim_start();
    let t = match t.strip_prefix("export") {
        Some(r) if r.starts_with([' ', '\t']) => r.trim_start(),
        _ => t,
    };
    let end = t.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
    let name = &t[..end];
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some((name, t[end..].strip_prefix('=')?))
}

/// Usuwa komentarze spoza cudzysłowów i mówi, czy wartość jest niedomknięta
/// (otwarty cudzysłów, nawias lub kontynuacja `\`).
fn scan_shell(value: &str) -> (String, bool) {
    let mut out = String::with_capacity(value.len());
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut prev_ws = false;
    let mut trailing_backslash = false;
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                out.push(c);
                if c == '\'' {
                    quote = None;
                }
            }
            Some(_) => {
                out.push(c);
                if c == '\\' {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                } else if c == '"' {
                    quote = None;
                }
            }
            None => match c {
                '\\' => match chars.next() {
                    Some('\n') => out.push(' '),
                    Some(n) => {
                        out.push(c);
                        out.push(n);
                    }
                    None => trailing_backslash = true,
                },
                '\'' | '"' => {
                    quote = Some(c);
                    out.push(c);
                }
                '(' => {
                    depth += 1;
                    out.push(c);
                }
                ')' => {
                    depth -= 1;
                    out.push(c);
                }
                '#' if prev_ws => {
                    while chars.peek().is_some_and(|&n| n != '\n') {
                        chars.next();
                    }
                }
                _ => out.push(c),
            },
        }
        prev_ws = quote.is_none() && c.is_whitespace();
    }
    (out, quote.is_some() || depth > 0 || trailing_backslash)
}

impl Dialect for Shell {
    fn classify_live(&self, text: &str) -> Kind {
        match shell_assign(text) {
            Some((name, value)) => Kind::Entry {
                key: name.to_string(),
                value: collapse_ws(&scan_shell(value).0),
            },
            None => Kind::Trivia,
        }
    }

    fn starts_entry(&self, line: &str) -> bool {
        shell_assign(line).is_some()
    }

    fn continues(&self, logical: &str) -> bool {
        shell_assign(logical).is_some_and(|(_, v)| scan_shell(v).1)
    }
}

// ─────────────────────────── rozpoznawanie ───────────────────────────

fn fully_parsed<D: Dialect>(d: &D, content: &str, need_header: bool) -> bool {
    let mut entries = 0;
    let mut headers = 0;
    for line in parse_lines(d, content) {
        match &line.kind {
            Kind::Entry { .. } => entries += 1,
            Kind::Header(_) => headers += 1,
            Kind::Trivia => {
                let t = body(&line.text).trim();
                if !(t.is_empty() || d.is_comment(t)) {
                    return false;
                }
            }
            _ => {}
        }
    }
    entries > 0 && (!need_header || headers > 0)
}

/// Rozpoznanie formatu po treści dla plików o nieznanej nazwie.
pub fn sniff(content: &str) -> Option<Format> {
    if fully_parsed(&Shell, content, false) {
        return Some(Format::Shell);
    }
    if fully_parsed(&Ini, content, true) {
        return Some(Format::Ini);
    }
    let all_eq = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .all(|l| l.contains('='));
    if all_eq && fully_parsed(&KeyValue::PLAIN, content, false) {
        return Some(Format::KeyValue);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    fn s(v: &[&str]) -> Vec<String> {
        k(v)
    }

    pub(crate) const PACMAN: &str = "\
#
# /etc/pacman.conf
#
[options]
#RootDir     = /
HoldPkg     = pacman glibc
Architecture = auto
#Color
#NoProgressBar
CheckSpace
#ParallelDownloads = 5

SigLevel    = Required DatabaseOptional

#[core-testing]
#Include = /etc/pacman.d/mirrorlist

[core]
Include = /etc/pacman.d/mirrorlist

#[multilib]
#Include = /etc/pacman.d/mirrorlist
";

    #[test]
    fn ini_roundtrip_and_entries() {
        let doc = LineDoc::parse(Ini, PACMAN);
        assert_eq!(doc.render(), PACMAN);
        let e = doc.entries();
        assert_eq!(e[&k(&["options", "HoldPkg"])].norm, s(&["pacman glibc"]));
        assert_eq!(e[&k(&["options", "CheckSpace"])].norm, s(&[""]));
        assert!(!e.contains_key(&k(&["options", "Color"])));
        assert_eq!(
            e[&k(&["core", "Include"])].norm,
            s(&["/etc/pacman.d/mirrorlist"])
        );
        assert_eq!(e.len(), 5);
    }

    #[test]
    fn ini_set_uncomments_disabled_default_in_place() {
        let mut doc = LineDoc::parse(Ini, PACMAN);
        doc.set(&k(&["options", "Color"]), &s(&["Color"]), None)
            .unwrap();
        doc.set(
            &k(&["options", "ParallelDownloads"]),
            &s(&["ParallelDownloads = 10"]),
            None,
        )
        .unwrap();
        let out = doc.render();
        assert!(out.contains("CheckSpace\nParallelDownloads = 10\n\nSigLevel"));
        assert!(out.contains("Architecture = auto\nColor\n#NoProgressBar"));
        assert!(!out.contains("#Color"));
    }

    #[test]
    fn ini_set_new_key_goes_after_hint_or_section_end() {
        let mut doc = LineDoc::parse(Ini, PACMAN);
        doc.set(
            &k(&["options", "ILoveCandy"]),
            &s(&["ILoveCandy"]),
            Some(&k(&["options", "HoldPkg"])),
        )
        .unwrap();
        doc.set(
            &k(&["options", "VerbosePkgLists"]),
            &s(&["VerbosePkgLists"]),
            None,
        )
        .unwrap();
        let out = doc.render();
        assert!(out.contains("HoldPkg     = pacman glibc\nILoveCandy\nArchitecture"));
        // Koniec sekcji = ostatni wpis przed `#[core-testing]`, nie po nim.
        assert!(out.contains(
            "SigLevel    = Required DatabaseOptional\nVerbosePkgLists\n\n#[core-testing]"
        ));
    }

    #[test]
    fn ini_enables_disabled_section() {
        let mut doc = LineDoc::parse(Ini, PACMAN);
        doc.set(
            &k(&["multilib", "Include"]),
            &s(&["Include = /etc/pacman.d/mirrorlist"]),
            None,
        )
        .unwrap();
        let out = doc.render();
        assert!(
            out.ends_with("[multilib]\nInclude = /etc/pacman.d/mirrorlist\n"),
            "{out}"
        );
        assert!(out.contains("#[core-testing]\n#Include"));
        let e = doc.entries();
        assert!(e.contains_key(&k(&["multilib", "Include"])));
    }

    #[test]
    fn ini_creates_missing_section_at_end() {
        let mut doc = LineDoc::parse(Ini, "[a]\nx = 1");
        doc.set(&k(&["b", "y"]), &s(&["y = 2"]), None).unwrap();
        assert_eq!(doc.render(), "[a]\nx = 1\n\n[b]\ny = 2\n");
    }

    #[test]
    fn ini_remove_comments_out() {
        let mut doc = LineDoc::parse(Ini, PACMAN);
        doc.remove(&k(&["options", "CheckSpace"])).unwrap();
        let out = doc.render();
        assert!(out.contains("\n#CheckSpace\n"));
        assert!(!doc.entries().contains_key(&k(&["options", "CheckSpace"])));
    }

    #[test]
    fn ini_set_replaces_existing_value_preserving_rest() {
        let mut doc = LineDoc::parse(Ini, PACMAN);
        doc.set(
            &k(&["options", "HoldPkg"]),
            &s(&["HoldPkg = pacman glibc linux"]),
            None,
        )
        .unwrap();
        let out = doc.render();
        assert_eq!(
            out,
            PACMAN.replace("HoldPkg     = pacman glibc", "HoldPkg = pacman glibc linux")
        );
    }

    const SSHD: &str = "\
#Port 22
#AddressFamily any

#HostKey /etc/ssh/ssh_host_rsa_key
#HostKey /etc/ssh/ssh_host_ecdsa_key
#HostKey /etc/ssh/ssh_host_ed25519_key

#PermitRootLogin prohibit-password
PasswordAuthentication yes
UsePAM yes

# Example of overriding settings on a per-user basis
#Match User anoncvs
#\tX11Forwarding no
";

    #[test]
    fn sshd_case_insensitive_and_disabled_hostkey() {
        let mut doc = LineDoc::parse(KeyValue::SSHD, SSHD);
        assert_eq!(doc.render(), SSHD);
        let e = doc.entries();
        assert_eq!(e[&k(&["", "passwordauthentication"])].norm, s(&["yes"]));
        doc.set(
            &k(&["", "hostkey"]),
            &s(&["HostKey /etc/ssh/ssh_host_ed25519_key"]),
            None,
        )
        .unwrap();
        doc.set(&k(&["", "port"]), &s(&["Port 2222"]), None)
            .unwrap();
        doc.set(&k(&["", "x11forwarding"]), &s(&["X11Forwarding no"]), None)
            .unwrap();
        let out = doc.render();
        assert!(out.starts_with("Port 2222\n#AddressFamily any\n"));
        assert!(out.contains(
            "#HostKey /etc/ssh/ssh_host_ecdsa_key\nHostKey /etc/ssh/ssh_host_ed25519_key\n"
        ));
        // Nowe klucze globalne trafiają przed (wyłączony) blok Match.
        assert!(
            out.contains("UsePAM yes\nX11Forwarding no\n\n# Example"),
            "{out}"
        );
    }

    #[test]
    fn sshd_match_blocks_are_sections() {
        let text = "PermitRootLogin no\nMatch   User bob\n  PasswordAuthentication yes\n";
        let mut doc = LineDoc::parse(KeyValue::SSHD, text);
        let e = doc.entries();
        assert!(e.contains_key(&k(&["Match User bob", "passwordauthentication"])));
        assert!(e.contains_key(&k(&["", "permitrootlogin"])));
        doc.set(
            &k(&["Match Group admins", "allowtcpforwarding"]),
            &s(&["  AllowTcpForwarding yes"]),
            None,
        )
        .unwrap();
        assert!(
            doc.render()
                .ends_with("\nMatch Group admins\n  AllowTcpForwarding yes\n")
        );
    }

    #[test]
    fn locale_gen_enable_locale() {
        let text = "# Configuration file for locale-gen\n#  en_US.UTF-8 UTF-8\n\n#en_US.UTF-8 UTF-8\n#pl_PL.UTF-8 UTF-8\n";
        let mut doc = LineDoc::parse(KeyValue::PLAIN, text);
        assert!(doc.entries().is_empty());
        doc.set(&k(&["pl_PL.UTF-8"]), &s(&["pl_PL.UTF-8 UTF-8"]), None)
            .unwrap();
        assert_eq!(doc.render(), text.replace("#pl_PL.UTF-8", "pl_PL.UTF-8"));
    }

    const MAKEPKG: &str = "\
#!/hint
CARCH=\"x86_64\"
CFLAGS=\"-march=x86-64 -mtune=generic -O2 -pipe -fno-plt -fexceptions \\
        -Wp,-D_FORTIFY_SOURCE=3 -Wformat\"
#MAKEFLAGS=\"-j2\"
DLAGENTS=('file::/usr/bin/curl -qgC - -o %o %u'
          'ftp::/usr/bin/curl -qgfC - --ftp-pasv -o %o %u') # agents
export PKGEXT='.pkg.tar.zst'
";

    #[test]
    fn shell_multiline_values() {
        let mut doc = LineDoc::parse(Shell, MAKEPKG);
        assert_eq!(doc.render(), MAKEPKG);
        let e = doc.entries();
        assert_eq!(e.len(), 4);
        assert_eq!(
            e[&k(&["CFLAGS"])].norm,
            s(&[
                "\"-march=x86-64 -mtune=generic -O2 -pipe -fno-plt -fexceptions \\ -Wp,-D_FORTIFY_SOURCE=3 -Wformat\""
            ])
        );
        assert_eq!(
            e[&k(&["DLAGENTS"])].norm,
            s(&[
                "('file::/usr/bin/curl -qgC - -o %o %u' 'ftp::/usr/bin/curl -qgfC - --ftp-pasv -o %o %u')"
            ])
        );
        assert_eq!(e[&k(&["PKGEXT"])].norm, s(&["'.pkg.tar.zst'"]));

        doc.set(&k(&["MAKEFLAGS"]), &s(&["MAKEFLAGS=\"-j$(nproc)\""]), None)
            .unwrap();
        doc.remove(&k(&["CFLAGS"])).unwrap();
        let out = doc.render();
        assert!(out.contains("\nMAKEFLAGS=\"-j$(nproc)\"\n"));
        assert!(out.contains("#CFLAGS=\"-march"));
        assert!(out.contains("#        -Wp,"));
        let e = doc.entries();
        assert!(!e.contains_key(&k(&["CFLAGS"])));
        assert_eq!(e[&k(&["MAKEFLAGS"])].norm, s(&["\"-j$(nproc)\""]));
    }

    #[test]
    fn shell_scan_handles_quotes_and_comments() {
        assert_eq!(scan_shell("(a b) # c"), ("(a b) ".to_string(), false));
        assert_eq!(scan_shell("\"x # y\""), ("\"x # y\"".to_string(), false));
        assert!(scan_shell("(a").1);
        assert!(scan_shell("\"abc").1);
        assert!(scan_shell("abc \\").1);
        assert_eq!(scan_shell("a#b").0, "a#b");
    }

    #[test]
    fn multi_valued_keys_replace_and_shrink() {
        let text = "[s]\nServer = a\nX = 1\nServer = b\n";
        let mut doc = LineDoc::parse(Ini, text);
        assert_eq!(doc.entries()[&k(&["s", "Server"])].norm, s(&["a", "b"]));
        doc.set(
            &k(&["s", "Server"]),
            &s(&["Server = c", "Server = d"]),
            None,
        )
        .unwrap();
        assert_eq!(doc.render(), "[s]\nServer = c\nX = 1\nServer = d\n");
        doc.set(&k(&["s", "Server"]), &s(&["Server = e"]), None)
            .unwrap();
        assert_eq!(doc.render(), "[s]\nServer = e\nX = 1\n");
    }

    #[test]
    fn crlf_and_missing_final_newline_survive() {
        let text = "[a]\r\nx = 1\r\ny = 2";
        let doc = LineDoc::parse(Ini, text);
        assert_eq!(doc.render(), text);
        assert_eq!(doc.entries()[&k(&["a", "y"])].norm, s(&["2"]));
    }
}
