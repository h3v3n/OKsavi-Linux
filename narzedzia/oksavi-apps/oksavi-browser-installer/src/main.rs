mod browsers;
mod system;

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui;
use egui::{Align, Color32, Layout, RichText};

use browsers::{Browser, BROWSERS};

const GREEN: Color32 = Color32::from_rgb(61, 220, 132);
const GREEN_DARK: Color32 = Color32::from_rgb(26, 92, 56);
const BG: Color32 = Color32::from_rgb(14, 19, 16);
const PANEL: Color32 = Color32::from_rgb(20, 28, 23);
const CARD: Color32 = Color32::from_rgb(29, 39, 33);
const TEXT: Color32 = Color32::from_rgb(214, 228, 219);
const MUTED: Color32 = Color32::from_rgb(140, 160, 148);
const WARN: Color32 = Color32::from_rgb(240, 180, 90);

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Checking,
    Installed(usize),
    Missing,
}

enum Event {
    Status(usize, Status),
    TaskDone,
}

struct InstallerApp {
    selected: usize,
    chosen_source: Vec<usize>,
    status: Vec<Status>,
    filter: String,
    busy: bool,
    message: Option<(String, bool)>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ctx: egui::Context,
}

impl InstallerApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            selected: 0,
            chosen_source: vec![0; BROWSERS.len()],
            status: vec![Status::Checking; BROWSERS.len()],
            filter: String::new(),
            busy: false,
            message: None,
            tx,
            rx,
            ctx: cc.egui_ctx.clone(),
        };
        app.refresh_all();
        app
    }

    fn refresh_all(&mut self) {
        for entry in self.status.iter_mut() {
            *entry = Status::Checking;
        }
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            for (idx, browser) in BROWSERS.iter().enumerate() {
                let status = match browser.sources.iter().position(system::is_installed) {
                    Some(source_idx) => Status::Installed(source_idx),
                    None => Status::Missing,
                };
                if tx.send(Event::Status(idx, status)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
    }

    fn poll_events(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Status(idx, status) => self.status[idx] = status,
                Event::TaskDone => {
                    self.busy = false;
                    self.message = Some(("Terminal zamknięty. Odświeżam listę przeglądarek...".to_owned(), false));
                    self.refresh_all();
                }
            }
        }
    }

    fn start_task(&mut self, idx: usize, source_idx: usize, install: bool) {
        let browser = &BROWSERS[idx];
        let source = browser.sources[source_idx];
        let script = if install {
            system::install_script(&source)
        } else {
            system::remove_script(&source)
        };

        match system::run_in_terminal(&script) {
            Ok(mut child) => {
                self.busy = true;
                let action = if install { "Instalacja" } else { "Usuwanie" };
                self.message = Some((
                    format!("{action}: {} trwa w oknie terminala. Postępuj zgodnie z instrukcjami w tym oknie.", browser.name),
                    false,
                ));
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                thread::spawn(move || {
                    let _ = child.wait();
                    let _ = tx.send(Event::TaskDone);
                    ctx.request_repaint();
                });
            }
            Err(err) => {
                self.message = Some((format!("Nie udało się otworzyć terminala: {err}"), true));
            }
        }
    }

    fn top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar")
            .frame(egui::Frame::none().fill(PANEL).inner_margin(egui::Margin::symmetric(20.0, 14.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Instalator Przeglądarek").size(22.0).strong().color(GREEN));
                    ui.label(RichText::new("OKsavi Linux").size(14.0).color(MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(!self.busy, egui::Button::new("Odśwież")).clicked() {
                            self.refresh_all();
                        }
                        let installed = self
                            .status
                            .iter()
                            .filter(|s| matches!(s, Status::Installed(_)))
                            .count();
                        ui.label(
                            RichText::new(format!("Zainstalowane: {installed} z {}", BROWSERS.len()))
                                .color(MUTED),
                        );
                    });
                });
            });
    }

    fn bottom_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("bottom_bar")
            .frame(egui::Frame::none().fill(PANEL).inner_margin(egui::Margin::symmetric(20.0, 10.0)))
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(
                        "Instalacja otworzy okno terminala. Gdy pojawi się prośba o hasło, wpisz swoje hasło \
                         i naciśnij Enter. Podczas wpisywania znaki nie są widoczne, to normalne.",
                    )
                    .size(12.5)
                    .color(MUTED),
                );
            });
    }

    fn browser_list(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("browser_list")
            .resizable(false)
            .exact_width(320.0)
            .frame(egui::Frame::none().fill(PANEL).inner_margin(12.0))
            .show(ctx, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("Szukaj przeglądarki...")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(8.0);
                let needle = self.filter.to_lowercase();

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (idx, browser) in BROWSERS.iter().enumerate() {
                            if !matches_filter(browser, &needle) {
                                continue;
                            }
                            let is_selected = self.selected == idx;
                            let fill = if is_selected { GREEN_DARK } else { CARD };
                            let status = self.status[idx];

                            let response = egui::Frame::none()
                                .fill(fill)
                                .rounding(8.0)
                                .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.label(
                                                RichText::new(browser.name)
                                                    .size(15.0)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            );
                                            ui.label(RichText::new(browser.tag).size(12.0).color(MUTED));
                                        });
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            match status {
                                                Status::Installed(_) => {
                                                    ui.label(RichText::new("Zainstalowana").size(12.0).color(GREEN));
                                                }
                                                Status::Checking => {
                                                    ui.label(RichText::new("...").size(12.0).color(MUTED));
                                                }
                                                Status::Missing => {}
                                            }
                                        });
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());

                            if response.clicked() {
                                self.selected = idx;
                            }
                            ui.add_space(4.0);
                        }
                    });
            });
    }

    fn details(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG).inner_margin(28.0))
            .show(ctx, |ui| {
                let idx = self.selected;
                let browser = &BROWSERS[idx];
                let status = self.status[idx];

                ui.label(RichText::new(browser.name).size(30.0).strong().color(Color32::WHITE));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    pill(ui, browser.tag);
                    pill(ui, &format!("Silnik: {}", browser.engine));
                });
                ui.add_space(14.0);
                ui.label(RichText::new(browser.description).size(15.0).color(TEXT));
                ui.add_space(24.0);

                ui.label(RichText::new("Skąd zainstalować?").size(16.0).strong().color(GREEN));
                ui.add_space(6.0);
                for (source_idx, source) in browser.sources.iter().enumerate() {
                    ui.radio_value(
                        &mut self.chosen_source[idx],
                        source_idx,
                        RichText::new(format!("{}   ({})", source.label(), source.id())).size(14.0),
                    );
                }
                let chosen = browser.sources[self.chosen_source[idx]];
                ui.add_space(4.0);
                ui.label(RichText::new(chosen.hint()).size(13.0).color(MUTED));
                ui.add_space(28.0);

                ui.horizontal(|ui| match status {
                    Status::Installed(installed_idx) => {
                        ui.label(
                            RichText::new(format!(
                                "Zainstalowana ({})",
                                browser.sources[installed_idx].label()
                            ))
                            .size(15.0)
                            .strong()
                            .color(GREEN),
                        );
                        ui.add_space(16.0);
                        let remove = egui::Button::new(RichText::new("Odinstaluj").size(15.0))
                            .min_size(egui::vec2(150.0, 40.0));
                        if ui.add_enabled(!self.busy, remove).clicked() {
                            self.start_task(idx, installed_idx, false);
                        }
                    }
                    Status::Missing => {
                        let install = egui::Button::new(
                            RichText::new("Zainstaluj").size(16.0).strong().color(Color32::BLACK),
                        )
                        .fill(GREEN)
                        .min_size(egui::vec2(170.0, 42.0));
                        if ui.add_enabled(!self.busy, install).clicked() {
                            let source_idx = self.chosen_source[idx];
                            self.start_task(idx, source_idx, true);
                        }
                    }
                    Status::Checking => {
                        ui.label(RichText::new("Sprawdzam, czy przeglądarka jest zainstalowana...").color(MUTED));
                    }
                });

                if let Some((text, is_error)) = &self.message {
                    ui.add_space(20.0);
                    let color = if *is_error { WARN } else { TEXT };
                    egui::Frame::none()
                        .fill(CARD)
                        .rounding(8.0)
                        .inner_margin(12.0)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(text.as_str()).size(13.5).color(color));
                        });
                }
            });
    }
}

