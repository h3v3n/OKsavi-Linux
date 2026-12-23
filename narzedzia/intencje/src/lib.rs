//! **intencje** — narzędzie Oksavi Linux, które traktuje konfigurację w `/etc`
//! jako listę decyzji użytkownika (intencji) i automatycznie nakłada je na nowe
//! pliki domyślne (`.pacnew`) po aktualizacji pakietów.
//!
//! Przepływ dla jednego pliku:
//! 1. [`base`] odtwarza wersję bazową (stara domyślna z paczki w cache'u,
//!    magazyn baz lub Arch Linux Archive),
//! 2. [`formats`] parsuje trzy wersje do bezstratnego modelu kluczy,
//! 3. [`merge`] liczy deltę użytkownika i upstreamu, scala rozłączne zmiany,
//!    a konflikty oddaje do [`resolve`],
//! 4. [`backup`] zapisuje wynik atomowo, z kopią zapasową i możliwością
//!    wycofania, a [`intents`] utrwala decyzje użytkownika.

pub mod app;
pub mod backup;
pub mod base;
pub mod cli;
pub mod formats;
pub mod fsutil;
pub mod hook;
pub mod intents;
pub mod merge;
pub mod paths;
pub mod resolve;
pub mod scan;
