#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, RichText};
use quietmic::{
    dsp::Shared,
    engine::{is_virtual, Devices, Engine, Found},
    settings::{folder, Settings},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const ACCENT: Color32 = Color32::from_rgb(64, 200, 140);
const WARN: Color32 = Color32::from_rgb(240, 180, 70);
const DIM: Color32 = Color32::from_gray(150);

struct App {
    set: Settings,
    saved: Settings,
    devices: Devices,
    shared: Arc<Shared>,
    engine: Option<Engine>,
    hear: bool,
    problem: Option<String>,
    monitor_problem: Option<String>,
    retry_at: Option<Instant>,
    height: f32,
}

fn find<'a>(list: &'a [Found], id: &str) -> Option<&'a Found> {
    list.iter().find(|d| d.id == id)
}

impl App {
    fn new() -> Self {
        let set = Settings::load();
        let mut app = Self {
            saved: set.clone(),
            set,
            devices: Devices::default(),
            shared: Arc::default(),
            engine: None,
            hear: false,
            problem: None,
            monitor_problem: None,
            retry_at: None,
            height: 0.0,
        };
        app.rescan();
        app.push_controls();
        app.restart();
        app
    }

    /// Re-reads the device list. Saved picks that are merely unplugged stay saved.
    fn rescan(&mut self) {
        self.devices = Devices::scan();
        let d = &self.devices;
        let id = |f: Option<&Found>| f.map(|f| f.id.clone()).unwrap_or_default();
        if self.set.input.is_empty() {
            self.set.input = id(d.best_input());
        }
        if self.set.output.is_empty() {
            self.set.output = id(d.best_output());
        }
        if self.set.monitor.is_empty() {
            self.set.monitor = id(d.best_monitor());
        }
    }

    fn push_controls(&self) {
        self.shared.strength.set(self.set.strength);
        self.shared.pitch.set(self.set.pitch);
        self.shared.volume.set(self.set.volume);
    }

    fn restart(&mut self) {
        self.engine = None;
        self.problem = None;
        self.retry_at = None;
        self.shared.level_in.set(0.0);
        self.shared.level_out.set(0.0);
        if !self.set.on {
            return;
        }
        if let Err(e) = self.try_start() {
            self.fail(e);
        }
        self.apply_monitor();
    }

    fn try_start(&mut self) -> Result<(), String> {
        let input = find(&self.devices.inputs, &self.set.input).ok_or("Your microphone isn't connected. Plug it in or pick another one.")?;
        let output = find(&self.devices.outputs, &self.set.output);
        if output.is_some_and(|o| is_virtual(&o.name)) && is_virtual(&input.name) {
            return Err("The microphone is set to the virtual cable, which would loop back into itself. Pick your real microphone.".into());
        }
        let mut engine = Engine::start(input, self.shared.clone())?;
        let result = engine.set_output(output);
        self.engine = Some(engine);
        result
    }

    fn apply_monitor(&mut self) {
        self.monitor_problem = None;
        if let Some(e) = &mut self.engine {
            let to = if self.hear { find(&self.devices.outputs, &self.set.monitor) } else { None };
            self.monitor_problem = e.set_monitor(to).err();
        }
    }

    fn fail(&mut self, why: String) {
        self.problem = Some(why);
        self.retry_at = Some(Instant::now() + Duration::from_secs(2));
    }

    /// Notices unplugged devices and reconnects when they return.
    fn watch(&mut self) {
        if self.retry_at.is_none() {
            if let Some(why) = self.engine.as_ref().and_then(Engine::failure) {
                self.engine = None;
                self.fail(why);
            }
        }
        if self.retry_at.is_some_and(|t| Instant::now() >= t) {
            self.rescan();
            self.restart();
        }
    }

    fn save_if_changed(&mut self) {
        if self.set != self.saved {
            self.set.save();
            self.saved = self.set.clone();
        }
    }

