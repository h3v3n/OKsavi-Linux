use std::process::ExitCode;

use adopcja::cli::Cli;
use clap::Parser;

fn main() -> ExitCode {
    match adopcja::app::run(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("adopcja: błąd: {e:#}");
            ExitCode::from(1)
        }
    }
}
