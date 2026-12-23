//! Logika bez okna, żeby dało się ją testować.
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub name: String,
    pub old: String,
    pub new: String,
    pub repo: &'static str,
}

/// Wyjście `checkupdates`: „nazwa stara -> nowa” w każdej linii.
pub fn parse_updates(checkupdates: &str, sync_list: &str) -> Vec<Update> {
    // `pacman -Sl` wypisuje repozytoria w kolejności z pacman.conf: pierwsze wystąpienie wygrywa.
    let mut repos: HashMap<&str, &str> = HashMap::new();
    for line in sync_list.lines() {
        let mut f = line.split_whitespace();
        if let (Some(repo), Some(name)) = (f.next(), f.next()) {
            repos.entry(name).or_insert(repo);
        }
    }
    checkupdates
        .lines()
        .filter_map(
            |line| match line.split_whitespace().collect::<Vec<_>>()[..] {
                [name, old, "->", new] => Some(Update {
                    name: name.into(),
                    old: old.into(),
                    new: new.into(),
                    repo: if repos.get(name) == Some(&"oksavi") {
                        "OKsavi"
                    } else {
                        "Arch"
                    },
                }),
                _ => None,
            },
        )
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Prompt {
    /// Litery z nawiasu, np. [T/n] albo [y/N]: działa w każdym języku pacmana.
    YesNo {
        yes: String,
        no: String,
        default_yes: bool,
    },
    /// Wybór numerów (dostawca pakietu, grupa).
    Text,
}

/// Pytanie to niedokończona ostatnia linia wyjścia.
pub fn detect_prompt(output: &str) -> Option<Prompt> {
    let line = output.rsplit('\n').next()?.trim_end();
    if line.ends_with("):") {
        return Some(Prompt::Text);
    }
    let inside = line.strip_suffix(']')?.rsplit_once('[')?.1;
    let (yes, no) = inside.split_once('/')?;
    let letter = |s: &str| s.chars().count() == 1 && s.chars().all(char::is_alphabetic);
    (letter(yes) && letter(no)).then(|| Prompt::YesNo {
        yes: yes.to_lowercase(),
        no: no.to_lowercase(),
        default_yes: yes.chars().all(char::is_uppercase),
    })
}

/// Wyjaśnienie po polsku do surowego błędu pacmana. Kolejność ma znaczenie.
pub fn explain_error(log: &str) -> Option<&'static str> {
    let log = log.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| log.contains(n));
    if has(&[
        "unable to lock database",
        "zablokować bazy",
        "zablokowac bazy",
    ]) {
        Some("Inny program właśnie instaluje pakiety (baza pacmana jest zablokowana). Poczekaj, aż skończy, i spróbuj ponownie.")
    } else if has(&[
        "oksavi-aktualizacja.service",
        "was already loaded",
        "already exists",
    ]) {
        Some("Aktualizacja już trwa w tle. Poczekaj, aż się skończy.")
    } else if has(&["pgp", "signature", "sygnatur", "podpis"])
        && has(&[
            "invalid",
            "nieprawidłow",
            "niepoprawn",
            "unknown trust",
            "nieznan",
            "corrupt",
            "uszkodzon",
        ])
    {
        Some("Zły podpis repozytorium lub pakietu: pliki mogły zostać podmienione albo brakuje klucza. Nic z tego źródła nie zostało zainstalowane.")
    } else if has(&[
        "invalid or corrupted package",
        "uszkodzony pakiet",
        "suma kontrolna",
    ]) {
        Some("Pobrany pakiet jest uszkodzony albo ktoś go podmienił (nie zgadza się suma kontrolna lub podpis). Sprawdź ponownie później.")
    } else if has(&[
        "could not resolve",
        "resolving timed out",
        "failed to connect",
        "couldn't connect",
        "network is unreachable",
        "connection timed out",
        "operation too slow",
    ]) {
        Some("Nie można pobrać danych. Sprawdź połączenie z internetem.")
    } else if has(&[
        "not enough free disk space",
        "no space left",
        "za mało miejsca",
        "brak miejsca",
    ]) {
        Some("Za mało miejsca na dysku.")
    } else if has(&[
        "conflicting files",
        "konfliktujące pliki",
        "exists in filesystem",
        "istnieje w systemie plików",
    ]) {
        Some("Konflikt plików: pakiet chce nadpisać plik, który już istnieje. System nie został zmieniony.")
    } else if has(&[
        "failed to retrieve",
        "nie udało się pobrać",
        "failed to synchronize",
        "nie udało się zsynchronizować",
    ]) {
        Some("Nie udało się pobrać bazy pakietów. Sprawdź połączenie z internetem.")
    } else {
        None
    }
}

