use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use eframe::egui;
use egui::{Align, Color32, Layout, Pos2, RichText, Shape, Stroke, Vec2};

const GREEN: Color32 = Color32::from_rgb(61, 220, 132);
const GREEN_MID: Color32 = Color32::from_rgb(30, 126, 72);
const GREEN_DARK: Color32 = Color32::from_rgb(26, 92, 56);
const BG: Color32 = Color32::from_rgb(14, 19, 16);
const PANEL: Color32 = Color32::from_rgb(20, 28, 23);
const CARD: Color32 = Color32::from_rgb(29, 39, 33);
const TEXT: Color32 = Color32::from_rgb(214, 228, 219);
const MUTED: Color32 = Color32::from_rgb(140, 160, 148);

fn preferred_terminals<'a>() -> Vec<&'a str> {
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_uppercase();
    if desktop.contains("KDE") {
        vec!["konsole", "foot", "ptyxis", "kgx", "gnome-terminal", "xfce4-terminal", "kitty", "alacritty", "ghostty", "xterm"]
    } else if desktop.contains("GNOME") {
        vec!["ptyxis", "kgx", "gnome-terminal", "foot", "konsole", "xfce4-terminal", "kitty", "alacritty", "ghostty", "xterm"]
    } else if desktop.contains("XFCE") {
        vec!["xfce4-terminal", "ptyxis", "kgx", "gnome-terminal", "konsole", "xterm"]
    } else {
        // OKay DE / domyślne środowisko Wayland
        vec!["foot", "ptyxis", "kgx", "gnome-terminal", "konsole", "xfce4-terminal", "kitty", "alacritty", "ghostty", "xterm"]
    }
}

fn preferred_settings<'a>() -> Vec<&'a str> {
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_uppercase();
    if desktop.contains("KDE") {
        vec!["systemsettings", "okay-settings", "gnome-control-center", "xfce4-settings-manager"]
    } else if desktop.contains("GNOME") {
        vec!["gnome-control-center", "okay-settings", "systemsettings", "xfce4-settings-manager"]
    } else if desktop.contains("XFCE") {
        vec!["xfce4-settings-manager", "okay-settings", "systemsettings", "gnome-control-center"]
    } else {
        vec!["okay-settings", "systemsettings", "gnome-control-center", "xfce4-settings-manager"]
    }
}

fn preferred_file_managers<'a>() -> Vec<&'a str> {
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_uppercase();
    if desktop.contains("KDE") {
        vec!["dolphin", "pcmanfm", "nautilus", "thunar"]
    } else if desktop.contains("GNOME") {
        vec!["nautilus", "pcmanfm", "dolphin", "thunar"]
    } else if desktop.contains("XFCE") {
        vec!["thunar", "pcmanfm", "dolphin", "nautilus"]
    } else {
        vec!["pcmanfm", "dolphin", "nautilus", "thunar"]
    }
}

fn config_file_path() -> PathBuf {
    if let Some(cfg) = env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(cfg).join("oksavi").join("welcome.conf");
    }
    if let Some(home) = env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("oksavi")
            .join("welcome.conf");
    }
    PathBuf::from("/tmp/oksavi-welcome.conf")
}

fn load_or_init_autostart() -> (bool, bool) {
    let path = config_file_path();
    if let Ok(content) = fs::read_to_string(&path) {
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("autostart=") {
                let enabled = matches!(val.trim(), "true" | "1" | "yes");
                return (false, enabled);
            }
        }
        return (false, true);
    }
    save_autostart(true);
    (true, true)
}

fn save_autostart(enabled: bool) {
    let path = config_file_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let text = format!("autostart={}\n", if enabled { "true" } else { "false" });
    let _ = fs::write(path, text);
}

