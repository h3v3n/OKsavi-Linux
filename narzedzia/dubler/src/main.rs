#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use clap::Parser;
use dubler::cli::Cli;
use dubler::runner::SystemRunner;

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Ctrl+C / SIGTERM tylko ustawiają flagę: przebieg kończy się w kontrolowany
    // sposób, a snapshot i kontener są sprzątane.
    let interrupt = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        if let Err(e) = signal_hook::flag::register(sig, interrupt.clone()) {
            eprintln!("dubler: nie można obsłużyć sygnału {sig}: {e}");
        }
    }
    let runner = SystemRunner::new(interrupt.clone());
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    match dubler::app::run(cli, &runner, interrupt, &mut out, &mut err) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("dubler: błąd: {e:#}");
            ExitCode::from(1)
        }
    }
}