    fn content(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 8.0;
        let full = ui.available_width();

        // Header with the on/off switch
        ui.horizontal(|ui| {
            ui.label(RichText::new("Quiet Mic").size(22.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (text, fill, ink) = if self.set.on { ("ON", ACCENT, Color32::BLACK) } else { ("OFF", Color32::from_gray(70), Color32::WHITE) };
                let b = egui::Button::new(RichText::new(text).size(15.0).strong().color(ink)).fill(fill).min_size(egui::vec2(64.0, 30.0));
                if ui.add(b).clicked() {
                    self.set.on = !self.set.on;
                    self.restart();
                }
            });
        });
        ui.separator();

        // Devices
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("Microphone");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Refresh list").clicked() {
                    self.rescan();
                    changed = true;
                }
            });
        });
        changed |= picker(ui, "in", full, &self.devices.inputs, &mut self.set.input, "No microphone found");
        ui.label("Send clean sound to");
        changed |= picker(ui, "out", full, &self.devices.outputs, &mut self.set.output, "Pick a virtual cable");
        if changed {
            self.restart();
        }
        match find(&self.devices.outputs, &self.set.output) {
            Some(o) if is_virtual(&o.name) => {
                let mic = if o.name.to_lowercase().contains("cable input") { "\"CABLE Output\"" } else { "the virtual cable" };
                ui.label(RichText::new(format!("In your game or Discord, choose {mic} as the microphone.")).color(DIM).small());
            }
            Some(_) => {
                ui.label(RichText::new("That isn't a virtual cable, so games and Discord can't pick it up.").color(WARN).small());
            }
            None => {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(RichText::new("No virtual cable found. Install the free VB-CABLE from ").color(WARN).small());
                    ui.label(RichText::new("vb-audio.com/Cable").color(WARN).strong().small());
                    ui.label(RichText::new(", restart, then press Refresh list. You can still try it with Hear myself.").color(WARN).small());
                });
            }
        }
        ui.separator();

        // Suppression
        slider(ui, "Noise suppression", &mut self.set.strength, 0.0..=1.0);
        slider(ui, "Volume", &mut self.set.volume, 0.0..=3.0);
        let text = if self.set.pitch == 50.0 { "50 (your normal voice)".into() } else { format!("{:.0}", self.set.pitch) };
        let r = track(ui, "Pitch", text, &mut self.set.pitch, 0.0..=100.0, 1.0);
        // The middle catches the handle, so normal is easy to get back to. Double-click works too.
        let double = r.contains_pointer() && ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
        if double || (self.set.pitch - 50.0).abs() <= 2.0 {
            self.set.pitch = 50.0;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Deeper").color(DIM).small());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new("Higher").color(DIM).small()));
        });
        ui.separator();

        // Hear myself
        if ui.checkbox(&mut self.hear, "Hear myself (cleaned sound)").changed() {
            self.apply_monitor();
        }
        if self.hear {
            if picker(ui, "mon", full, &self.devices.outputs, &mut self.set.monitor, "Pick your headphones") {
                self.apply_monitor();
            }
            ui.label(RichText::new("Use headphones. Speakers would feed back into the mic.").color(DIM).small());
            if let Some(p) = &self.monitor_problem {
                ui.label(RichText::new(p).color(WARN).small());
            }
        }
        ui.separator();

        // Meters
        meter(ui, "Mic", self.shared.level_in.get());
        meter(ui, "Clean", self.shared.level_out.get());
        if let Some(p) = &self.problem {
            ui.label(RichText::new(p).color(WARN));
        } else if !self.set.on {
            ui.label(RichText::new("Off. Nothing is being sent.").color(DIM));
        }
        self.push_controls();
    }
}