/// `pacman -Q` przed i po: nazwy pakietów, których wersja się zmieniła lub które doszły.
pub fn changed_packages(before: &str, after: &str) -> Vec<String> {
    let map = |s: &str| -> BTreeMap<String, String> {
        s.lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(n, v)| (n.into(), v.into()))
            .collect()
    };
    let old = map(before);
    map(after)
        .into_iter()
        .filter(|(n, v)| old.get(n) != Some(v))
        .map(|(n, _)| n)
        .collect()
}

/// Restart po zmianie jądra, systemd, glibc, mikrokodu, firmware'u lub sterownika NVIDIA.
pub fn needs_reboot(changed: &[String], running_kernel_present: bool) -> bool {
    !running_kernel_present
        || changed.iter().any(|p| {
            matches!(
                p.as_str(),
                "linux"
                    | "linux-lts"
                    | "linux-zen"
                    | "systemd"
                    | "glibc"
                    | "dbus"
                    | "dbus-broker"
                    | "amd-ucode"
                    | "intel-ucode"
            ) || p.starts_with("linux-firmware")
                || p.starts_with("nvidia")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_updates_with_repo() {
        let u = parse_updates(
            "poligraf 0.1.0-1 -> 0.1.0-2\nnano 1-1 -> 2-1\nsmiec\n",
            "core nano 2-1\noksavi poligraf 0.1.0-2 [installed: 0.1.0-1]\n",
        );
        assert_eq!(u.len(), 2);
        assert_eq!(
            (u[0].repo, u[0].old.as_str(), u[0].new.as_str()),
            ("OKsavi", "0.1.0-1", "0.1.0-2")
        );
        assert_eq!(u[1].repo, "Arch");
    }

    #[test]
    fn finds_prompts_in_any_language() {
        let yes = |o: &str| detect_prompt(o);
        assert_eq!(
            yes("x\n:: Kontynuować instalację? [T/n] "),
            Some(Prompt::YesNo {
                yes: "t".into(),
                no: "n".into(),
                default_yes: true
            })
        );
        assert_eq!(
            yes(":: a and b are in conflict. Remove b? [y/N] "),
            Some(Prompt::YesNo {
                yes: "y".into(),
                no: "n".into(),
                default_yes: false
            })
        );
        assert_eq!(yes("Enter a number (default=1): "), Some(Prompt::Text));
        assert_eq!(
            yes(":: Proceed? [Y/n] \n"),
            None,
            "zakończona linia to już nie pytanie"
        );
        assert_eq!(yes("(1/1) upgrading x [####] 100%"), None);
        assert_eq!(yes("downloading [a/bc]"), None);
    }

    #[test]
    fn explains_errors() {
        assert!(explain_error("error: oksavi: signature from \"x\" is invalid\nerror: failed to synchronize all databases (invalid or corrupted database (PGP signature))").unwrap().starts_with("Zły podpis"));
        assert!(explain_error("error: failed retrieving file 'core.db' : Could not resolve host: x\nerror: failed to synchronize all databases").unwrap().contains("internetem"));
        assert!(
            explain_error("error: failed to init transaction (unable to lock database)")
                .unwrap()
                .contains("zablokowana")
        );
        assert!(explain_error(
            "błąd: nie udało się dokonać transakcji (Niepoprawny lub uszkodzony pakiet)"
        )
        .unwrap()
        .starts_with("Pobrany pakiet"));
        assert_eq!(explain_error("upgrading nano..."), None);
    }

    #[test]
    fn reboot_rules() {
        let c = changed_packages("a 1\nsystemd 1\n", "a 2\nsystemd 1\nb 1\n");
        assert_eq!(c, ["a", "b"]);
        assert!(!needs_reboot(&c, true));
        assert!(needs_reboot(&c, false));
        assert!(needs_reboot(&["linux-lts".into()], true));
    }
}