fn find_in_path(binary: &str) -> Option<PathBuf> {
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

fn spawn_first_available(candidates: &[&str]) -> bool {
    let has_wayland = env::var_os("WAYLAND_DISPLAY").is_some();
    for bin in candidates {
        if *bin == "foot" && !has_wayland {
            continue;
        }
        if let Some(full) = find_in_path(bin) {
            if Command::new(full).spawn().is_ok() {
                return true;
            }
        }
    }
    false
}

struct WelcomeApp {
    autostart_enabled: bool,
    status_note: Option<String>,
}

impl WelcomeApp {
    fn new(cc: &eframe::CreationContext<'_>, autostart_enabled: bool) -> Self {
        apply_theme(&cc.egui_ctx);
        Self {
            autostart_enabled,
            status_note: None,
        }
    }

    fn draw_oksavi_logo(&self, ui: &mut egui::Ui, diameter: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(diameter), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        let center = rect.center();
        let r = diameter * 0.44;

        painter.circle_filled(center, r * 1.06, Color32::from_rgb(11, 16, 13));
        painter.circle_stroke(center, r, Stroke::new(diameter * 0.075, GREEN));

        let inner_center = Pos2::new(center.x, center.y + r * 0.06);
        painter.circle_stroke(inner_center, r * 0.52, Stroke::new(diameter * 0.042, GREEN_MID));

        let top = Pos2::new(center.x, center.y - r * 0.86);
        let left_tip = Pos2::new(center.x - r * 0.64, center.y + r * 0.62);
        let right_tip = Pos2::new(center.x + r * 0.64, center.y + r * 0.62);
        let mid_cut = Pos2::new(center.x, center.y + r * 0.25);

        painter.add(Shape::convex_polygon(
            vec![top, mid_cut, left_tip],
            GREEN,
            Stroke::NONE,
        ));
        painter.add(Shape::convex_polygon(
            vec![top, right_tip, mid_cut],
            GREEN,
            Stroke::NONE,
        ));
    }

    fn open_browser_installer(&mut self) {
        let candidates = [
            "/usr/local/bin/oksavi-browser-installer",
            "/usr/bin/oksavi-browser-installer",
        ];
        for path in candidates {
            if PathBuf::from(path).is_file() && Command::new(path).spawn().is_ok() {
                self.status_note = Some("Uruchomiono Instalator Przeglądarek.".to_owned());
                return;
            }
        }
        if spawn_first_available(&["oksavi-browser-installer"]) {
            self.status_note = Some("Uruchomiono Instalator Przeglądarek.".to_owned());
        } else {
            self.status_note = Some("Nie znaleziono pliku wykonywalnego oksavi-browser-installer.".to_owned());
        }
    }

    fn open_terminal(&mut self) {
        let candidates = preferred_terminals();
        if spawn_first_available(&candidates) {
            self.status_note = Some("Otwarto nowe okno terminala.".to_owned());
        } else {
            self.status_note = Some("Nie znaleziono zainstalowanego programu terminala.".to_owned());
        }
    }

    fn open_settings(&mut self) {
        let candidates = preferred_settings();
        if spawn_first_available(&candidates) {
            self.status_note = Some("Otwarto Ustawienia Systemu.".to_owned());
        }
    }

    fn open_files(&mut self) {
        let candidates = preferred_file_managers();
        if spawn_first_available(&candidates) {
            self.status_note = Some("Otwarto Menedżer Plików.".to_owned());
        }
    }
}

impl eframe::App for WelcomeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("welcome_top")
            .frame(egui::Frame::none().fill(PANEL).inner_margin(egui::Margin::symmetric(22.0, 12.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Powitanie OKsavi Linux").size(18.0).strong().color(GREEN));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new("Wydanie LTS (linux-lts)").size(13.0).color(MUTED));
                    });
                });
            });

        egui::TopBottomPanel::bottom("welcome_bottom")
            .frame(egui::Frame::none().fill(PANEL).inner_margin(egui::Margin::symmetric(22.0, 12.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let changed = ui
                        .checkbox(
                            &mut self.autostart_enabled,
                            RichText::new("Uruchamiaj tę aplikację przy każdym włączeniu komputera")
                                .size(13.5)
                                .color(TEXT),
                        )
                        .changed();
                    if changed {
                        save_autostart(self.autostart_enabled);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Zamknij").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG).inner_margin(26.0))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(4.0);
                    self.draw_oksavi_logo(ui, 124.0);
                    ui.add_space(10.0);

                    ui.horizontal(|ui| {
                        let width = ui.available_width();
                        ui.add_space((width - 250.0).max(0.0) * 0.5);
                        ui.label(RichText::new("OKsavi").size(32.0).strong().color(Color32::WHITE));
                        ui.label(RichText::new("linux").size(32.0).color(GREEN));
                    });

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Witaj w swoim nowym systemie! Wszystko jest gotowe do codziennej pracy i grania.",
                        )
                        .size(15.0)
                        .color(TEXT),
                    );
                    ui.add_space(18.0);

                    egui::Frame::none()
                        .fill(CARD)
                        .rounding(12.0)
                        .inner_margin(egui::Margin::symmetric(24.0, 18.0))
                        .show(ui, |ui| {
                            ui.set_max_width(620.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("Szybki start")
                                        .size(16.0)
                                        .strong()
                                        .color(GREEN),
                                );
                                ui.add_space(12.0);

                                let browser_btn = egui::Button::new(
                                    RichText::new("Otwórz Instalator Przeglądarek")
                                        .size(16.0)
                                        .strong()
                                        .color(Color32::BLACK),
                                )
                                .fill(GREEN)
                                .min_size(egui::vec2(340.0, 44.0));
                                if ui.add(browser_btn).clicked() {
                                    self.open_browser_installer();
                                }

                                ui.add_space(8.0);

                                let term_btn = egui::Button::new(
                                    RichText::new("Otwórz Terminal (z logo OKsavi)")
                                        .size(15.0)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .min_size(egui::vec2(340.0, 40.0));
                                if ui.add(term_btn).clicked() {
                                    self.open_terminal();
                                }

                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    let w = ui.available_width();
                                    ui.add_space((w - 340.0).max(0.0) * 0.5);
                                    let settings_btn = egui::Button::new(
                                        RichText::new("Ustawienia Systemu").size(13.5).color(TEXT),
                                    )
                                    .min_size(egui::vec2(165.0, 34.0));
                                    if ui.add(settings_btn).clicked() {
                                        self.open_settings();
                                    }

                                    let files_btn = egui::Button::new(
                                        RichText::new("Menedżer Plików").size(13.5).color(TEXT),
                                    )
                                    .min_size(egui::vec2(165.0, 34.0));
                                    if ui.add(files_btn).clicked() {
                                        self.open_files();
                                    }
                                });
                            });
                        });

                    if let Some(note) = &self.status_note {
                        ui.add_space(12.0);
                        ui.label(RichText::new(note).size(13.0).color(GREEN));
                    }
                });
            });
    }
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = BG;
    visuals.extreme_bg_color = CARD;
    visuals.hyperlink_color = GREEN;
    visuals.selection.bg_fill = GREEN_DARK;
    visuals.selection.stroke = Stroke::new(1.0, GREEN);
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
    let is_autostart_call = env::args().any(|a| a == "--autostart");
    let (is_first_run, autostart_enabled) = load_or_init_autostart();

    if is_autostart_call && !is_first_run && !autostart_enabled {
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Powitanie OKsavi Linux")
            .with_app_id("oksavi-welcome")
            .with_inner_size([740.0, 560.0])
            .with_min_inner_size([640.0, 500.0]),
        ..Default::default()
    };

    eframe::run_native(
        "oksavi-welcome",
        options,
        Box::new(move |cc| Ok(Box::new(WelcomeApp::new(cc, autostart_enabled)))),
    )
}
