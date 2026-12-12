//! VG: the "Update required" screen (version_gate.rs). Shown instead of every other screen while the gateway says this launcher is
//! out of date; PLAY is not reachable from it.

use egui::RichText;

use super::theme as t;
use crate::version_gate::{self, Outdated};

pub fn screen(ui: &mut egui::Ui, o: &Outdated) {
    let w = ui.available_width().min(680.0);
    ui.add_space(14.0);
    t::kicker(ui, "Update required");
    ui.label(t::title("A new launcher is out"));
    ui.add_space(6.0);
    ui.label(t::subtitle("The world only lets the current launcher in. Download it, then start it instead of this one: your sign-in, disc and settings carry over."));
    ui.add_space(16.0);
    t::card().show(ui, |ui| {
        ui.set_width(w - 48.0);
        ui.horizontal(|ui| {
            t::chip(ui, t::WARN, "Out of date");
        });
        ui.add_space(6.0);
        ui.label(RichText::new(&o.message).color(t::BONE));
        ui.add_space(10.0);
        ui.label(t::caps("This launcher"));
        ui.label(RichText::new(crate::config::VERSION).monospace().color(t::BONE));
        if let Some(min) = &o.min {
            ui.add_space(4.0);
            ui.label(t::caps("The world needs"));
            ui.label(RichText::new(format!("{min} or newer")).monospace().color(t::BONE));
        }
        ui.add_space(4.0);
        ui.label(t::caps("Download page"));
        ui.label(RichText::new(&o.url).monospace().color(t::DUST));
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if t::primary(ui, "Open the download page", true, 280.0).clicked() {
                version_gate::open_url(&o.url);
            }
            ui.add_space(8.0);
            if t::secondary(ui, "Check again").clicked() {
                version_gate::spawn_check(ui.ctx());
            }
        });
    });
}
