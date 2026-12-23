//! Silnik scalania na poziomie kluczy.
//!
//! * delta użytkownika = baza → plik użytkownika,
//! * delta upstreamu  = baza → `.pacnew`,
//! * klucze zmienione tylko przez użytkownika są nakładane na `.pacnew`,
//! * klucze zmienione tak samo po obu stronach nie są konfliktem,
//! * pozostałe przecięcia to konflikty – pytamy tylko o te klucze.
//!
//! Komentarze, które użytkownik dopisał (nie ma ich w bazie), są przenoszone
//! do wyniku – nad najbliższy następny klucz, a gdy go nie ma, za poprzedni
//! (patrz [`CommentBlock`]).
//!
//! Wynik jest zawsze weryfikowany: parsujemy go ponownie i porównujemy
//! z oczekiwaną mapą kluczy. Przy jakiejkolwiek rozbieżności zwracamy błąd
//! (wywołujący przechodzi wtedy na scalanie tekstowe).

use anyhow::{Result, bail};

use crate::formats::{self, Change, Entries, Format, KeyPath, Value, display_key};
use crate::intents::Intent;

#[derive(Debug, Clone)]
pub struct Conflict {
    pub key: KeyPath,
    /// Wartość bazowa (stara domyślna).
    pub base: Option<Value>,
    /// Zmiana użytkownika.
    pub mine: Change,
    /// Wartość w nowym pliku (upstream / bieżący plik przy `apply`).
    pub theirs: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub format: Format,
    /// Zmiany użytkownika nakładane automatycznie.
    pub auto: Vec<(KeyPath, Change)>,
    /// Klucze zmienione przez upstream (informacyjnie).
    pub upstream: Vec<KeyPath>,
    pub conflicts: Vec<Conflict>,
    /// Model nowego pliku (punkt wyjścia scalenia).
    pub new_entries: Entries,
    /// Komentarze dopisane przez użytkownika, do przeniesienia do wyniku.
    pub user_comments: Vec<CommentBlock>,
}

/// Miejsce w pliku: linia klucza (w danej sekcji) albo nagłówek sekcji.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    section: Option<String>,
    key: String,
    header: bool,
}

/// Ciągły blok linii komentarza dopisany przez użytkownika.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentBlock {
    /// Linie z zakończeniami `\n`, dokładnie jak u użytkownika.
    pub lines: Vec<String>,
    /// Najbliższy klucz/nagłówek pod blokiem (komentarz go opisuje).
    next: Option<Anchor>,
    /// Najbliższy klucz/nagłówek nad blokiem (gdy `next` zniknął).
    prev: Option<Anchor>,
}

fn is_comment(format: Format, line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('#') || (format == Format::Ini && t.starts_with(';'))
}

fn header_of(format: Format, line: &str) -> Option<String> {
    let t = line.trim();
    match format {
        Format::Ini | Format::Toml if t.starts_with('[') => Some(t.to_string()),
        Format::Sshd => {
            let first = t.split_whitespace().next()?.to_ascii_lowercase();
            matches!(first.as_str(), "match" | "host").then(|| t.to_string())
        }
        _ => None,
    }
}

fn key_token(format: Format, line: &str) -> Option<String> {
    let t = line.trim();
    if t.is_empty() || is_comment(format, t) || header_of(format, t).is_some() {
        return None;
    }
    let end = t
        .find(|c: char| c == '=' || c.is_whitespace())
        .unwrap_or(t.len());
    let key = t[..end].trim();
    if key.is_empty() {
        return None;
    }
    Some(if format == Format::Sshd {
        key.to_ascii_lowercase()
    } else {
        key.to_string()
    })
}

/// Kotwice wszystkich linii pliku (klucze i nagłówki), z bieżącą sekcją.
fn anchors(format: Format, lines: &[&str]) -> Vec<Option<Anchor>> {
    let mut section = None;
    lines
        .iter()
        .map(|l| {
            if let Some(h) = header_of(format, l) {
                section = Some(h.clone());
                return Some(Anchor {
                    section: None,
                    key: h,
                    header: true,
                });
            }
            key_token(format, l).map(|key| Anchor {
                section: section.clone(),
                key,
                header: false,
            })
        })
        .collect()
}

fn count_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
) -> std::collections::HashMap<String, usize> {
    let mut m = std::collections::HashMap::new();
    for l in lines {
        *m.entry(l.trim().to_string()).or_insert(0) += 1;
    }
    m
}