impl eframe::App for InstallerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events();
        self.top_bar(ctx);
        self.bottom_bar(ctx);
        self.browser_list(ctx);
        self.details(ctx);
    }
}

fn matches_filter(browser: &Browser, needle: &str) -> bool {
    needle.is_empty()
        || browser.name.to_lowercase().contains(needle)
        || browser.tag.to_lowercase().contains(needle)
        || browser.engine.to_lowercase().contains(needle)
}

fn pill(ui: &mut egui::Ui, text: &str) {
    egui::Frame::none()
        .fill(CARD)
        .rounding(12.0)
        .inner_margin(egui::Margin::symmetric(10.0, 4.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).color(GREEN));
        });
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = BG;
    visuals.extreme_bg_color = CARD;
    visuals.hyperlink_color = GREEN;
    visuals.selection.bg_fill = GREEN_DARK;
    visuals.selection.stroke = egui::Stroke::new(1.0, GREEN);
    visuals.widgets.inactive.bg_fill = CARD;
    visuals.widgets.inactive.weak_bg_fill = CARD;
    visuals.widgets.hovered.bg_fill = GREEN_DARK;
    visuals.widgets.hovered.weak_bg_fill = GREEN_DARK;
    visuals.widgets.active.bg_fill = GREEN;
    visuals.widgets.active.weak_bg_fill = GREEN;
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
    ] {
        widget.rounding = egui::Rounding::same(8.0);
    }
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(14.0, 8.0);
    ctx.set_style(style);
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Instalator Przeglądarek")
            .with_app_id("oksavi-browser-installer")
            .with_inner_size([1020.0, 680.0])
            .with_min_inner_size([800.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "oksavi-browser-installer",
        options,
        Box::new(|cc| Ok(Box::new(InstallerApp::new(cc)))),
    )
}
