//! Uruchamiany wyłącznie przez pkexec. Nie przyjmuje argumentów i robi jedną rzecz:
//! pełną aktualizację (`pacman -Syu`) jako osobną jednostkę systemd. Dzięki temu zamknięcie okna,
//! wylogowanie czy awaria aplikacji nie zabijają trwającej transakcji (usługi systemd ignorują
//! SIGPIPE), a nazwa jednostki nie pozwala uruchomić dwóch naraz. Zamknięte wejście oznacza
//! odpowiedź „nie” na każde kolejne pytanie pacmana.
use std::os::unix::process::CommandExt;
use std::process::Command;

fn main() {
    if std::env::args_os().len() > 1 {
        eprintln!("aktualizacje-root nie przyjmuje argumentów");
        std::process::exit(2);
    }
    let lang = std::fs::read_to_string("/etc/locale.conf")
        .ok()
        .and_then(|t| {
            t.lines().find_map(|l| {
                l.strip_prefix("LANG=")
                    .map(|v| v.trim_matches('"').to_string())
            })
        })
        .filter(|v| {
            !v.is_empty()
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_.@-".contains(c))
        })
        .unwrap_or_else(|| "C.UTF-8".to_string());
    let err = Command::new("/usr/bin/systemd-run")
        .args([
            "--pipe",
            "--wait",
            "--collect",
            "--quiet",
            "--unit=oksavi-aktualizacja",
        ])
        .arg(format!("--setenv=LANG={lang}"))
        // jeden strumień (kolejność zachowana), bez buforowania, żeby pytania były widoczne od razu
        .args([
            "/usr/bin/sh",
            "-c",
            "exec /usr/bin/stdbuf -o0 -e0 /usr/bin/pacman -Syu 2>&1",
        ])
        .env_clear()
        .exec();
    eprintln!("Nie można uruchomić systemd-run: {err}");
    std::process::exit(1);
}