/// Komentarze użytkownika: linie komentarza z `user`, których (z krotnością)
/// nie ma w `base` ani w `new`, i które nie są zakomentowanym kluczem
/// (to obsługuje silnik kluczy jako usunięcie).
fn user_comment_blocks(format: Format, base: &str, user: &str, new: &str) -> Vec<CommentBlock> {
    if format == Format::Json {
        return Vec::new();
    }
    let known_keys: std::collections::HashSet<String> = [base, user, new]
        .iter()
        .filter_map(|t| formats::parse(format, t).ok())
        .flat_map(|d| d.entries().into_keys())
        .filter_map(|k| k.last().cloned())
        .map(|k| k.to_ascii_lowercase())
        .collect();
    let is_commented_key = |line: &str| {
        let t = line.trim_start();
        let inner = t.trim_start_matches(['#', ';']).trim_start();
        formats::parse(format, inner).is_ok_and(|d| {
            let e = d.entries();
            !e.is_empty()
                && e.keys().all(|k| {
                    k.last()
                        .is_some_and(|k| known_keys.contains(&k.to_ascii_lowercase()))
                })
        })
    };
    let mut seen = count_lines(base.lines());
    for (k, v) in count_lines(new.lines()) {
        let e = seen.entry(k).or_insert(0);
        *e = (*e).max(v);
    }
    let lines: Vec<&str> = user.split_inclusive('\n').collect();
    let marks = anchors(format, &lines);
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let is_user_comment = is_comment(format, line) && {
            let left = seen.entry(line.trim().to_string()).or_insert(0);
            if *left > 0 {
                *left -= 1;
                false
            } else {
                !is_commented_key(line)
            }
        };
        if !is_user_comment {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < lines.len() && is_comment(format, lines[i]) {
            let left = seen.entry(lines[i].trim().to_string()).or_insert(0);
            if *left > 0 || is_commented_key(lines[i]) {
                break;
            }
            i += 1;
        }
        let next = marks[i..].iter().flatten().next().cloned();
        let prev = marks[..start].iter().rev().flatten().next().cloned();
        let mut block: Vec<String> = lines[start..i].iter().map(|l| l.to_string()).collect();
        if let Some(last) = block.last_mut()
            && !last.ends_with('\n')
        {
            last.push('\n');
        }
        blocks.push(CommentBlock {
            lines: block,
            next,
            prev,
        });
    }
    blocks
}

/// Wstawia bloki komentarzy do scalonego tekstu.
fn insert_comments(format: Format, text: &str, blocks: &[CommentBlock]) -> String {
    if blocks.is_empty() {
        return text.to_string();
    }
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    if let Some(last) = lines.last_mut()
        && !last.ends_with('\n')
    {
        last.push('\n');
    }
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let marks = anchors(format, &refs);
    let find = |a: &Anchor| marks.iter().position(|m| m.as_ref() == Some(a));
    let mut inserts: Vec<(usize, usize)> = Vec::new();
    for (n, b) in blocks.iter().enumerate() {
        let pos = match (
            b.next.as_ref().and_then(find),
            b.prev.as_ref().and_then(find),
        ) {
            (Some(i), _) => i,
            (None, Some(i)) => i + 1,
            (None, None) if b.prev.is_none() => 0,
            (None, None) => lines.len(),
        };
        inserts.push((pos, n));
    }
    inserts.sort();
    for (pos, n) in inserts.into_iter().rev() {
        for l in blocks[n].lines.iter().rev() {
            lines.insert(pos, l.clone());
        }
    }
    lines.concat()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Zachowaj decyzję użytkownika.
    Mine,
    /// Przyjmij wartość z nowego pliku.
    Theirs,
    /// Własna wartość (surowy tekst: linia lub wartość TOML/JSON).
    Custom(String),
}

/// Plan scalenia trzech wersji.
pub fn three_way(format: Format, base: &str, user: &str, new: &str) -> Result<Plan> {
    let b = formats::parse(format, base)?.entries();
    let u = formats::parse(format, user)?.entries();
    let n = formats::parse(format, new)?.entries();
    let du = formats::delta(&b, &u);
    let dn = formats::delta(&b, &n);
    let mut auto = Vec::new();
    let mut conflicts = Vec::new();
    for (key, mine) in du {
        match dn.get(&key) {
            None => auto.push((key, mine)),
            Some(up) if up.same_effect(&mine) => {}
            Some(_) => conflicts.push(Conflict {
                base: b.get(&key).cloned(),
                theirs: n.get(&key).cloned(),
                key,
                mine,
            }),
        }
    }
    Ok(Plan {
        format,
        auto,
        upstream: dn.into_keys().collect(),
        conflicts,
        new_entries: n,
        user_comments: user_comment_blocks(format, base, user, new),
    })
}

