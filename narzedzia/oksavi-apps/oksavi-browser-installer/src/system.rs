use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::browsers::Source;

const FLATHUB_URL: &str = "https://dl.flathub.org/repo/flathub.flatpakrepo";
static SCRIPT_SEQ: AtomicUsize = AtomicUsize::new(1);

struct TerminalSpec {
    binary: &'static str,
    args: &'static [&'static str],
    wayland_only: bool,
}

const TERMINALS: &[TerminalSpec] = &[
    TerminalSpec { binary: "foot", args: &["-T", "Instalator Przeglądarek"], wayland_only: true },
    TerminalSpec { binary: "ptyxis", args: &["--standalone", "--"], wayland_only: false },
    TerminalSpec { binary: "kgx", args: &["-e"], wayland_only: false },
    TerminalSpec { binary: "gnome-terminal", args: &["--wait", "--"], wayland_only: false },
    TerminalSpec { binary: "konsole", args: &["--hide-menubar", "-e"], wayland_only: false },
    TerminalSpec { binary: "xfce4-terminal", args: &["--disable-server", "-x"], wayland_only: false },
    TerminalSpec { binary: "kitty", args: &[], wayland_only: false },
    TerminalSpec { binary: "alacritty", args: &["-e"], wayland_only: false },
    TerminalSpec { binary: "ghostty", args: &["-e"], wayland_only: false },
    TerminalSpec { binary: "wezterm", args: &["start", "--"], wayland_only: false },
    TerminalSpec { binary: "qterminal", args: &["-e"], wayland_only: false },
    TerminalSpec { binary: "lxterminal", args: &["-e"], wayland_only: false },
    TerminalSpec { binary: "mate-terminal", args: &["--disable-factory", "-x"], wayland_only: false },
    TerminalSpec { binary: "xterm", args: &["-e"], wayland_only: false },
];

pub fn is_installed(source: &Source) -> bool {
    let status = match source {
        Source::Repo(pkg) | Source::Aur(pkg) => Command::new("pacman")
            .args(["-Q", *pkg])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
        Source::Flatpak(app_id) => Command::new("flatpak")
            .args(["info", *app_id])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
    };
    status.map(|s| s.success()).unwrap_or(false)
}

pub fn install_script(source: &Source) -> String {
    let body = match source {
        Source::Repo(pkg) => format!("sudo pacman -S --needed --noconfirm {pkg}"),
        Source::Flatpak(app_id) => format!(
            "sudo flatpak remote-add --if-not-exists flathub {FLATHUB_URL} && sudo flatpak install -y flathub {app_id}"
        ),
        // Poligraf pokazuje raport i pyta (domyślnie "nie"). Nigdy nie dodawać tu --noconfirm.
        Source::Aur(pkg) => format!("poligraf install --ask {pkg}"),
    };
    // Kod 1 poligrafa to odmowa użytkownika, błędy mają kod 2.
    wrap_script(&body, matches!(source, Source::Aur(_)))
}

pub fn remove_script(source: &Source) -> String {
    let body = match source {
        Source::Repo(pkg) | Source::Aur(pkg) => format!("sudo pacman -Rns --noconfirm {pkg}"),
        Source::Flatpak(app_id) => format!("sudo flatpak uninstall -y {app_id}"),
    };
    wrap_script(&body, false)
}

