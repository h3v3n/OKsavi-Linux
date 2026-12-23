//! dubler — testuje `pacman -Syu` na efemerycznym snapshocie Btrfs, który
//! jest uruchamiany w `systemd-nspawn`. Zielone światło daje dopiero wtedy,
//! gdy kopia systemu czysto się uruchamia, a kluczowe aplikacje użytkownika
//! nie padają przy starcie.
//!
//! Wszystkie wywołania narzędzi systemowych idą przez [`runner::Runner`],
//! więc cała orkiestracja jest testowalna bez roota i bez dotykania `/`.

#![forbid(unsafe_code)]

pub mod app;
pub mod apps;
pub mod blame;
pub mod cli;
pub mod compare;
pub mod config;
pub mod container;
pub mod fsutil;
pub mod holds;
pub mod journal;
pub mod orchestrator;
pub mod paths;
pub mod pkgs;
pub mod report;
pub mod runner;
pub mod shell;
pub mod snapshot;
pub mod testing;
