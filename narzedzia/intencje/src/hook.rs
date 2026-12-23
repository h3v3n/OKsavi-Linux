//! Hook ALPM uruchamiający scalanie po transakcji pacmana.
//!
//! ALPM nie potrafi wyzwalać hooków na samo powstanie `.pacnew`, więc hook
//! reaguje na każdą instalację/aktualizację/usunięcie, a narzędzie szybko
//! sprawdza, czy w `/etc` pojawiły się `.pacnew`/`.pacsave`. W trybie
//! `--hook` nie zadaje pytań: pliki z konfliktami zostają do `intencje merge`.

pub const HOOK: &str = "\
# Oksavi Linux – intencje: automatyczne scalanie plików .pacnew
# Wygenerowane przez `intencje hook`.

[Trigger]
Operation = Install
Operation = Upgrade
Operation = Remove
Type = Package
Target = *

[Action]
Description = Nakładanie intencji użytkownika na pliki .pacnew/.pacsave...
When = PostTransaction
Exec = /usr/bin/intencje merge --hook
";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::{self, Format};

    #[test]
    fn hook_is_valid_ini_with_post_transaction() {
        let e = formats::parse(Format::Ini, HOOK).unwrap().entries();
        let get = |s: &str, k: &str| e[&vec![s.to_string(), k.to_string()]].norm.clone();
        assert_eq!(get("Action", "When"), vec!["PostTransaction"]);
        assert_eq!(
            get("Trigger", "Operation"),
            vec!["Install", "Upgrade", "Remove"]
        );
        assert_eq!(
            get("Action", "Exec"),
            vec!["/usr/bin/intencje merge --hook"]
        );
    }
}
