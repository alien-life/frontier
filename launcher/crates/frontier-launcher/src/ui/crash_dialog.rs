//! CR: the "Send a crash report?" dialog (crash.rs, crash_send.rs). Shown over any screen while no game runs, for the newest
//! pending report: what happened, what would be sent (expandable), an optional note, Send / Don't send. Nothing is uploaded
//! without the click; Esc or a click beside the dialog keeps the report for the next start.
//! ServerRE CX1 (PLAN_CX1 I4): the v2 parts are listed, and "Include a screenshot" (on by default) drops the game's screenshot
//! from the bundle before it is sent (crash::without_screenshot).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use egui::{RichText, Stroke};

use super::theme as t;
use crate::crash::{self, Case, Pending, Scrubber};
use crate::crash_send::Outcome;

type Slot<T> = Arc<Mutex<Option<T>>>;

pub struct CrashUi {
    dir: PathBuf,
    pending: Vec<Pending>,
    building: Option<Slot<Option<Pending>>>,
    sending: Option<(String, Slot<Outcome>)>,
    /// After a send: (sent, the line to show) until OK.
    result: Option<(bool, String)>,
    note: String,
    /// CX1: send the game's screenshot (when the report has one).
    screenshot: bool,
    /// Not offered again in this run (Esc, a failed send).
    hidden: bool,
}

fn spawn<T: Send + 'static>(ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) -> Slot<T> {
    let slot: Slot<T> = Arc::new(Mutex::new(None));
    let (s, ctx) = (slot.clone(), ctx.clone());
    std::thread::spawn(move || {
        let v = f();
        *s.lock().unwrap() = Some(v);
        ctx.request_repaint();
    });
    slot
}

fn size_text(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1 << 20 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1 << 20) as f64)
    }
}

fn title_for(kind: &str) -> &'static str {
    match kind {
        "frozen" => "The game froze",
        "launcher_panic" => "The launcher crashed",
        "killed" => "The game was ended",
        // CX1: the death note's graphics end, and the game's own halt
        "device_lost" => "The graphics device was lost",
        "game_halt" | "vhalt" | "bugcheck" => "The game stopped",
        _ => "The game crashed",
    }
}

impl CrashUi {
    /// The reports waiting on this computer (a previous run's launcher panic becomes one here).
    pub fn load(paths: &crate::paths::Paths) -> CrashUi {
        let dir = crash::dir(paths);
        let _ = crash::adopt_panic(paths, &Scrubber::current());
        let pending = crash::load(&dir, crash::now_unix());
        CrashUi { dir, pending, building: None, sending: None, result: None, note: String::new(), screenshot: true, hidden: false }
    }