/// Plan nałożenia zapisanych intencji na plik `current` (np. `.pacnew` bez
/// odtworzonej bazy albo plik domyślny na nowej maszynie). Rolę bazy pełni
/// zapamiętana w intencji wartość domyślna.
pub fn from_intents(format: Format, current: &str, intents: &[Intent]) -> Result<Plan> {
    let n = formats::parse(format, current)?.entries();
    let mut auto = Vec::new();
    let mut conflicts = Vec::new();
    for it in intents {
        let change = it.change();
        let cur = n.get(&it.key);
        let cur_norm = cur.map(|v| v.norm.as_slice());
        if cur_norm == change.target_norm() {
            continue;
        }
        if cur_norm == it.default.as_deref() {
            auto.push((it.key.clone(), change));
        } else {
            conflicts.push(Conflict {
                key: it.key.clone(),
                base: it.default.clone().map(|d| Value {
                    raw: d.clone(),
                    norm: d,
                }),
                mine: change,
                theirs: cur.cloned(),
            });
        }
    }
    Ok(Plan {
        format,
        auto,
        upstream: Vec::new(),
        conflicts,
        new_entries: n,
        user_comments: Vec::new(),
    })
}

fn expect(map: &mut Entries, key: &KeyPath, change: &Change) {
    match change {
        Change::Set { value, .. } => {
            map.insert(key.clone(), value.clone());
        }
        Change::Remove => {
            map.shift_remove(key);
        }
    }
}

