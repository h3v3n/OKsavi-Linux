//! **adopcja** — narzędzie Oksavi Linux, które wykrywa ręczne instalacje
//! (`make install`, skrypty, wrzucone binarki) i „adoptuje” je jako
//! normalne paczki w lokalnej bazie pacmana, żeby dało się je potem czysto
//! usunąć przez `pacman -R`.
//!
//! * [`daemon`] – nasłuch `fanotify` (jedyna część wymagająca roota),
//! * [`collect`] / [`session`] – filtrowanie i grupowanie zapisów w sesje,
//! * [`pkg`] – budowa `.pkg.tar.zst` z `.PKGINFO` i `.MTREE`,
//! * [`pacdb`] – baza pacmana: kto co posiada, rejestracja `-U --dbonly`.

pub mod app;
pub mod cli;
pub mod collect;
pub mod config;
pub mod daemon;
pub mod fanevent;
pub mod naming;
pub mod pacdb;
pub mod paths;
pub mod pkg;
pub mod procinfo;
pub mod proctable;
pub mod session;
pub mod state;