    /// A session ended; `case` is Some when it crashed. The bundle is built off the UI thread (the log readers finish first).
    pub fn session_ended(&mut self, ctx: &egui::Context, case: Option<Case>) {
        let Some(case) = case else { return };
        let dir = self.dir.clone();
        self.hidden = false;
        self.building = Some(spawn(ctx, move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            crash::record(&dir, &case, &Scrubber::current())
        }));
    }

    fn poll(&mut self) {
        let built = self.building.as_ref().and_then(|slot| slot.lock().unwrap().take());
        if let Some(r) = built {
            self.building = None;
            if r.is_some() {
                self.pending = crash::load(&self.dir, crash::now_unix());
            }
        }
        let done = self.sending.as_ref().and_then(|(id, slot)| slot.lock().unwrap().take().map(|o| (id.clone(), o)));
        if let Some((id, o)) = done {
            self.sending = None;
            self.result = Some(match o {
                Outcome::Stored(sid) => {
                    crash::remove(&self.dir, &id);
                    (true, format!("Sent. Thank you: report {sid}."))
                }
                Outcome::Unsupported(m) | Outcome::Later(m) => {
                    crash::mark_attempt(&self.dir, &id, &m);
                    (false, format!("Not sent: {m} The report stays on this computer and is offered again at the next start."))
                }
                Outcome::Refused(m) => {
                    crash::remove(&self.dir, &id);
                    (false, format!("The server refused this report ({m}). It was deleted."))
                }
            });
            self.note.clear();
            self.screenshot = true;
            self.pending = crash::load(&self.dir, crash::now_unix());
        }
    }

    fn send(&mut self, ctx: &egui::Context, p: &Pending, refresh: String) {
        let mut info = p.info.clone();
        info.note = self.note.trim().to_string();
        let (dir, id) = (self.dir.clone(), p.id.clone());
        let drop_shot = p.screenshot && !self.screenshot;
        let slot = spawn(ctx, move || {
            let Some(mut bundle) = crash::read_bundle(&dir, &id) else { return Outcome::Refused("the report file is gone".into()) };
            // CX1: the player left the screenshot out
            if drop_shot {
                match crash::without_screenshot(&bundle) {
                    Some(b) => bundle = b,
                    None => return Outcome::Refused("the report file is damaged".into()),
                }
            }
            let ticket = match crate::account::ticket(&refresh) {
                Ok((_, t)) => t,
                Err(e) => return Outcome::Later(e.message),
            };
            crate::crash_send::send(&crate::config::gateway(), crate::config::GATEWAY_KEY, &ticket, &info, &bundle)
        });
        self.sending = Some((p.id.clone(), slot));
    }

    /// Draws the dialog when a report waits and no game runs. `refresh` = the remembered sign-in (None: Send waits for it).
    pub fn show(&mut self, ctx: &egui::Context, refresh: Option<&str>, idle: bool) {
        self.poll();
        if !idle || self.hidden {
            return;
        }
        if let Some((ok, msg)) = self.result.clone() {
            let r = egui::Modal::new(egui::Id::unique("crash-result")).frame(t::card()).show(ctx, |ui| {
                ui.set_max_width(520.0);
                t::kicker(ui, "Crash report");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    t::chip(ui, if ok { t::OK } else { t::WARN }, if ok { "Sent" } else { "Not sent" });
                });
                ui.add_space(6.0);
                ui.label(RichText::new(&msg).color(t::BONE));
                ui.add_space(12.0);
                t::secondary(ui, "OK").clicked()
            });
            if r.inner || r.should_close() {
                self.result = None;
                if !ok {
                    self.hidden = true;
                }
            }
            return;
        }
        let Some(p) = self.pending.first().cloned() else { return };
        let more = self.pending.len() - 1;
        let sending = self.sending.is_some();
        let mut act: Option<bool> = None;
        // the details scroll inside the dialog, so the buttons stay on screen in a short window
        let max_h = (ctx.content_rect().height() - 540.0).clamp(110.0, 320.0);
        let r = egui::Modal::new(egui::Id::unique("crash-dialog")).frame(t::card()).show(ctx, |ui| {
            ui.set_max_width(600.0);
            t::kicker(ui, "Crash report");
            ui.label(RichText::new(title_for(&p.info.kind).to_uppercase()).size(26.0).family(t::display()).color(t::BONE).extra_letter_spacing(1.6));
            ui.add_space(2.0);
            ui.label(t::subtitle("Send a crash report? It helps us find what went wrong. Nothing leaves this computer unless you press Send."));
            ui.add_space(10.0);
            egui::Frame::new().fill(t::FIELD).stroke(Stroke::new(1.0, t::LINE)).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new(&p.info.reason).monospace().size(12.5).color(t::BONE)).wrap());
                let when = if p.info.session.is_empty() { p.info.ended.clone() } else { format!("session {} · ended {}", p.info.session, p.info.ended) };
                ui.label(RichText::new(when).monospace().size(11.5).color(t::DUST));
            });
            if p.repeats > 0 {
                ui.label(RichText::new(format!("It happened {} more time{} since.", p.repeats, if p.repeats == 1 { "" } else { "s" })).size(13.0).color(t::WARN));
            }
            if p.attempts > 0 && !p.last_error.is_empty() {
                ui.label(RichText::new(format!("Not sent last time: {}", p.last_error)).size(13.0).color(t::DUST));
            }
            ui.add_space(10.0);
            ui.label(t::caps("What were you doing? (optional)"));
            ui.add(
                egui::TextEdit::singleline(&mut self.note)
                    .char_limit(frontier_proto::report::MAX_NOTE)
                    .hint_text(RichText::new("e.g. walking into the Tower hangar with a fireteam").color(t::ASH))
                    .desired_width(f32::INFINITY)
                    .margin(egui::Margin::symmetric(12, 9)),
            );
            if p.screenshot {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    t::toggle(ui, &mut self.screenshot);
                    ui.label(RichText::new("Include a screenshot (the game's picture at the crash, small)").color(t::DUST));
                });
            }
            ui.add_space(6.0);
            egui::CollapsingHeader::new(t::caps("What will be sent")).id_salt("crash-details").show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("crash-details-scroll").max_height(max_h).show(ui, |ui| {
                    let line = |ui: &mut egui::Ui, s: String| {
                        ui.add(egui::Label::new(RichText::new(s).size(13.0).color(t::DUST)).wrap());
                    };
                    line(ui, "Your account, as your sign-in names it (not typed in by the launcher).".into());
                    line(ui, format!("Launcher {} · emulator {} · {} · GPU {}", p.info.launcher, p.info.xenia, p.info.os, if p.info.gpu.is_empty() { "unknown" } else { &p.info.gpu }));
                    line(ui, "Your display and game settings, the processor and its features, memory size, the server's patch list, a summary card, the game's own crash notes, and these logs:".into());
                    for (name, n) in &p.parts {
                        let off = name == crash::SCREENSHOT_PART && !self.screenshot;
                        let text = format!("  {name}  {}{}", size_text(*n), if off { "  (left out)" } else { "" });
                        ui.label(RichText::new(text).monospace().size(12.0).color(if off { t::FAINT } else { t::DUST }));
                    }
                    line(ui, format!("{} compressed. Your home folder, user name and computer name are replaced in it. No disc data, no saves, no passwords.", size_text(p.bytes)));
                    if !p.preview.is_empty() {
                        ui.add_space(4.0);
                        ui.label(t::caps("The end of the game's log"));
                        egui::Frame::new().fill(t::FIELD).stroke(Stroke::new(1.0, t::LINE)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            for l in &p.preview {
                                ui.label(RichText::new(l).monospace().size(11.0).color(t::DUST));
                            }
                        });
                    }
                });
            });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let can = refresh.is_some() && !sending;
                if t::primary(ui, if sending { "Sending" } else { "Send crash report" }, can, 240.0).clicked() {
                    act = Some(true);
                }
                ui.add_space(8.0);
                if !sending && t::secondary(ui, "Don't send").clicked() {
                    act = Some(false);
                }
                if sending {
                    t::spinner(ui, 18.0, t::BONE);
                }
            });
            if refresh.is_none() {
                ui.label(RichText::new("Sign in to send it. It waits on this computer until then.").size(13.0).color(t::DUST));
            }
            if more > 0 {
                ui.label(RichText::new(format!("{more} more report{} waiting.", if more == 1 { "" } else { "s" })).size(12.5).color(t::FAINT));
            }
        });
        match act {
            Some(true) => {
                if let Some(rf) = refresh {
                    self.send(ctx, &p, rf.to_string());
                }
            }
            Some(false) => {
                crash::remove(&self.dir, &p.id);
                self.note.clear();
                self.screenshot = true;
                self.pending.remove(0);
            }
            None if r.should_close() && !sending => self.hidden = true,
            None => {}
        }
    }
}