fn wrap_script(body: &str, one_means_declined: bool) -> String {
    let declined = if one_means_declined {
        "elif [ $code -eq 1 ]; then\n\
             echo 'Nie zainstalowano przeglądarki.'\n"
    } else {
        ""
    };
    format!(
        "#!/usr/bin/env bash\n\
         trap 'rm -f -- \"${{0}}\" 2>/dev/null || true' EXIT INT TERM HUP\n\
         echo\n\
         printf '==> %s\\n' {quoted_body}\n\
         echo\n\
         echo 'Jeśli pojawi się prośba o hasło, wpisz swoje hasło i naciśnij Enter (znaki nie będą widoczne).'\n\
         echo\n\
         {body}\n\
         code=$?\n\
         echo\n\
         if [ $code -eq 0 ]; then\n\
             echo 'Gotowe! Możesz zamknąć to okno.'\n\
         {declined}\
         else\n\
             echo \"Coś poszło nie tak (kod błędu: $code).\"\n\
         fi\n\
         echo\n\
         read -rp 'Naciśnij Enter, aby zamknąć okno...' _\n",
        quoted_body = shell_single_quote(body),
        body = body,
    )
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn write_temp_script(content: &str) -> io::Result<PathBuf> {
    let seq = SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = env::temp_dir().join(format!("oksavi-browser-task-{}-{seq}.sh", std::process::id()));
    fs::write(&path, content)?;
    let perms = fs::Permissions::from_mode(0o700);
    fs::set_permissions(&path, perms)?;
    Ok(path)
}

fn find_in_path(binary: &str) -> Option<PathBuf> {
    if binary.contains('/') {
        let direct = PathBuf::from(binary);
        if direct.is_file() {
            return Some(direct);
        }
    }
    if let Some(path) = env::var_os("PATH") {
        if let Some(found) = env::split_paths(&path)
            .map(|dir| dir.join(binary))
            .find(|candidate| candidate.is_file())
        {
            return Some(found);
        }
    }
    for fallback_dir in ["/usr/local/bin", "/usr/bin", "/bin"] {
        let candidate = PathBuf::from(fallback_dir).join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn preferred_order<'a>() -> Vec<&'a str> {
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_uppercase();
    if desktop.contains("KDE") {
        vec!["konsole", "foot", "ptyxis", "kgx", "gnome-terminal", "xfce4-terminal"]
    } else if desktop.contains("GNOME") {
        vec!["ptyxis", "kgx", "gnome-terminal", "foot", "konsole", "xfce4-terminal"]
    } else if desktop.contains("XFCE") {
        vec!["xfce4-terminal", "ptyxis", "kgx", "gnome-terminal", "konsole", "xterm"]
    } else {
        // OKay DE (Wayfire / labwc) / inne środowiska Wayland i X11
        vec!["foot", "ptyxis", "kgx", "gnome-terminal", "konsole", "xfce4-terminal"]
    }
}

pub fn run_in_terminal(script: &str) -> io::Result<Child> {
    let script_path = write_temp_script(script)?;
    let has_wayland = env::var_os("WAYLAND_DISPLAY").is_some();

    if let Ok(term_env) = env::var("TERMINAL") {
        let term_name = term_env.trim();
        if !term_name.is_empty() {
            let matched_spec = TERMINALS.iter().find(|s| {
                term_name == s.binary
                    || term_name.ends_with(&format!("/{}", s.binary))
                    || term_name.starts_with(&format!("{} ", s.binary))
            });
            if let Some(spec) = matched_spec {
                if !spec.wayland_only || has_wayland {
                    if let Some(path) = find_in_path(spec.binary) {
                        if let Ok(child) = Command::new(path).args(spec.args).arg(&script_path).spawn() {
                            return Ok(child);
                        }
                    }
                }
            } else if let Some(path) = find_in_path(term_name) {
                if let Ok(child) = Command::new(&path).arg("-e").arg(&script_path).spawn() {
                    return Ok(child);
                }
                if let Ok(child) = Command::new(&path).arg(&script_path).spawn() {
                    return Ok(child);
                }
            }
        }
    }

    let order = preferred_order();
    let mut specs: Vec<&TerminalSpec> = Vec::with_capacity(TERMINALS.len());
    for name in &order {
        if let Some(spec) = TERMINALS.iter().find(|s| s.binary == *name) {
            specs.push(spec);
        }
    }
    for spec in TERMINALS {
        if !order.contains(&spec.binary) {
            specs.push(spec);
        }
    }

    let mut last_err: Option<io::Error> = None;
    for spec in specs {
        if spec.wayland_only && !has_wayland {
            continue;
        }
        if let Some(path) = find_in_path(spec.binary) {
            match Command::new(path).args(spec.args).arg(&script_path).spawn() {
                Ok(child) => return Ok(child),
                Err(err) => last_err = Some(err),
            }
        }
    }

    let _ = fs::remove_file(&script_path);
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "nie znaleziono programu terminala (np. foot, ptyxis, kgx, gnome-terminal, konsole, xfce4-terminal)",
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uruchamia skrypt instalacji z udawanym `poligraf`, `yay` i `sudo` w PATH.
    fn run_aur_script(poligraf_exit: i32) -> (String, String) {
        let dir = env::temp_dir().join(format!(
            "oksavi-bi-test-{}-{poligraf_exit}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        for (name, code) in [("poligraf", poligraf_exit), ("yay", 0), ("sudo", 0)] {
            let path = dir.join(name);
            fs::write(
                &path,
                format!("#!/bin/sh\necho \"{name} $*\" >> \"{}/log\"\nexit {code}\n", dir.display()),
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let script = dir.join("skrypt.sh");
        fs::write(&script, install_script(&Source::Aur("pakiet-testowy"))).unwrap();
        let out = Command::new("bash")
            .arg(&script)
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let log = fs::read_to_string(dir.join("log")).unwrap_or_default();
        fs::remove_dir_all(&dir).unwrap();
        (log, String::from_utf8_lossy(&out.stdout).into_owned())
    }

    #[test]
    fn aur_is_installed_only_through_poligraf_with_questions() {
        let (log, _) = run_aur_script(0);
        assert_eq!(log, "poligraf install --ask pakiet-testowy\n");
    }

    #[test]
    fn refusing_is_not_reported_as_a_failure() {
        let (_, out) = run_aur_script(1);
        assert!(out.contains("Nie zainstalowano przeglądarki"), "{out}");
        assert!(!out.contains("Coś poszło nie tak"), "{out}");
        assert!(!out.contains("Gotowe!"), "{out}");
    }

    #[test]
    fn a_poligraf_error_is_reported_as_a_failure() {
        let (_, out) = run_aur_script(2);
        assert!(out.contains("Coś poszło nie tak (kod błędu: 2)"), "{out}");
    }
}
