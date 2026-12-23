mod core;

use std::io::{Read, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

use eframe::egui::{self, Color32, RichText};

const HELPER: &str = "/usr/lib/oksavi/aktualizacje-root";
const GREEN: Color32 = Color32::from_rgb(46, 204, 113);
const RED: Color32 = Color32::from_rgb(255, 107, 107);
const YELLOW: Color32 = Color32::from_rgb(241, 196, 15);

enum Msg {
    Checked(Result<Vec<core::Update>, String>),
    Output(Vec<u8>),
    Finished { code: i32, changed: Vec<String> },
}

#[derive(PartialEq)]
enum State {
    Checking,
    Ready,
    Updating,
}

struct App {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    state: State,
    updates: Vec<core::Update>,
    log: Vec<u8>,
    stdin: Option<ChildStdin>,
    prompt: Option<core::Prompt>,
    answer: String,
    status: (Color32, String),
    reboot: bool,
    ask_close: bool,
    close_allowed: bool,
}

fn output_of(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// Lista aktualizacji bez roota: osobna kopia bazy, więc system nigdy nie jest „zsynchronizowany bez -u”.
fn check() -> Result<Vec<core::Update>, String> {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("{}/.cache", std::env::var("HOME").unwrap_or_default()));
    let db = format!("{base}/oksavi-aktualizacje");
    let out = Command::new("checkupdates")
        .arg("--nocolor")
        .env("CHECKUPDATES_DB", &db)
        .output()
        .map_err(|e| format!("Nie można uruchomić checkupdates: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(core::parse_updates(
            &String::from_utf8_lossy(&out.stdout),
            &output_of("pacman", &["--dbpath", &db, "-Sl"]),
        )),
        Some(2) => Ok(Vec::new()),
        _ => {
            // checkupdates ukrywa błąd pacmana, więc powtarzamy jego synchronizację, żeby go zobaczyć
            let why = Command::new("fakeroot")
                .args([
                    "--",
                    "pacman",
                    "-Sy",
                    "--disable-sandbox-filesystem",
                    "--logfile",
                    "/dev/null",
                    "--dbpath",
                    &db,
                ])
                .output()
                .map(|o| {
                    format!(
                        "{}{}",
                        String::from_utf8_lossy(&o.stdout),
                        String::from_utf8_lossy(&o.stderr)
                    )
                })
                .unwrap_or_default();
            let explain =
                core::explain_error(&why).unwrap_or("Nie udało się sprawdzić aktualizacji.");
            Err(format!("{explain}\n\n{}", why.trim()))
        }
    }
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let mut app = App {
            tx,
            rx,
            state: State::Ready,
            updates: Vec::new(),
            log: Vec::new(),
            stdin: None,
            prompt: None,
            answer: String::new(),
            status: (Color32::GRAY, String::new()),
            reboot: false,
            ask_close: false,
            close_allowed: false,
        };
        app.start_check(ctx);
        app
    }

    fn start_check(&mut self, ctx: &egui::Context) {
        self.state = State::Checking;
        self.status = (Color32::GRAY, "Sprawdzam aktualizacje…".into());
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(Msg::Checked(check()));
            ctx.request_repaint();
        });
    }

    fn start_update(&mut self, ctx: &egui::Context) {
        let before = output_of("pacman", &["-Q"]);
        let child = Command::new("pkexec")
            .arg(HELPER)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                self.status = (RED, format!("Nie można uruchomić pkexec: {e}"));
                return;
            }
        };
        self.state = State::Updating;
        self.log.clear();
        self.reboot = false;
        self.status = (YELLOW, "Trwa aktualizacja. Nie wyłączaj komputera.".into());
        self.stdin = child.stdin.take();
        let pipes: [Option<Box<dyn Read + Send>>; 2] = [
            child.stdout.take().map(|p| Box::new(p) as _),
            child.stderr.take().map(|p| Box::new(p) as _),
        ];
        let readers: Vec<_> = pipes
            .into_iter()
            .flatten()
            .map(|mut pipe| {
                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = pipe.read(&mut buf) {
                        if n == 0 || tx.send(Msg::Output(buf[..n].to_vec())).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                })
            })
            .collect();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
            for r in readers {
                let _ = r.join();
            }
            let changed = core::changed_packages(&before, &output_of("pacman", &["-Q"]));
            let _ = tx.send(Msg::Finished { code, changed });
            ctx.request_repaint();
        });
    }

    fn finished(&mut self, code: i32, changed: Vec<String>) {
        self.stdin = None;
        self.prompt = None;
        self.ask_close = false;
        self.state = State::Ready;
        let release = output_of("uname", &["-r"]);
        let kernel = std::path::Path::new("/usr/lib/modules")
            .join(release.trim())
            .join("vmlinuz")
            .exists();
        self.reboot = !changed.is_empty() && core::needs_reboot(&changed, kernel);
        let log = String::from_utf8_lossy(&self.log);
        self.status = match code {
            0 if changed.is_empty() => (Color32::GRAY, "Nic nie zostało zmienione.".into()),
            0 => {
                self.updates.clear();
                (
                    GREEN,
                    format!("Gotowe. Zaktualizowane pakiety: {}.", changed.len()),
                )
            }
            126 | 127 if changed.is_empty() => (
                YELLOW,
                "Nie podano hasła administratora. Nic nie zostało zmienione.".into(),
            ),
            _ => {
                let end = if changed.is_empty() {
                    " Nic nie zostało zmienione."
                } else {
                    ""
                };
                let why = core::explain_error(&log)
                    .unwrap_or("Aktualizacja nie powiodła się. Szczegóły są w logu poniżej.");
                (RED, format!("{why}{end}"))
            }
        };
    }

    fn reply(&mut self, text: &str) {
        if let Some(stdin) = &mut self.stdin {
            let _ = writeln!(stdin, "{text}").and_then(|_| stdin.flush());
        }
        // Odpowiedzi nie dopisujemy do logu: gdy wejście nie jest terminalem, pacman sam ją
        // powtarza. Pytanie wykrywamy tylko po nowym wyjściu, więc nie wróci drugi raz.
        self.prompt = None;
        self.answer.clear();
    }

    fn question_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.prompt.clone() else {
            return;
        };
        let log = String::from_utf8_lossy(&self.log);
        let lines: Vec<&str> = log.lines().collect();
        let context = lines[lines.len().saturating_sub(12)..].join("\n");
        egui::Window::new("Pacman pyta")
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(620.0);
                ui.label(RichText::new(context).monospace());
                ui.separator();
                match prompt {
                    core::Prompt::YesNo { yes, no, default_yes } => {
                        ui.label("Zdecyduj. Jeśli nie wiesz, wybierz „Nie”: aktualizacja zwykle się wtedy przerwie bez zmian.");
                        let (t, n, enter) = ctx.input(|i| (i.key_pressed(egui::Key::T), i.key_pressed(egui::Key::N), i.key_pressed(egui::Key::Enter)));
                        ui.horizontal(|ui| {
                            let mark = |label: &str, is_default: bool| if is_default { format!("{label} (domyślnie, Enter)") } else { label.to_string() };
                            if ui.button(mark("Tak (T)", default_yes)).clicked() || t || (enter && default_yes) {
                                self.reply(&yes);
                            } else if ui.button(mark("Nie (N)", !default_yes)).clicked() || n || (enter && !default_yes) {
                                self.reply(&no);
                            }
                        });
                    }
                    core::Prompt::Text => {
                        ui.label("Wpisz odpowiedź. Puste pole oznacza wartość domyślną.");
                        let edit = ui.text_edit_singleline(&mut self.answer);
                        edit.request_focus();
                        if ui.button("Wyślij (Enter)").clicked() || ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                            let text = self.answer.clone();
                            self.reply(&text);
                        }
                    }
                }
            });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Checked(Ok(list)) => {
                    self.state = State::Ready;
                    self.status = if list.is_empty() {
                        (GREEN, "System jest aktualny.".into())
                    } else {
                        (YELLOW, format!("Dostępne aktualizacje: {}.", list.len()))
                    };
                    self.updates = list;
                }
                Msg::Checked(Err(e)) => {
                    self.state = State::Ready;
                    self.updates.clear();
                    let (head, raw) = e.split_once("\n\n").unwrap_or((&e, ""));
                    self.status = (RED, head.to_string());
                    self.log = raw.as_bytes().to_vec();
                }
                Msg::Output(bytes) => {
                    self.log.extend_from_slice(&bytes);
                    self.prompt = core::detect_prompt(&String::from_utf8_lossy(&self.log));
                }
                Msg::Finished { code, changed } => self.finished(code, changed),
            }
        }

        // zamykanie w trakcie transakcji
        if ctx.input(|i| i.viewport().close_requested())
            && self.state == State::Updating
            && !self.close_allowed
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask_close = true;
        }

        let idle = self.state == State::Ready;
        let (f5, ctrl_u) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::F5),
                i.modifiers.ctrl && i.key_pressed(egui::Key::U),
            )
        });

        egui::TopBottomPanel::top("gora").show(ctx, |ui| {
            ui.add_space(8.0);
            ui.heading("Aktualizacje OKsavi");
            ui.label(RichText::new(&self.status.1).color(self.status.0).strong());
            if self.reboot {
                ui.label(
                    RichText::new("Uruchom komputer ponownie, żeby zmiany zaczęły działać.")
                        .color(YELLOW)
                        .strong(),
                );
            }
            ui.horizontal(|ui| {
                if (ui
                    .add_enabled(idle, egui::Button::new("Sprawdź ponownie (F5)"))
                    .clicked()
                    || f5)
                    && idle
                {
                    self.log.clear();
                    self.start_check(ctx);
                }
                let can = idle && !self.updates.is_empty();
                if (ui
                    .add_enabled(can, egui::Button::new("Zaktualizuj wszystko (Ctrl+U)"))
                    .clicked()
                    || ctrl_u)
                    && can
                {
                    self.start_update(ctx);
                }
                if self.state != State::Ready {
                    ui.spinner();
                }
            });
            ui.add_space(6.0);
        });

        egui::TopBottomPanel::bottom("log")
            .resizable(true)
            .default_height(230.0)
            .show(ctx, |ui| {
                ui.label("Log");
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let log = String::from_utf8_lossy(&self.log);
                        let tail: Vec<&str> = log.lines().rev().take(400).collect();
                        ui.label(
                            RichText::new(tail.into_iter().rev().collect::<Vec<_>>().join("\n"))
                                .monospace(),
                        );
                    });
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.updates.is_empty() {
                        return;
                    }
                    egui::Grid::new("lista")
                        .striped(true)
                        .num_columns(4)
                        .spacing([24.0, 4.0])
                        .show(ui, |ui| {
                            for h in ["Pakiet", "Obecna wersja", "Nowa wersja", "Źródło"] {
                                ui.label(RichText::new(h).strong());
                            }
                            ui.end_row();
                            for u in &self.updates {
                                ui.label(&u.name);
                                ui.label(&u.old);
                                ui.label(&u.new);
                                ui.label(if u.repo == "OKsavi" {
                                    RichText::new(u.repo).color(GREEN)
                                } else {
                                    RichText::new(u.repo)
                                });
                                ui.end_row();
                            }
                        });
                });
        });

        self.question_window(ctx);

        if self.ask_close {
            egui::Window::new("Aktualizacja trwa")
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label("Zamknąć okno? Instalacja będzie trwała w tle i nie wolno wyłączać komputera.\nNa pytania, które pacman jeszcze zada, odpowiedzią będzie „nie”.");
                    ui.horizontal(|ui| {
                        if ui.button("Zostań (Esc)").clicked() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                            self.ask_close = false;
                        }
                        if ui.button("Zamknij okno").clicked() {
                            self.close_allowed = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Aktualizacje OKsavi")
            .with_app_id("oksavi-aktualizacje")
            .with_inner_size([760.0, 560.0])
            .with_min_inner_size([560.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "oksavi-aktualizacje",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))),
    )
}