fn picker(ui: &mut egui::Ui, salt: &str, width: f32, list: &[Found], chosen: &mut String, none: &str) -> bool {
    let current = find(list, chosen).map_or(none, |d| &d.name);
    let mut changed = false;
    egui::ComboBox::from_id_salt(salt).width(width).truncate().selected_text(current).show_ui(ui, |ui| {
        for d in list {
            changed |= ui.selectable_value(chosen, d.id.clone(), &d.name).changed();
        }
    });
    changed
}

fn slider(ui: &mut egui::Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>) {
    let text = format!("{:.0}%", *value * 100.0);
    track(ui, label, text, value, range, 0.01);
}

fn track(ui: &mut egui::Ui, label: &str, text: String, value: &mut f32, range: std::ops::RangeInclusive<f32>, step: f64) -> egui::Response {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(text).strong());
        });
    });
    ui.spacing_mut().slider_width = ui.available_width();
    ui.add(egui::Slider::new(value, range).step_by(step).show_value(false).trailing_fill(true))
}

fn meter(ui: &mut egui::Ui, label: &str, level: f32) {
    ui.horizontal(|ui| {
        ui.add_sized([44.0, 14.0], egui::Label::new(label));
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 10.0), egui::Sense::hover());
        // -60 dB .. 0 dB
        let t = ((20.0 * level.max(1e-6).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
        ui.painter().rect_filled(rect, 5.0, Color32::from_gray(45));
        let mut bar = rect;
        bar.set_width(rect.width() * t);
        ui.painter().rect_filled(bar, 5.0, if t > 0.95 { WARN } else { ACCENT });
    });
}

impl eframe::App for App {
    /// Runs even while minimized, unlike `ui`.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.watch();
        let (minimized, focused) = ctx.input(|i| (i.viewport().minimized.unwrap_or(false), i.focused));
        // Sound runs on its own threads, so the window can nearly sleep while you play.
        let pause = match (minimized, focused, self.set.on) {
            (true, ..) | (_, _, false) => 1000,
            (_, true, _) => 40,
            _ => 250,
        };
        ctx.request_repaint_after(Duration::from_millis(pause));
        if !ctx.input(|i| i.pointer.any_down()) {
            self.save_if_changed();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        egui::CentralPanel::default().frame(egui::Frame::central_panel(ui.style()).inner_margin(16.0)).show(ui, |ui| {
            let height = egui::ScrollArea::vertical().show(ui, |ui| self.content(ui)).content_size.y.ceil() + 32.0;
            // Grow or shrink with the content, e.g. when "Hear myself" opens its options.
            if (height - self.height).abs() > 1.0 {
                self.height = height;
                let size = egui::vec2(ui.ctx().content_rect().width(), height);
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
        });
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.save_if_changed();
    }
}

/// Shown when a copy is already open; two copies would send your voice twice.
struct AlreadyOpen;

impl eframe::App for AlreadyOpen {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.centered_and_justified(|ui| ui.label("Quiet Mic is already open. Check your taskbar."));
        });
    }
}

fn main() -> eframe::Result {
    let lock = folder().and_then(|d| std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(d.join("running.lock")).ok());
    let taken = matches!(lock.as_ref().map(|f| f.try_lock()), Some(Err(std::fs::TryLockError::WouldBlock)));
    let size = if taken { [320.0, 120.0] } else { [380.0, 440.0] };
    // For the title bar and taskbar. The exe file's own icon comes from build.rs.
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size(size).with_min_inner_size([320.0, 120.0]).with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "Quiet Mic",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            cc.egui_ctx.all_styles_mut(|s| {
                s.visuals.selection.bg_fill = Color32::from_rgb(38, 130, 92);
                s.visuals.override_text_color = Some(Color32::from_gray(225));
                s.spacing.interact_size.y = 24.0;
                s.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(11.5));
                s.visuals.widgets.inactive.bg_fill = Color32::from_gray(78);
            });
            Ok(if taken { Box::new(AlreadyOpen) as Box<dyn eframe::App> } else { Box::new(App::new()) })
        }),
    )
}
