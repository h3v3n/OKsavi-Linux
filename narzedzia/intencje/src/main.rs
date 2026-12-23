use std::process::ExitCode;

use clap::Parser;
use intencje::cli::Cli;

fn main() -> ExitCode {
    match intencje::app::run(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("intencje: błąd: {e:#}");
            ExitCode::from(1)
        }
    }
}
