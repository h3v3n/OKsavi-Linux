//! Rozstrzyganie konfliktów: interaktywnie (pytanie o jeden klucz) albo
//! według strategii (tryb hooka / `--non-interactive`).

use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::Result;
use clap::ValueEnum;

use crate::formats::{self, Change, Format, Value, display_key};
use crate::merge::{Conflict, Resolution};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Strategy {
    /// Pytaj (bez terminala: pomiń plik i zostaw .pacnew).
    Ask,
    /// W konfliktach zachowaj wartość użytkownika.
    Mine,
    /// W konfliktach przyjmij wartość z nowego pliku.
    Upstream,
    /// Pomiń pliki z konfliktami.
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyDecision {
    Resolve(Resolution),
    SkipFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileDecision {
    /// Zostaw obecny plik, odrzuć `.pacnew`.
    KeepMine,
    /// Zastąp plik nową wersją.
    TakeUpstream,
    /// Zapisz wynik ze znacznikami konfliktu obok pliku do ręcznej edycji.
    WriteMarkers,
    Skip,
}

pub trait Resolver {
    fn key_conflict(
        &mut self,
        file: &Path,
        format: Format,
        conflict: &Conflict,
    ) -> Result<KeyDecision>;
    /// Decyzja dla całego pliku (konflikt diff3 albo brak bazy).
    fn file_conflict(&mut self, file: &Path, reason: &str, preview: &str) -> Result<FileDecision>;
}

/// Rozstrzyganie bez pytań.
pub struct AutoResolver(pub Strategy);

impl Resolver for AutoResolver {
    fn key_conflict(&mut self, _: &Path, _: Format, _: &Conflict) -> Result<KeyDecision> {
        Ok(match self.0 {
            Strategy::Mine => KeyDecision::Resolve(Resolution::Mine),
            Strategy::Upstream => KeyDecision::Resolve(Resolution::Theirs),
            Strategy::Ask | Strategy::Skip => KeyDecision::SkipFile,
        })
    }

    fn file_conflict(&mut self, _: &Path, _: &str, _: &str) -> Result<FileDecision> {
        Ok(match self.0 {
            Strategy::Mine => FileDecision::KeepMine,
            Strategy::Upstream => FileDecision::TakeUpstream,
            Strategy::Ask | Strategy::Skip => FileDecision::Skip,
        })
    }
}

/// Pytania w terminalu (wejście/wyjście wstrzykiwane – testowalne).
pub struct Interactive<R, W> {
    input: R,
    output: W,
}

impl<R: BufRead, W: Write> Interactive<R, W> {
    pub fn new(input: R, output: W) -> Self {
        Self { input, output }
    }

    fn ask(&mut self, prompt: &str) -> Result<Option<String>> {
        write!(self.output, "{prompt}")?;
        self.output.flush()?;
        let mut line = String::new();
        if self.input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        Ok(Some(line.trim_end_matches(['\n', '\r']).to_string()))
    }
}

fn show(v: Option<&Value>) -> String {
    match v {
        Some(v) => v.raw.join("\n                      "),
        None => "(brak – klucz nieobecny lub zakomentowany)".into(),
    }
}

fn show_change(c: &Change) -> String {
    match c {
        Change::Set { value, .. } => show(Some(value)),
        Change::Remove => "(usunięty / zakomentowany przez Ciebie)".into(),
    }
}

impl<R: BufRead, W: Write> Resolver for Interactive<R, W> {
    fn key_conflict(&mut self, file: &Path, format: Format, c: &Conflict) -> Result<KeyDecision> {
        writeln!(
            self.output,
            "\nKonflikt w {} – klucz {}",
            file.display(),
            display_key(&c.key)
        )?;
        writeln!(
            self.output,
            "  baza (stara domyślna): {}",
            show(c.base.as_ref())
        )?;
        writeln!(
            self.output,
            "  Twoja wartość:         {}",
            show_change(&c.mine)
        )?;
        writeln!(
            self.output,
            "  nowa (upstream):       {}",
            show(c.theirs.as_ref())
        )?;
        loop {
            let Some(answer) = self.ask("[t] Twoja / [n] nowa / [e] edytuj / [p] pomiń plik: ")?
            else {
                return Ok(KeyDecision::SkipFile);
            };
            match answer.trim().to_lowercase().as_str() {
                "t" | "twoja" => return Ok(KeyDecision::Resolve(Resolution::Mine)),
                "n" | "nowa" => return Ok(KeyDecision::Resolve(Resolution::Theirs)),
                "p" | "pomiń" | "pomin" => return Ok(KeyDecision::SkipFile),
                "e" | "edytuj" => {
                    let hint = match format {
                        Format::Toml | Format::Json => "wartość",
                        _ => "pełną linię",
                    };
                    let Some(raw) = self.ask(&format!("Wpisz {hint}: "))? else {
                        return Ok(KeyDecision::SkipFile);
                    };
                    match formats::validate_custom(format, &c.key, &raw) {
                        Ok(()) => return Ok(KeyDecision::Resolve(Resolution::Custom(raw))),
                        Err(e) => writeln!(self.output, "  ✗ {e:#}")?,
                    }
                }
                _ => writeln!(self.output, "  nie rozumiem – wybierz t, n, e lub p")?,
            }
        }
    }

    fn file_conflict(&mut self, file: &Path, reason: &str, preview: &str) -> Result<FileDecision> {
        writeln!(self.output, "\n{}: {reason}", file.display())?;
        if !preview.is_empty() {
            writeln!(self.output, "{preview}")?;
        }
        loop {
            let Some(answer) = self.ask(
                "[t] zostaw mój plik / [n] weź nowy / [m] zapisz ze znacznikami konfliktu / [p] pomiń: ",
            )?
            else {
                return Ok(FileDecision::Skip);
            };
            match answer.trim().to_lowercase().as_str() {
                "t" => return Ok(FileDecision::KeepMine),
                "n" => return Ok(FileDecision::TakeUpstream),
                "m" => return Ok(FileDecision::WriteMarkers),
                "p" => return Ok(FileDecision::Skip),
                _ => writeln!(self.output, "  nie rozumiem – wybierz t, n, m lub p")?,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn conflict() -> Conflict {
        Conflict {
            key: vec!["options".into(), "ParallelDownloads".into()],
            base: Some(Value {
                norm: vec!["5".into()],
                raw: vec!["ParallelDownloads = 5".into()],
            }),
            mine: Change::Set {
                value: Value {
                    norm: vec!["10".into()],
                    raw: vec!["ParallelDownloads = 10".into()],
                },
                after: None,
            },
            theirs: Some(Value {
                norm: vec!["8".into()],
                raw: vec!["ParallelDownloads = 8".into()],
            }),
        }
    }

    fn run(input: &str) -> (KeyDecision, String) {
        let mut out = Vec::new();
        let d = Interactive::new(Cursor::new(input.to_string()), &mut out)
            .key_conflict(Path::new("/etc/pacman.conf"), Format::Ini, &conflict())
            .unwrap();
        (d, String::from_utf8(out).unwrap())
    }

    #[test]
    fn interactive_shows_only_the_conflicting_key() {
        let (d, out) = run("t\n");
        assert_eq!(d, KeyDecision::Resolve(Resolution::Mine));
        assert!(out.contains("klucz options.ParallelDownloads"));
        assert!(out.contains("baza (stara domyślna): ParallelDownloads = 5"));
        assert!(out.contains("Twoja wartość:         ParallelDownloads = 10"));
        assert!(out.contains("nowa (upstream):       ParallelDownloads = 8"));
    }

    #[test]
    fn interactive_choices() {
        assert_eq!(run("n\n").0, KeyDecision::Resolve(Resolution::Theirs));
        assert_eq!(run("x\np\n").0, KeyDecision::SkipFile);
        assert_eq!(run("").0, KeyDecision::SkipFile);
        // Błędna edycja jest odrzucana, poprawna przyjmowana.
        let (d, out) = run("e\nInny = 1\ne\nParallelDownloads = 3\n");
        assert_eq!(
            d,
            KeyDecision::Resolve(Resolution::Custom("ParallelDownloads = 3".into()))
        );
        assert!(out.contains("musi ustawiać klucz"));
    }

    #[test]
    fn auto_resolver_follows_strategy() {
        let c = conflict();
        let p = Path::new("/x");
        assert_eq!(
            AutoResolver(Strategy::Mine)
                .key_conflict(p, Format::Ini, &c)
                .unwrap(),
            KeyDecision::Resolve(Resolution::Mine)
        );
        assert_eq!(
            AutoResolver(Strategy::Upstream)
                .key_conflict(p, Format::Ini, &c)
                .unwrap(),
            KeyDecision::Resolve(Resolution::Theirs)
        );
        assert_eq!(
            AutoResolver(Strategy::Ask)
                .key_conflict(p, Format::Ini, &c)
                .unwrap(),
            KeyDecision::SkipFile
        );
        assert_eq!(
            AutoResolver(Strategy::Skip)
                .file_conflict(p, "", "")
                .unwrap(),
            FileDecision::Skip
        );
    }
}