/// Buduje scalony tekst z planu i decyzji (po jednej na konflikt).
pub fn build(plan: &Plan, new_text: &str, resolutions: &[Resolution]) -> Result<String> {
    if resolutions.len() != plan.conflicts.len() {
        bail!("liczba decyzji nie zgadza się z liczbą konfliktów");
    }
    let mut doc = formats::parse(plan.format, new_text)?;
    let mut expected = plan.new_entries.clone();
    let mut unchecked: Vec<&KeyPath> = Vec::new();

    for (key, change) in &plan.auto {
        formats::apply_change(doc.as_mut(), key, change)?;
        expect(&mut expected, key, change);
    }
    for (c, r) in plan.conflicts.iter().zip(resolutions) {
        match r {
            Resolution::Mine => {
                formats::apply_change(doc.as_mut(), &c.key, &c.mine)?;
                expect(&mut expected, &c.key, &c.mine);
            }
            Resolution::Theirs => {}
            Resolution::Custom(raw) => {
                let after = match &c.mine {
                    Change::Set { after, .. } => after.as_deref(),
                    Change::Remove => None,
                };
                doc.set(&c.key, std::slice::from_ref(raw), after)?;
                unchecked.push(&c.key);
            }
        }
    }

    let text = doc.render();
    let actual = formats::parse(plan.format, &text)?.entries();
    for (key, want) in &expected {
        if unchecked.contains(&key) {
            continue;
        }
        match actual.get(key) {
            Some(got) if got.same(want) => {}
            got => bail!(
                "weryfikacja scalenia: klucz {} ma {:?}, oczekiwano {:?}",
                display_key(key),
                got.map(|g| &g.norm),
                want.norm
            ),
        }
    }
    if let Some(extra) = actual
        .keys()
        .find(|k| !expected.contains_key(*k) && !unchecked.contains(k))
    {
        bail!(
            "weryfikacja scalenia: nieoczekiwany klucz {}",
            display_key(extra)
        );
    }
    // Komentarze nie mogą zmienić żadnego klucza; gdyby jednak zmieniły
    // (np. wstawione w środek wartości wielolinijkowej), zostają pominięte.
    let with_comments = insert_comments(plan.format, &text, &plan.user_comments);
    if with_comments != text
        && formats::parse(plan.format, &with_comments).is_ok_and(|d| d.entries() == actual)
    {
        return Ok(with_comments);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intents;
    use std::path::Path;

    const BASE: &str = "\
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

    // Upstream: nowa opcja DownloadUser, zmieniony komentarz, nowa wartość domyślna
    // HoldPkg (bez kolizji, bo użytkownik jej nie ruszał).
    const NEW: &str = "\
#
# pacman.conf (nowa wersja)
#
[options]
HoldPkg     = pacman glibc systemd
#Color
#ParallelDownloads = 5
DownloadUser = alpm
CheckSpace

[core]
Include = /etc/pacman.d/mirrorlist

#[multilib]
#Include = /etc/pacman.d/mirrorlist
";

    /// Komentarze dopisane przez użytkownika (których nie ma w bazie) muszą
    /// przetrwać scalenie – przypięte do najbliższego klucza.
    #[test]
    fn user_comments_survive_the_merge() {
        let user = USER
            .replace(
                "ParallelDownloads = 10\n",
                "# szybkie łącze – więcej równoległych pobrań\nParallelDownloads = 10\n",
            )
            .replace(
                "CheckSpace\n",
                "# nie wyłączać: mały dysk\n# (sprawdzone 2026-03)\nCheckSpace\n",
            )
            .replace("[multilib]\n", "# steam\n[multilib]\n");
        let plan = three_way(Format::Ini, BASE, &user, NEW).unwrap();
        let out = build(&plan, NEW, &[]).unwrap();
        assert!(
            out.contains("# szybkie łącze – więcej równoległych pobrań\nParallelDownloads = 10\n"),
            "{out}"
        );
        assert!(
            out.contains("# nie wyłączać: mały dysk\n# (sprawdzone 2026-03)\nCheckSpace\n"),
            "{out}"
        );
        assert!(out.contains("# steam\n[multilib]\n"), "{out}");
        assert_eq!(out.matches("mały dysk").count(), 1, "{out}");
        // Komentarze z bazy i z nowej wersji nie są dublowane.
        assert_eq!(out.matches("pacman.conf (nowa wersja)").count(), 1, "{out}");
        assert_eq!(out.matches("#ParallelDownloads").count(), 0, "{out}");
    }

    /// Klucz z komentarzem użytkownika zmieniony przez upstream: komentarz
    /// trafia nad nową wartość, a gdy klucza już nie ma – za poprzedni klucz.
    #[test]
    fn user_comment_follows_its_key_in_shell_format() {
        let base = "PKGEXT='.pkg.tar.zst'\nMAKEFLAGS=\"-j2\"\nBUILDENV=(!distcc color)\n";
        let user = "PKGEXT='.pkg.tar.zst'\n# tyle rdzeni ma ta maszyna\nMAKEFLAGS=\"-j16\"\n# stare\nBUILDENV=(!distcc color)\n";
        let new = "PKGEXT='.pkg.tar.zst'\nMAKEFLAGS=\"-j2\"\nOPTIONS=(strip)\n";
        let plan = three_way(Format::Shell, base, user, new).unwrap();
        let res: Vec<Resolution> = plan.conflicts.iter().map(|_| Resolution::Theirs).collect();
        let out = build(&plan, new, &res).unwrap();
        assert!(
            out.contains("# tyle rdzeni ma ta maszyna\nMAKEFLAGS=\"-j16\"\n"),
            "{out}"
        );
        assert!(
            out.contains("# stare\n"),
            "komentarz przy usuniętym kluczu: {out}"
        );
    }

    #[test]
    fn disjoint_changes_merge_automatically() {
        let plan = three_way(Format::Ini, BASE, USER, NEW).unwrap();
        assert!(plan.conflicts.is_empty());
        assert_eq!(plan.auto.len(), 3);
        let out = build(&plan, NEW, &[]).unwrap();
        assert_eq!(
            out,
            "\
#
# pacman.conf (nowa wersja)
#
[options]
HoldPkg     = pacman glibc systemd
Color
ParallelDownloads = 10
DownloadUser = alpm
CheckSpace

[core]
Include = /etc/pacman.d/mirrorlist

[multilib]
Include = /etc/pacman.d/mirrorlist
"
        );
    }

    #[test]
    fn same_key_changed_on_both_sides_is_a_conflict() {
        let new = NEW.replace("#ParallelDownloads = 5", "ParallelDownloads = 8");
        let plan = three_way(Format::Ini, BASE, USER, &new).unwrap();
        assert_eq!(plan.conflicts.len(), 1);
        let c = &plan.conflicts[0];
        assert_eq!(
            c.key,
            vec!["options".to_string(), "ParallelDownloads".to_string()]
        );
        assert!(c.base.is_none());
        assert_eq!(c.theirs.as_ref().unwrap().norm, vec!["8"]);

        let mine = build(&plan, &new, &[Resolution::Mine]).unwrap();
        assert!(mine.contains("ParallelDownloads = 10\n") && !mine.contains("= 8"));
        let theirs = build(&plan, &new, &[Resolution::Theirs]).unwrap();
        assert!(theirs.contains("ParallelDownloads = 8\n"));
        let custom = build(
            &plan,
            &new,
            &[Resolution::Custom("ParallelDownloads = 12".into())],
        )
        .unwrap();
        assert!(custom.contains("ParallelDownloads = 12\n"));
        assert!(build(&plan, &new, &[]).is_err());
    }

    #[test]
    fn identical_change_on_both_sides_is_not_a_conflict() {
        let new = NEW.replace("#Color", "Color");
        let plan = three_way(Format::Ini, BASE, USER, &new).unwrap();
        assert!(plan.conflicts.is_empty());
        assert_eq!(plan.auto.len(), 2);
    }

    #[test]
    fn user_removal_vs_upstream_change_conflicts() {
        let user = USER.replace("CheckSpace", "#CheckSpace");
        let new = NEW.replace("CheckSpace", "CheckSpace = full");
        let plan = three_way(Format::Ini, BASE, &user, &new).unwrap();
        assert_eq!(plan.conflicts.len(), 1);
        assert_eq!(plan.conflicts[0].mine, Change::Remove);
        let out = build(&plan, &new, &[Resolution::Mine]).unwrap();
        assert!(out.contains("#CheckSpace = full"));
    }

    #[test]
    fn shell_and_toml_and_json_three_way() {
        let plan = three_way(
            Format::Shell,
            "A=1\nB=(x y)\n",
            "A=1\nB=(x y z)\n",
            "# nowy\nA=2\nB=(x y)\nC=3\n",
        )
        .unwrap();
        assert_eq!(
            build(&plan, "# nowy\nA=2\nB=(x y)\nC=3\n", &[]).unwrap(),
            "# nowy\nA=2\nB=(x y z)\nC=3\n"
        );

        let new = "# c\n[a]\nx = 1 # k\ny = 3\n";
        let plan = three_way(
            Format::Toml,
            "[a]\nx = 1\ny = 2\n",
            "[a]\nx = 5\ny = 2\n",
            new,
        )
        .unwrap();
        assert_eq!(
            build(&plan, new, &[]).unwrap(),
            "# c\n[a]\nx = 5 # k\ny = 3\n"
        );

        let new = "{\n  \"a\": 1,\n  \"b\": 3\n}\n";
        let plan = three_way(Format::Json, "{\"a\":1,\"b\":2}", "{\"a\":9,\"b\":2}", new).unwrap();
        assert_eq!(
            build(&plan, new, &[]).unwrap(),
            "{\n  \"a\": 9,\n  \"b\": 3\n}\n"
        );
    }

    #[test]
    fn intents_replay_without_base() {
        let base_e = formats::parse(Format::Ini, BASE).unwrap().entries();
        let user_e = formats::parse(Format::Ini, USER).unwrap().entries();
        let f = intents::derive(
            Path::new("/etc/pacman.conf"),
            Format::Ini,
            &base_e,
            &user_e,
            None,
            "T",
        );

        let plan = from_intents(Format::Ini, NEW, &f.intents).unwrap();
        assert!(plan.conflicts.is_empty());
        let out = build(&plan, NEW, &[]).unwrap();
        assert!(out.contains("Color\nParallelDownloads = 10\nDownloadUser = alpm"));
        assert!(out.contains("[multilib]\nInclude"));

        // Upstream zmienił wartość domyślną klucza z intencji → konflikt.
        let new = NEW.replace("#ParallelDownloads = 5", "ParallelDownloads = 8");
        let plan = from_intents(Format::Ini, &new, &f.intents).unwrap();
        assert_eq!(plan.conflicts.len(), 1);

        // Już spełnione intencje nie generują zmian.
        let plan = from_intents(Format::Ini, USER, &f.intents).unwrap();
        assert!(plan.auto.is_empty() && plan.conflicts.is_empty());
    }
}
