//! The window: Disc -> Account (sign in, or create with an invite and two-factor) -> Setup -> Play.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke};

use super::theme::{self as t};
use crate::account::{self, Account, Enrollment};
use crate::disc::{self, Problem, Verdict};
use crate::edge::Edge;
use crate::paths::Paths;
use crate::session::Session;
use crate::settings::{gamertag_ok, Resolution, Settings, Upscale};

/// A background job whose result the UI polls each frame.
struct Job<T: Send + 'static> {
    slot: Arc<Mutex<Option<T>>>,
}

impl<T: Send + 'static> Job<T> {
    fn spawn(ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) -> Job<T> {
        let slot = Arc::new(Mutex::new(None));
        let s = slot.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let v = f();
            *s.lock().unwrap() = Some(v);
            ctx.request_repaint();
        });
        Job { slot }
    }
    fn take(&self) -> Option<T> {
        self.slot.lock().unwrap().take()
    }
}

enum DiscState {
    None,
    Checking { path: PathBuf, progress: Arc<AtomicU32>, job: Job<Result<Verdict, Problem>> },
    Ready { path: PathBuf, verdict: Verdict },
    Refused { path: PathBuf, problem: Problem },
}

#[derive(PartialEq, Clone, Copy)]
enum AuthTab {
    SignIn,
    Create,
}

enum AuthStep {
    Form,
    Enroll { enrollment: Enrollment, qr: Option<egui::TextureHandle> },
    Recovery { codes: Vec<String> },
}

struct AuthUi {
    tab: AuthTab,
    step: AuthStep,
    gamertag: String,
    password: String,
    password2: String,
    code: String,
    invite: String,
    error: Option<String>,
    /// the form just opened (or changed tab or step): the cursor goes to its first empty field (`form_keys`)
    focus: bool,
    job_register: Option<Job<account::ApiResult<Enrollment>>>,
    job_signin: Option<Job<account::ApiResult<account::SignedIn>>>,
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Stage {
    /// Local mode: the launcher makes sure its own server stack runs (stack.rs)
    Server,
    Ticket,
    Connect,
    /// OVL-SHIP: the content overlay built from the player's disc when the manifest carries its recipe (overlay/mod.rs)
    Content,
    Launch,
    Running,
}

struct Progress {
    stage: Stage,
    error: Option<String>,
    session: Option<Session>,
    signed_out: bool,
    /// OVL-SHIP: the overlay step's progress while it runs, and its one-line result for the player
    overlay: Option<Arc<crate::overlay::Status>>,
    overlay_note: Option<(bool, String)>,
}

pub struct App {
    paths: Paths,
    settings: Settings,
    disc: DiscState,
    account: Option<Account>,
    refresh: Option<String>,
    auth: AuthUi,
    progress: Option<Arc<Mutex<Progress>>>,
    ended: Option<String>,
    about: bool,
    site_status: Option<Job<(bool, Option<u32>)>>,
    site_online: Option<bool>,
    /// Players in the world now, from the site's status reply (None = unknown or the server is asleep); refreshed every 30 s.
    players: Option<u32>,
    status_at: std::time::Instant,
    /// CR: the crash report dialog and the reports waiting on this computer.
    crash: super::crash_dialog::CrashUi,
    #[cfg(any(feature = "dev", feature = "staging"))]
    dev: DevRun,
}

/// Development and staging test runs (features "dev", "staging"): press PLAY by itself and end after a time bound.
#[cfg(any(feature = "dev", feature = "staging"))]
struct DevRun {
    autoplay: bool,
    started: std::time::Instant,
    timeout: Option<Duration>,
    pressed: bool,
    last_sec: u64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, dropped: Option<PathBuf>) -> App {
        t::install(&cc.egui_ctx);
        let paths = Paths::new();
        let mut settings = Settings::load(&paths.settings());
        let (init_account, init_refresh) = if crate::config::local_mode() {
            if settings.gamertag.trim().is_empty() {
                settings.gamertag = "Guardian".to_string();
            }
            let tag = settings.gamertag.trim().to_string();
            (
                Some(Account { gamertag: tag, xuid: "0009F10000000001".into(), vip: "10.99.0.3".into() }),
                Some("local".into()),
            )
        } else {
            let remembered = account::remembered(&paths);
            (remembered.as_ref().map(|r| r.account.clone()), remembered.map(|r| r.refresh))
        };
        let mut app = App {
            auth: AuthUi {
                tab: AuthTab::SignIn,
                step: AuthStep::Form,
                gamertag: settings.gamertag.clone(),
                password: String::new(),
                password2: String::new(),
                code: String::new(),
                invite: String::new(),
                error: None,
                focus: true,
                job_register: None,
                job_signin: None,
            },
            account: init_account,
            refresh: init_refresh,
            crash: super::crash_dialog::CrashUi::load(&paths),
            paths,
            disc: DiscState::None,
            progress: None,
            ended: None,
            about: false,
            site_status: None,
            site_online: None,
            players: None,
            status_at: std::time::Instant::now(),
            settings,
            #[cfg(any(feature = "dev", feature = "staging"))]
            dev: DevRun {
                autoplay: crate::config::knob("AUTOPLAY").is_some_and(|v| v == "1"),
                started: std::time::Instant::now(),
                timeout: crate::config::knob("TIMEOUT").and_then(|v| v.parse().ok()).map(Duration::from_secs),
                pressed: false,
                last_sec: u64::MAX,
            },
        };
        let start = dropped.or_else(|| app.settings.last_disc.clone().map(PathBuf::from).filter(|p| p.exists()));
        if let Some(p) = start {
            app.check_disc(&cc.egui_ctx, p);
        }
        app.site_status = Some(Self::status_job(&cc.egui_ctx));
        crate::version_gate::spawn_check(&cc.egui_ctx); // VG
        if crate::config::local_mode() {
            // the local server stack comes up while the player picks the disc (stack.rs)
            let c = cc.egui_ctx.clone();
            crate::stack::on_change(move || c.request_repaint());
            crate::stack::ensure_in_background(Paths::new());
        }
        app
    }

    fn status_job(ctx: &egui::Context) -> Job<(bool, Option<u32>)> {
        Job::spawn(ctx, || match account::status() {
            Ok(v) => (true, v.get("players").and_then(|p| p.as_u64()).map(|n| n as u32)),
            Err(_) => (false, None),
        })
    }

    fn check_disc(&mut self, ctx: &egui::Context, path: PathBuf) {
        let progress = Arc::new(AtomicU32::new(0));
        let (p2, path2) = (progress.clone(), path.clone());
        let job = Job::spawn(ctx, move || disc::verify(&path2, &disc::BUILD_41375, &p2));
        self.disc = DiscState::Checking { path, progress, job };
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let DiscState::Checking { path, job, .. } = &self.disc {
            if let Some(r) = job.take() {
                let path = path.clone();
                self.disc = match r {
                    Ok(verdict) => {
                        self.settings.last_disc = Some(path.display().to_string());
                        self.settings.save(&self.paths.settings());
                        DiscState::Ready { path, verdict }
                    }
                    Err(problem) => DiscState::Refused { path, problem },
                };
            }
        }
        if let Some(j) = &self.site_status {
            if let Some(v) = j.take() {
                self.site_online = Some(v.0);
                self.players = v.1;
                self.site_status = None;
                self.status_at = std::time::Instant::now();
            }
        } else if self.status_at.elapsed() >= Duration::from_secs(30) {
            self.site_status = Some(Self::status_job(ctx));
        } else if crate::config::local_mode() && self.site_online != Some(true) && crate::stack::phase() == crate::stack::Phase::Ready && self.status_at.elapsed() >= Duration::from_secs(2) {
            // the local stack just came up: the Online chip follows at once
            self.site_status = Some(Self::status_job(ctx));
        }
        if let Some(j) = &self.auth.job_register {
            if let Some(r) = j.take() {
                self.auth.job_register = None;
                match r {
                    Ok(e) => {
                        let qr = qr_texture(ctx, &e.totp_uri);
                        self.auth.step = AuthStep::Enroll { enrollment: e, qr };
                        self.auth.code.clear();
                        self.auth.error = None;
                        self.auth.focus = true;
                    }
                    Err(e) => self.auth.error = Some(e.message),
                }
            }
        }
        if let Some(j) = &self.auth.job_signin {
            if let Some(r) = j.take() {
                self.auth.job_signin = None;
                match r {
                    Ok(s) => {
                        if self.settings.remember_device {
                            account::remember(&self.paths, &s.account, &s.refresh);
                        }
                        self.settings.gamertag = s.account.gamertag.clone();
                        self.settings.save(&self.paths.settings());
                        self.account = Some(s.account);
                        self.refresh = Some(s.refresh);
                        self.auth.password.clear();
                        self.auth.password2.clear();
                        self.auth.code.clear();
                        self.auth.error = None;
                        self.auth.step = if s.recovery_codes.is_empty() { AuthStep::Form } else { AuthStep::Recovery { codes: s.recovery_codes } };
                    }
                    Err(e) => self.auth.error = Some(e.message),
                }
            }
        }
        // a finished game
        let mut finished = None;
        if let Some(p) = &self.progress {
            let mut g = p.lock().unwrap();
            if g.signed_out {
                drop(g);
                self.sign_out();
                self.auth.error = Some("Your sign-in on this device has ended. Sign in again.".into());
                self.progress = None;
                return;
            }
            // Xenia's VRAM clamp of the draw scale (SP2): remembered for the Resolution card; a drawn-as-asked scale at or above a
            // remembered cap clears it (another GPU, or a driver that reports more memory)
            let seen = g.session.as_ref().and_then(|s| s.live.scale.lock().unwrap().take());
            if let Some(c) = seen {
                let keep_old = c.used >= c.requested && self.settings.scale_cap.as_ref().is_some_and(|old| c.requested < old.requested);
                let cap = if c.used < c.requested { Some(c) } else { None };
                if !keep_old && self.settings.scale_cap != cap {
                    self.settings.scale_cap = cap;
                    self.settings.save(&self.paths.settings());
                }
            }
            let done = g.session.as_ref().is_some_and(|s| !s.running());
            if done {
                let s = g.session.take().unwrap();
                let code = *s.live.exit_code.lock().unwrap();
                let err = s.live.first_error.lock().unwrap().clone();
                let crash_case = if crate::config::local_mode() { None } else { crate::crash::case_of(&s, &self.settings) }; // CR
                let mut summary = s.finish();
                if !crate::config::local_mode() {
                    self.crash.session_ended(ctx, crash_case); // CR
                }
                if code.unwrap_or(0) != 0 {
                    summary = format!("The game closed with code {}. {}", code.unwrap_or(-1), err.unwrap_or_default());
                }
                finished = Some(summary);
            } else if g.error.is_some() && g.session.is_none() {
                finished = Some(String::new());
            }
        }
        if let Some(s) = finished {
            let err = self.progress.as_ref().and_then(|p| p.lock().unwrap().error.clone());
            self.ended = Some(err.unwrap_or(s));
            self.progress = None;
        }
    }

    fn sign_out(&mut self) {
        account::forget(&self.paths);
        self.account = None;
        self.refresh = None;
        self.auth.step = AuthStep::Form;
        self.auth.focus = true;
    }

    fn play(&mut self, ctx: &egui::Context) {
        if crate::version_gate::outdated().is_some() {
            return; // VG
        }
        let (Some(refresh), DiscState::Ready { path, .. }) = (self.refresh.clone(), &self.disc) else { return };
        let disc = path.clone();
        if crate::config::local_mode() {
            if self.settings.gamertag.trim().is_empty() {
                self.settings.gamertag = "Guardian".to_string();
            }
            if let Some(a) = &mut self.account {
                a.gamertag = self.settings.gamertag.trim().to_string();
            }
        }
        self.settings.save(&self.paths.settings());
        let first = if crate::config::local_mode() { Stage::Server } else { Stage::Ticket };
        let progress = Arc::new(Mutex::new(Progress { stage: first, error: None, session: None, signed_out: false, overlay: None, overlay_note: None }));
        self.progress = Some(progress.clone());
        self.ended = None;
        let settings = self.settings.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let set = |f: &dyn Fn(&mut Progress)| {
                f(&mut progress.lock().unwrap());
                ctx.request_repaint();
            };
            let (ticket, gw_addr, gw_key) = if crate::config::local_mode() {
                // the local server stack: started here if it is not running (a first run downloads it)
                if let Err(p) = crate::stack::ensure(&Paths::new()) {
                    return set(&|g| g.error = Some(p.message()));
                }
                set(&|p| p.stage = Stage::Ticket);
                let info = match account::connect_info() {
                    Ok(i) => i,
                    Err(e) => return set(&|p| p.error = Some(e.message.clone())),
                };
                if !info.manifest_ready {
                    if let Err(e) = account::upload_manifest_headers(&disc) {
                        return set(&|p| p.error = Some(e.message.clone()));
                    }
                }
                let t = match account::local_ticket(&settings.gamertag) {
                    Ok((_, t)) => t,
                    Err(e) => return set(&|p| p.error = Some(e.message.clone())),
                };
                (t, info.gateway, info.gateway_key)
            } else {
                let t = match account::ticket(&refresh) {
                    Ok((_, t)) => t,
                    Err(e) if e.code == "session_invalid" => return set(&|p| p.signed_out = true),
                    Err(e) => return set(&|p| p.error = Some(e.message.clone())),
                };
                (t, crate::config::gateway(), crate::config::GATEWAY_KEY.to_string())
            };
            set(&|p| p.stage = Stage::Connect);
            let mut edge = match Edge::connect(&gw_addr, &gw_key, &ticket) {
                Ok(e) => e,
                Err(e) => {
                    crate::version_gate::note_refusal(&e.code, &e.message); // VG
                    return set(&|p| p.error = Some(e.message.clone()));
                }
            };
            let paths = Paths::new();
            // OVL-SHIP: the content overlay from the player's own disc (only when the manifest carries its recipe); a failure plays
            // the stock disc (XDR_CONTENT_OVERLAY dropped from this session) and says so, it never stops the launch
            if crate::overlay::requested(&edge.welcome.manifest).is_some() {
                let status = Arc::new(crate::overlay::Status::default());
                set(&|p| {
                    p.stage = Stage::Content;
                    p.overlay = Some(status.clone());
                });
                let mut log = crate::overlay::logger(paths.logs());
                let outcome = crate::overlay::prepare(&paths.storage(), &disc, &edge.welcome.manifest, &status, &mut log);
                if matches!(outcome, crate::overlay::Outcome::Failed(_)) {
                    edge.welcome.manifest.env.remove(crate::overlay::ENV_DIR);
                    log("session plays the stock disc (XDR_CONTENT_OVERLAY dropped)");
                }
                let failed = matches!(outcome, crate::overlay::Outcome::Failed(_));
                let note = outcome.note();
                set(&|p| {
                    p.overlay = None;
                    p.overlay_note = note.clone().map(|n| (failed, n));
                });
            }
            set(&|p| p.stage = Stage::Launch);
            match Session::start(&paths, &settings, &disc, edge) {
                Ok(s) => {
                    let mut g = progress.lock().unwrap();
                    g.session = Some(s);
                    g.stage = Stage::Running;
                    ctx.request_repaint();
                }
                Err(e) => set(&|p| p.error = Some(e.clone())),
            }
        });
    }
}

fn qr_texture(ctx: &egui::Context, uri: &str) -> Option<egui::TextureHandle> {
    let code = qrcode::QrCode::new(uri.as_bytes()).ok()?;
    let w = code.width();
    let colors = code.to_colors();
    let (scale, quiet) = (6usize, 4usize);
    let side = (w + 2 * quiet) * scale;
    let mut rgba = vec![255u8; side * side * 4];
    for y in 0..w {
        for x in 0..w {
            if colors[y * w + x] == qrcode::Color::Dark {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let px = (x + quiet) * scale + dx;
                        let py = (y + quiet) * scale + dy;
                        let i = (py * side + px) * 4;
                        rgba[i..i + 3].copy_from_slice(&[12, 14, 20]);
                    }
                }
            }
        }
    }
    let img = egui::ColorImage::from_rgba_unmultiplied([side, side], &rgba);
    Some(ctx.load_texture("totp-qr", img, egui::TextureOptions::NEAREST))
}

fn open_folder(p: &std::path::Path) {
    let _ = std::fs::create_dir_all(p);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(p).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(p).spawn();
}

impl Drop for App {
    /// The launcher's exit: the local stack this launcher started stops with it (one already running is left alone).
    fn drop(&mut self) {
        if crate::config::local_mode() {
            crate::stack::stop_started();
        }
    }
}

impl eframe::App for App {
    /// Runs every frame, also while the game's window hides the launcher (then `ui` is not called).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        if self.progress.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        #[cfg(any(feature = "dev", feature = "staging"))]
        self.dev_tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        t::track_keyboard_focus(&ctx);
        // files dropped anywhere on the window
        let dropped: Option<PathBuf> = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(p) = dropped {
            if self.progress.is_none() {
                self.check_disc(&ctx, p);
            }
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        let full = ctx.content_rect();
        ui.painter().rect_filled(full, 0.0, t::BG);
        if crate::config::STAGING {
            // the staging launcher: an amber band along the top edge on every screen (with the STAGING chip in the header)
            ui.painter().rect_filled(egui::Rect::from_min_size(full.min, egui::vec2(full.width(), 3.0)), 0.0, t::WARN);
        }
        // every screen scrolls when the window is shorter than it (small windows, display scaling)
        let screen = if self.about {
            "about"
        } else if self.progress.is_some() {
            "play"
        } else if crate::version_gate::outdated().is_some() {
            "update" // VG: PLAY blocked
        } else if !matches!(self.disc, DiscState::Ready { .. }) {
            "disc"
        } else if self.account.is_none() || matches!(self.auth.step, AuthStep::Recovery { .. }) {
            "account"
        } else {
            "setup"
        };
        // the site's hero behind the first screens
        if matches!(screen, "disc" | "account" | "play") {
            let time = ctx.input(|i| i.time);
            t::backdrop(ui.painter(), full, time);
            ctx.request_repaint_after(Duration::from_millis(66));
        }
        // the header: the mark, the name, the status, a hairline under it (TopNav.tsx)
        egui::Frame::new().inner_margin(egui::Margin { left: 32, right: 32, top: 14, bottom: 14 }).show(ui, |ui| {
            self.top_bar(ui);
        });
        let y = ui.cursor().top();
        ui.painter().line_segment([egui::pos2(full.left(), y), egui::pos2(full.right(), y)], Stroke::new(1.0, t::LINE));
        egui::Frame::new().inner_margin(egui::Margin { left: 32, right: 32, top: 18, bottom: 20 }).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if screen == "setup" {
                // the play bar stays put under the settings
                egui::Panel::bottom("play-bar")
                    .frame(t::card().inner_margin(egui::Margin::symmetric(20, 16)))
                    .show_separator_line(false)
                    .show_inside(ui, |ui| self.play_bar(ui, &ctx, hovering));
                ui.add_space(6.0);
            }
            egui::ScrollArea::vertical().id_salt(screen).auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(4.0);
                match screen {
                    "about" => t::centered(ui, 860.0, |ui, _| self.about_screen(ui)),
                    "play" => t::centered(ui, 720.0, |ui, _| self.play_screen(ui)),
                    "update" => t::centered(ui, 720.0, |ui, _| {
                        if let Some(o) = crate::version_gate::outdated() {
                            super::update::screen(ui, &o);
                        }
                    }),
                    "disc" => t::centered(ui, 820.0, |ui, _| self.disc_screen(ui, hovering)),
                    "account" => t::centered(ui, 640.0, |ui, _| self.account_screen(ui)),
                    _ => self.setup_screen(ui, &ctx, hovering),
                }
                ui.add_space(12.0);
            });
        });
        if !crate::config::local_mode() {
            self.crash.show(&ctx, self.refresh.as_deref(), self.progress.is_none()); // CR
        }
    }
}

#[cfg(any(feature = "dev", feature = "staging"))]
impl App {
    fn dev_tick(&mut self, ctx: &egui::Context) {
        let ready = matches!(self.disc, DiscState::Ready { .. }) && self.account.is_some() && self.progress.is_none();
        if self.dev.autoplay && !self.dev.pressed && ready {
            self.dev.pressed = true;
            eprintln!("frontier dev: autoplay");
            self.play(ctx);
        }
        if let Some(p) = &self.progress {
            let g = p.lock().unwrap();
            if let Some(e) = &g.error {
                eprintln!("frontier dev: error: {e}");
            }
            if let Some(s) = &g.session {
                let sec = s.started.elapsed().as_secs();
                if sec != self.dev.last_sec {
                    self.dev.last_sec = sec;
                    let st = s.edge().map(|e| e.stats.clone());
                    let (up, down, pu, pd) = st.map(|x| {
                        use std::sync::atomic::Ordering::Relaxed;
                        (x.dgrams_up.load(Relaxed), x.dgrams_down.load(Relaxed), x.peer_up.load(Relaxed), x.peer_down.load(Relaxed))
                    }).unwrap_or_default();
                    eprintln!("frontier dev: t={sec} fps={} release={} dgram_up={up} dgram_down={down} peer_up={pu} peer_down={pd}",
                        s.live.fps.load(Ordering::Relaxed), s.live.release_mode_seen.load(Ordering::Relaxed));
                }
            }
        }
        if let Some(t) = self.dev.timeout {
            if self.dev.started.elapsed() > t {
                eprintln!("frontier dev: time bound reached");
                if let Some(p) = &self.progress {
                    if let Some(s) = p.lock().unwrap().session.take() {
                        eprintln!("frontier dev: {}", s.finish());
                    }
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}

impl App {
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (r, resp) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
            t::mark(ui.painter(), r, t::BONE);
            let h = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.18);
            t::brackets(ui.painter(), r.expand(2.0), h);
            ui.add_space(6.0);
            ui.label(RichText::new(crate::config::PRODUCT).size(14.0).family(t::display()).color(t::BONE).extra_letter_spacing(4.5));
            if crate::config::STAGING {
                // the staging launcher (feature "staging"): never mistaken for the production one
                ui.add_space(10.0);
                t::chip(ui, t::WARN, "Staging");
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                if t::link(ui, if self.about { "Back" } else { "About" }).clicked() {
                    self.about = !self.about;
                }
                if let Some(a) = &self.account {
                    if !crate::config::local_mode() && self.progress.is_none() && t::link(ui, "Sign out").clicked() {
                        self.sign_out();
                        return;
                    }
                    let tag = if crate::config::local_mode() {
                        let s = self.settings.gamertag.trim();
                        if s.is_empty() { "Guardian".to_string() } else { s.to_string() }
                    } else {
                        a.gamertag.clone()
                    };
                    egui::Frame::new().stroke(Stroke::new(1.0, t::LINE)).corner_radius(CornerRadius::ZERO).inner_margin(egui::Margin::symmetric(12, 6)).show(ui, |ui| {
                        ui.label(RichText::new(tag).size(13.0).family(t::semibold()).color(t::BONE).extra_letter_spacing(1.0));
                    });
                }
                match self.site_online {
                    Some(true) => {
                        t::chip(ui, t::LIVE, "Online");
                        if let Some(n) = self.players {
                            ui.label(RichText::new(format!("{n} {}", if n == 1 { "player" } else { "players" })).size(13.0).family(t::semibold()).color(t::BONE).extra_letter_spacing(1.0));
                        }
                    }
                    Some(false) => {
                        t::chip(ui, t::ASH, "Offline");
                    }
                    None => {}
                }
            });
        });
    }

    /// Local mode: why the local server is not running and what to do about it (stack.rs), with the way out one click away.
    fn stack_card(&mut self, ui: &mut egui::Ui) {
        if !crate::config::local_mode() {
            return;
        }
        let crate::stack::Phase::Failed(problem) = crate::stack::phase() else { return };
        egui::Frame::new().fill(t::CARD_HI).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
            let w = ui.available_width().min(1040.0);
            ui.set_width(w);
            ui.horizontal(|ui| {
                t::chip(ui, t::WARN, "Local server");
                ui.label(RichText::new(problem.short()).family(t::semibold()).color(t::TEXT));
            });
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(problem.message()).color(t::DUST)).wrap());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if problem == crate::stack::Problem::NoDocker && t::link(ui, "Get Docker").clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(crate::stack::DOCKER_URL));
                }
                ui.add_space(10.0);
                if t::link(ui, "Try again").clicked() {
                    self.ended = None;
                    crate::stack::ensure_in_background(Paths::new());
                }
            });
        });
        ui.add_space(12.0);
    }

    fn disc_screen(&mut self, ui: &mut egui::Ui, hovering: bool) {
        let ctx = ui.ctx().clone();
        self.stack_card(ui);
        ui.add_space(14.0);
        t::kicker(ui, "Step 1 · Your disc");
        ui.label(t::title("Drop your disc"));
        ui.add_space(2.0);
        ui.label(t::subtitle("An image of your own Xbox 360 disc, as a plain .iso. It is checked and read where it lies, and it never leaves this computer."));
        ui.add_space(26.0);
        let w = ui.available_width().min(760.0);
        let h = 240.0;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
        let hot = ctx.animate_bool_with_time(ui.scope_id().with("drop-hover"), hovering || resp.hovered() || t::focused(ui, &resp), 0.18);
        let p = ui.painter().clone();
        p.rect_filled(rect, CornerRadius::ZERO, t::PANEL.lerp_to_gamma(t::PANEL_HI, hot));
        p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, t::LINE.lerp_to_gamma(t::LINE_STRONG, hot)), egui::StrokeKind::Inside);
        // a dashed inner frame and the corner brackets (brighter when a file is over the window)
        let inner = rect.shrink(14.0);
        let pts = vec![inner.left_top(), inner.right_top(), inner.right_bottom(), inner.left_bottom(), inner.left_top()];
        for sh in egui::Shape::dashed_line(&pts, Stroke::new(1.0, Color32::from_white_alpha((24.0 + 60.0 * hot) as u8)), 6.0, 6.0) {
            p.add(sh);
        }
        t::brackets(&p, rect, 0.45 + 0.55 * hot);
        let c = rect.center() - egui::vec2(0.0, 36.0);
        t::mark(&p, egui::Rect::from_center_size(c, egui::vec2(56.0, 56.0)), t::BONE.gamma_multiply(0.7 + 0.3 * hot));
        let label = if hovering { "RELEASE TO CHECK IT" } else { "DRAG THE .ISO HERE" };
        t::paint_caps(ui, rect.center() + egui::vec2(0.0, 22.0), egui::Align2::CENTER_CENTER, label, 13.5, t::BONE);
        p.text(rect.center() + egui::vec2(0.0, 48.0), egui::Align2::CENTER_CENTER, "or click to browse", egui::FontId::new(13.5, egui::FontFamily::Proportional), t::DUST);
        if resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            if let Some(f) = rfd::FileDialog::new().set_title("Your disc image").add_filter("Disc image", &["iso", "ISO"]).pick_file() {
                self.check_disc(&ctx, f);
            }
        }
        ui.add_space(18.0);
        match &self.disc {
            DiscState::Checking { path, progress, .. } => {
                let f = progress.load(Ordering::Relaxed) as f32 / 1000.0;
                ui.horizontal(|ui| {
                    t::spinner(ui, 18.0, t::BONE);
                    ui.label(RichText::new(format!("Checking {}", file_name(path))).color(t::BONE));
                });
                t::progress(ui, f, w);
                ctx.request_repaint_after(Duration::from_millis(60));
            }
            DiscState::Refused { path, problem } => {
                egui::Frame::new().fill(t::PANEL).stroke(Stroke::new(1.0, t::CRUCIBLE.gamma_multiply(0.55))).corner_radius(CornerRadius::ZERO).inner_margin(egui::Margin::symmetric(18, 14)).show(ui, |ui| {
                    ui.set_max_width(w - 36.0);
                    ui.horizontal(|ui| {
                        t::chip(ui, t::CRUCIBLE, "Refused");
                        ui.label(RichText::new(file_name(path)).family(t::semibold()).color(t::BONE));
                    });
                    ui.label(RichText::new(problem.message()).color(t::DUST));
                });
            }
            _ => {
                t::kicker(ui, "Xbox 360 disc image · title 415608F8 · build 41375");
            }
        }
    }

    fn account_screen(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let w = ui.available_width().min(640.0);
        ui.add_space(14.0);
        match &self.auth.step {
            AuthStep::Recovery { codes } => {
                let codes = codes.clone();
                t::kicker(ui, "Two-factor · last step");
                ui.label(t::title("Recovery codes"));
                ui.label(t::subtitle("Each one signs you in once if you lose your authenticator. Keep them somewhere safe."));
                ui.add_space(18.0);
                t::card().show(ui, |ui| {
                    ui.set_width(w - 48.0);
                    egui::Grid::new("codes").num_columns(2).spacing([40.0, 12.0]).show(ui, |ui| {
                        for (i, c) in codes.iter().enumerate() {
                            ui.label(RichText::new(c).monospace().size(16.0).color(t::BONE));
                            if i % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
                    ui.add_space(6.0);
                    if t::secondary(ui, "Copy all").clicked() {
                        ui.ctx().copy_text(codes.join("\n"));
                    }
                });
                ui.add_space(14.0);
                if t::primary(ui, "I saved them", true, w).clicked() {
                    self.auth.step = AuthStep::Form;
                }
                return;
            }
            AuthStep::Enroll { .. } => {
                self.enroll_screen(ui, &ctx, w);
                return;
            }
            AuthStep::Form => {}
        }
        t::kicker(ui, "Private server · invite only");
        ui.label(t::title(if self.auth.tab == AuthTab::SignIn { "Sign in" } else { "Join" }));
        ui.label(t::subtitle(if self.auth.tab == AuthTab::SignIn {
            "Sign in to play on THE FRONTIER. Two-factor is on for every account."
        } else {
            "THE FRONTIER is open to friends of the server. You need the invite code you were given."
        }));
        ui.add_space(10.0);
        let mut tab = self.auth.tab;
        if t::tabs(ui, &mut tab, &[(AuthTab::SignIn, "Sign in"), (AuthTab::Create, "Create account")]) {
            self.auth.tab = tab;
            self.auth.error = None;
            self.auth.focus = true;
        }
        ui.add_space(10.0);
        let busy = self.auth.job_signin.is_some() || self.auth.job_register.is_some();
        let mut fields = Vec::new();
        t::card().show(ui, |ui| {
            ui.set_width(w - 48.0);
            if self.auth.tab == AuthTab::Create {
                fields.push(field(ui, "Invite code", &mut self.auth.invite, false, "XXXX-XXXX-XXXX"));
            }
            fields.push(field(ui, "Gamertag", &mut self.auth.gamertag, false, "1-15 letters, digits, space . _ -"));
            fields.push(field(ui, "Password", &mut self.auth.password, true, if self.auth.tab == AuthTab::Create { "at least 10 characters" } else { "" }));
            if self.auth.tab == AuthTab::Create {
                fields.push(field(ui, "Password again", &mut self.auth.password2, true, ""));
            } else {
                fields.push(field(ui, "Authenticator code", &mut self.auth.code, false, "6 digits, or a recovery code"));
            }
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                t::toggle(ui, &mut self.settings.remember_device);
                ui.label(RichText::new("Remember this device").color(t::DUST));
            });
        });
        ui.add_space(14.0);
        if let Some(e) = &self.auth.error {
            ui.horizontal(|ui| {
                t::chip(ui, t::CRUCIBLE, "Error");
                ui.add(egui::Label::new(RichText::new(e).color(t::BONE)).wrap());
            });
            ui.add_space(6.0);
        }
        let tag_ok = gamertag_ok(self.auth.gamertag.trim());
        if self.auth.tab == AuthTab::SignIn {
            let ready = tag_ok && !self.auth.password.is_empty() && !self.auth.code.trim().is_empty() && !busy;
            let enter = form_keys(ui, &fields, &mut self.auth.focus, ready);
            if t::primary(ui, if busy { "Signing in" } else { "Sign in" }, ready, w).clicked() || enter {
                let (g, p, c) = (self.auth.gamertag.trim().to_string(), self.auth.password.clone(), self.auth.code.clone());
                self.auth.error = None;
                self.auth.job_signin = Some(Job::spawn(&ctx, move || account::login(&g, &p, &c)));
            }
        } else {
            let pw_ok = self.auth.password.chars().count() >= 10;
            let same = self.auth.password == self.auth.password2;
            let hint = if !self.auth.gamertag.is_empty() && !tag_ok {
                Some("Gamertags are 1-15 letters, digits, space . _ - and start with a letter or digit.")
            } else if !self.auth.password.is_empty() && !pw_ok {
                Some("Use at least 10 characters for the password.")
            } else if !self.auth.password2.is_empty() && !same {
                Some("The passwords differ.")
            } else {
                None
            };
            if let Some(h) = hint {
                ui.label(RichText::new(h).size(13.0).color(t::DUST));
            }
            let ready = tag_ok && pw_ok && same && !self.auth.invite.trim().is_empty() && !busy;
            let enter = form_keys(ui, &fields, &mut self.auth.focus, ready);
            if t::primary(ui, if busy { "Checking" } else { "Continue" }, ready, w).clicked() || enter {
                let (i, g, p) = (self.auth.invite.trim().to_string(), self.auth.gamertag.trim().to_string(), self.auth.password.clone());
                self.auth.error = None;
                self.auth.job_register = Some(Job::spawn(&ctx, move || account::register(&i, &g, &p)));
            }
        }
        ui.add_space(12.0);
        t::kicker(ui, "No game files are downloaded, ever");
    }

    fn enroll_screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, w: f32) {
        let AuthStep::Enroll { enrollment, qr } = &self.auth.step else { return };
        t::kicker(ui, "Two-factor · required");
        ui.label(t::title("Set up 2FA"));
        ui.label(t::subtitle("Scan the code with an authenticator app (Aegis, 2FAS, Google or Microsoft Authenticator, 1Password), then type the 6 digits it shows."));
        ui.add_space(18.0);
        let mut fields = Vec::new();
        t::card().show(ui, |ui| {
            ui.set_width(w - 48.0);
            ui.horizontal_top(|ui| {
                if let Some(q) = qr {
                    egui::Frame::new().fill(Color32::WHITE).corner_radius(CornerRadius::ZERO).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                        ui.add(egui::Image::new(q).fit_to_exact_size(egui::vec2(188.0, 188.0)));
                    });
                }
                ui.add_space(18.0);
                ui.vertical(|ui| {
                    ui.label(t::caps("Or type this key"));
                    let key = enrollment.secret.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ");
                    ui.add(egui::Label::new(RichText::new(&key).monospace().size(14.0).color(t::BONE)).wrap());
                    if t::secondary(ui, "Copy key").clicked() {
                        ui.ctx().copy_text(enrollment.secret.clone());
                    }
                    ui.add_space(10.0);
                    fields.push(field(ui, "The 6-digit code", &mut self.auth.code, false, "123456"));
                });
            });
        });
        ui.add_space(14.0);
        if let Some(e) = &self.auth.error {
            ui.horizontal(|ui| {
                t::chip(ui, t::CRUCIBLE, "Error");
                ui.add(egui::Label::new(RichText::new(e).color(t::BONE)).wrap());
            });
        }
        let busy = self.auth.job_signin.is_some();
        let code = self.auth.code.trim().to_string();
        let ready = code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()) && !busy;
        let enter = form_keys(ui, &fields, &mut self.auth.focus, ready);
        if t::primary(ui, if busy { "Confirming" } else { "Confirm and create" }, ready, w).clicked() || enter {
            let id = enrollment.enroll.clone();
            self.auth.error = None;
            self.auth.job_signin = Some(Job::spawn(ctx, move || account::confirm(&id, &code)));
        }
        ui.add_space(6.0);
        if t::link(ui, "Start over").clicked() {
            self.auth.step = AuthStep::Form;
            self.auth.focus = true;
        }
    }

    /// The settings (scrolls). The disc, the world and PLAY live in the fixed play bar (`play_bar`).
    fn setup_screen(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context, _hovering: bool) {
        self.stack_card(ui);
        // (a launch the local stack stopped: the card above already says why)
        let in_card = matches!(crate::stack::phase(), crate::stack::Phase::Failed(p) if Some(p.message()) == self.ended);
        if let Some(msg) = self.ended.clone().filter(|_| !in_card) {
            egui::Frame::new().fill(t::CARD_HI).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::symmetric(16, 10)).show(ui, |ui| {
                let w = ui.available_width().min(1040.0);
                ui.set_width(w);
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(w - 96.0, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.add(egui::Label::new(RichText::new(if msg.is_empty() { "Session ended." } else { &msg }).color(t::TEXT)).wrap());
                    });
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if t::link(ui, "Dismiss").clicked() {
                            self.ended = None;
                        }
                    });
                });
            });
            ui.add_space(12.0);
        }
        t::kicker(ui, "Step 2 · Your settings");
        ui.add_space(4.0);
        let wide = ui.available_width() >= 760.0;
        let display = |ui: &mut egui::Ui, st: &mut Settings| {
            t::kicker(ui, "Display");
            t::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(t::caps("Resolution"));
                let mut res = st.resolution;
                let items: Vec<(Resolution, &str)> = Resolution::ALL.iter().map(|r| (*r, r.label())).collect();
                if t::segmented(ui, &mut res, &items) {
                    st.resolution = res;
                }
                ui.label(RichText::new(st.resolution.hint()).size(13.0).color(t::MUTED));
                // XeniaDestiny SP2: Xenia drew a lower scale than this preset asks on this GPU (not enough video memory)
                if let Some(cap) = st.scale_cap.as_ref().filter(|c| st.upscale == Upscale::Native && st.resolution.scale() > c.used) {
                    let mut c = cap.clone();
                    c.requested = st.resolution.scale();
                    ui.label(RichText::new(c.note()).size(13.0).color(t::EXPERIMENTAL));
                }
                if st.resolution != Resolution::P720 {
                    ui.add_space(4.0);
                    let mut up = st.upscale;
                    if t::segmented(ui, &mut up, &[(Upscale::Native, "Native"), (Upscale::Fsr, "FSR upscale")]) {
                        st.upscale = up;
                    }
                }
                ui.add_space(6.0);
                row_toggle(ui, "Fullscreen", &mut st.fullscreen);
                row_toggle(ui, "V-Sync", &mut st.vsync);
            });
        };
        let game = |ui: &mut egui::Ui, st: &mut Settings| {
            t::kicker(ui, "Game");
            t::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                if crate::config::local_mode() {
                    ui.label(t::caps("Gamertag"));
                    ui.add(
                        egui::TextEdit::singleline(&mut st.gamertag)
                            .char_limit(15)
                            .hint_text("Guardian")
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(8.0);
                }
                ui.horizontal(|ui| {
                    ui.label(t::caps("Field of view"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(if st.fov == 72 { "72° stock".to_string() } else { format!("{}°", st.fov) }).monospace().color(t::BONE));
                    });
                });
                let mut fov = st.fov;
                let items = [(72u32, "72"), (90, "90"), (100, "100"), (105, "105"), (110, "110")];
                if t::segmented(ui, &mut fov, &items) {
                    st.fov = fov;
                }
                ui.add_space(6.0);
                row_toggle(ui, "Sound", &mut st.audio);
                row_toggle(ui, "Smooth first loads", &mut st.smooth_shaders);
                ui.label(RichText::new("Never holds a frame for a shader that is still compiling; a new area may pop in for a moment instead of stuttering.").size(12.5).color(t::FAINT));
            });
        };
        if wide {
            ui.columns(2, |c| {
                display(&mut c[0], &mut self.settings);
                game(&mut c[1], &mut self.settings);
            });
        } else {
            display(ui, &mut self.settings);
            ui.add_space(10.0);
            game(ui, &mut self.settings);
        }
        ui.add_space(10.0);
        egui::CollapsingHeader::new(t::caps("Advanced"))
            .id_salt("adv")
            .default_open(cfg!(feature = "dev") && std::env::var("FRONTIER_DEV_OPEN_ADVANCED").is_ok())
            .show(ui, |ui| {
                t::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(t::caps("GPU"));
                        egui::ComboBox::from_id_salt("gpu")
                            .selected_text(if self.settings.gpu < 0 { "Automatic".to_string() } else { format!("Vulkan device {}", self.settings.gpu) })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.settings.gpu, -1, "Automatic");
                                for i in 0..4 {
                                    ui.selectable_value(&mut self.settings.gpu, i, format!("Vulkan device {i}"));
                                }
                            });
                    });
                    ui.add_space(4.0);
                    ui.label(t::caps("Extra emulator flags"));
                    ui.add(egui::TextEdit::singleline(&mut self.settings.extra_args).hint_text("--name=value ...").desired_width(f32::INFINITY));
                    if let Err(e) = crate::session::extra_args(&self.settings.extra_args) {
                        ui.label(RichText::new(e).size(13.0).color(t::ERR));
                    }
                    ui.add_space(6.0);
                    ui.label(t::caps("Shader cache"));
                    ui.horizontal(|ui| {
                        let cache = self.paths.storage().join("cache").join("shaders");
                        let size: u64 = std::fs::read_dir(cache.join("shareable")).map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0);
                        ui.label(RichText::new(format!("{:.1} MB built on this computer", size as f64 / 1e6)).monospace().size(12.5).color(t::DUST));
                        if t::secondary(ui, "Clear shader cache").clicked() {
                            // one backup is kept (shaders.previous); the next start builds the cache again
                            let prev = self.paths.storage().join("cache").join("shaders.previous");
                            let _ = std::fs::remove_dir_all(&prev);
                            let _ = std::fs::rename(&cache, &prev);
                            self.ended = Some("Shader cache cleared: the next start builds it again as you play.".into());
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if t::link(ui, "Open logs").clicked() {
                            open_folder(&self.paths.logs());
                        }
                        if t::link(ui, "Open data folder").clicked() {
                            open_folder(&self.paths.root);
                        }
                    });
                });
            });
    }

    /// The fixed bar under the setup screen: the disc, who plays, PLAY.
    fn play_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, hovering: bool) {
        let DiscState::Ready { path, verdict } = &self.disc else { return };
        let (path, verdict) = (path.clone(), verdict.clone());
        let ok = crate::session::extra_args(&self.settings.extra_args).is_ok()
            && (crate::config::local_mode() || !crate::config::GATEWAY_KEY.is_empty());
        ui.horizontal(|ui| {
            // the disc
            let (r, _) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
            t::mark(ui.painter(), r, if hovering { t::LIGHT } else { t::BONE });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    t::chip(ui, if hovering { t::LIGHT } else { t::LIVE }, if hovering { "Drop to replace" } else { "Disc ready" });
                    ui.label(RichText::new(file_name(&path)).family(t::semibold()).color(t::BONE));
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} · {:.1} GB · build 41375", verdict.layout, verdict.image_size as f64 / 1e9)).monospace().size(12.0).color(t::DUST));
                    if t::link(ui, "Change").clicked() {
                        if let Some(f) = rfd::FileDialog::new().add_filter("Disc image", &["iso", "ISO"]).pick_file() {
                            self.check_disc(ctx, f);
                        }
                    }
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if t::primary(ui, "PLAY", ok, 200.0).clicked() {
                    self.play(ctx);
                }
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.with_layout(Layout::top_down(Align::Max), |ui| {
                        if crate::config::local_mode() {
                            let tag = self.settings.gamertag.trim();
                            let display_tag = if tag.is_empty() { "GUARDIAN".to_string() } else { tag.to_uppercase() };
                            ui.label(RichText::new(display_tag).family(t::semibold()).color(t::BONE).extra_letter_spacing(1.6));
                            match crate::stack::phase() {
                                crate::stack::Phase::Failed(p) => {
                                    ui.label(RichText::new(p.short()).size(12.5).color(t::WARN)).on_hover_text(p.message());
                                }
                                crate::stack::Phase::Ready | crate::stack::Phase::Idle => {
                                    ui.label(t::caps("Local singleplayer server"));
                                }
                                crate::stack::Phase::StartingDocker => {
                                    ui.label(RichText::new("Starting Docker Desktop…").size(12.5).color(t::DUST));
                                }
                                _ => {
                                    ui.label(RichText::new("Starting the local server…").size(12.5).color(t::DUST));
                                }
                            }
                        } else {
                            if let Some(a) = &self.account {
                                ui.label(RichText::new(a.gamertag.to_uppercase()).family(t::semibold()).color(t::BONE).extra_letter_spacing(1.6));
                            }
                            if crate::config::GATEWAY_KEY.is_empty() {
                                ui.label(RichText::new("This build has no server key").size(12.5).color(t::ERR));
                            } else {
                                ui.label(t::caps("The Frontier · world server"));
                            }
                        }
                    });
                });
            });
        });
    }

    fn play_screen(&mut self, ui: &mut egui::Ui) {
        let Some(p) = self.progress.clone() else { return };
        let g = p.lock().unwrap();
        let w = ui.available_width().min(680.0);
        ui.add_space(14.0);
        t::kicker(ui, if g.stage == Stage::Running { "In session" } else { "Step 3 · Launch" });
        ui.label(t::title(if g.stage == Stage::Running { "In the world" } else { "Getting ready" }));
        ui.add_space(16.0);
        t::card().show(ui, |ui| {
            ui.set_width(w - 48.0);
            let steps = [
                (Stage::Server, "Starting the local server"),
                (Stage::Ticket, "Signing in"),
                (Stage::Connect, "Connecting to the world"),
                (Stage::Content, "Preparing the content"),
                (Stage::Launch, "Starting the game"),
                (Stage::Running, "Playing"),
            ];
            for (s, label) in steps {
                if s == Stage::Server && !crate::config::local_mode() {
                    continue;
                }
                ui.horizontal(|ui| {
                    let done = g.stage > s || (g.stage == Stage::Running && s == Stage::Running);
                    let current = g.stage == s && g.error.is_none() && s != Stage::Running;
                    let (r, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                    let sq = egui::Rect::from_center_size(r.center(), egui::vec2(10.0, 10.0));
                    if g.error.is_some() && g.stage == s {
                        ui.painter().rect_filled(sq, CornerRadius::ZERO, t::CRUCIBLE);
                    } else if current {
                        let a = (ui.input(|i| i.time) * 3.0).sin() as f32 * 0.5 + 0.5;
                        ui.painter().rect_stroke(sq, CornerRadius::ZERO, Stroke::new(1.2, t::BONE), egui::StrokeKind::Inside);
                        ui.painter().rect_filled(sq.shrink(3.0), CornerRadius::ZERO, t::BONE.gamma_multiply(a));
                        ui.ctx().request_repaint();
                    } else if done {
                        ui.painter().rect_filled(sq, CornerRadius::ZERO, t::LIGHT);
                    } else {
                        ui.painter().rect_stroke(sq, CornerRadius::ZERO, Stroke::new(1.0, t::ASH), egui::StrokeKind::Inside);
                    }
                    ui.label(RichText::new(label.to_uppercase()).size(12.0).family(t::semibold()).extra_letter_spacing(2.2).color(if done || current { t::BONE } else { t::ASH }));
                });
            }
        });
        // the local stack's own progress while it comes up (a first run downloads the server)
        if g.stage == Stage::Server && g.error.is_none() {
            let line = match crate::stack::phase() {
                crate::stack::Phase::StartingDocker => "Starting Docker Desktop (this can take a minute)".to_string(),
                crate::stack::Phase::Starting(l) => l,
                crate::stack::Phase::Waiting => "Waiting for the game server".to_string(),
                _ => String::new(),
            };
            if !line.is_empty() {
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new(line).monospace().size(12.0).color(t::DUST)).truncate());
            }
            ui.label(RichText::new("The first start downloads the game server (about 300 MB), once.").size(12.0).color(t::ASH));
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
        // OVL-SHIP: the overlay step's progress, then its result
        if let Some(st) = &g.overlay {
            ui.add_space(10.0);
            let p = st.permille.load(Ordering::Relaxed) as f32 / 1000.0;
            ui.add(egui::ProgressBar::new(p).desired_width(w - 48.0).text(st.line.lock().unwrap().clone()));
            ui.label(RichText::new("The Moon content is made from your own disc, once (a few seconds).").size(12.0).color(t::ASH));
        }
        if let Some((failed, n)) = &g.overlay_note {
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(n).color(if *failed { t::EXPERIMENTAL } else { t::ASH })).wrap());
        }
        if let Some(e) = &g.error {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                t::chip(ui, t::CRUCIBLE, "Error");
                ui.add(egui::Label::new(RichText::new(e).color(t::BONE)).wrap());
            });
        }
        if let Some(s) = &g.session {
            ui.add_space(14.0);
            let fps = s.live.fps.load(Ordering::Relaxed);
            let rtt = s.edge().map(|e| e.rtt_ms()).unwrap_or(0);
            ui.allocate_ui(egui::vec2(w, 90.0), |ui| {
                ui.columns(3, |c| {
                    stat(&mut c[0], "Frames / s", &fps.to_string(), if fps >= 28 { t::BONE } else if fps >= 20 { t::EXPERIMENTAL } else { t::CRUCIBLE });
                    stat(&mut c[1], "Ping", &format!("{rtt} ms"), t::BONE);
                    let secs = s.started.elapsed().as_secs();
                    stat(&mut c[2], "Session", &format!("{}:{:02}", secs / 60, secs % 60), t::BONE);
                });
            });
            if let Some(g) = s.live.gpu.lock().unwrap().clone() {
                t::kicker(ui, &format!("GPU · {g}"));
            }
            if let Some(line) = s.edge().and_then(|e| e.stats.invite_status.lock().unwrap().clone()) {
                ui.label(RichText::new(line).color(t::BONE));
            }
            if let Some(cap) = &self.settings.scale_cap {
                if self.settings.upscale == Upscale::Native && self.settings.resolution.scale() > cap.used {
                    ui.label(RichText::new(cap.note()).color(t::EXPERIMENTAL));
                }
            }
            if s.live.software_gpu.load(Ordering::Relaxed) {
                ui.label(RichText::new("No GPU driver was found for Vulkan: the game is drawn in software and will be very slow. Install or update your graphics driver.").color(t::CRUCIBLE));
            }
            if let Some(e) = s.edge() {
                if let Some(why) = e.stats.close_reason.lock().unwrap().clone() {
                    ui.label(RichText::new(format!("Connection: {why}")).color(t::CRUCIBLE));
                }
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if t::secondary(ui, "Stop the game").clicked() {
                    s.stop();
                }
                if t::secondary(ui, "Open logs").clicked() {
                    open_folder(&s.log_dir);
                }
            });
        }
        let back = g.error.is_some() && g.session.is_none();
        drop(g);
        if back {
            ui.add_space(8.0);
            if t::secondary(ui, "Back").clicked() {
                let e = p.lock().unwrap().error.clone();
                self.ended = e;
                self.progress = None;
            }
        }
    }

    fn about_screen(&mut self, ui: &mut egui::Ui) {
        ui.add_space(14.0);
        t::kicker(ui, &format!("Launcher {} · emulator {}", crate::config::VERSION, crate::payload::version()));
        ui.label(t::title("About"));
        ui.label(t::subtitle("A non-commercial fan project. Not affiliated with, endorsed or sponsored by Bungie, Activision, Microsoft or Sony. All game names and content belong to their owners. Players must own the game and use an image of their own disc."));
        ui.add_space(16.0);
        t::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(crate::NOTICES).size(13.0).color(t::DUST));
        });
    }
}

/// A form's text field, and whether it is still empty. Enter leaves the cursor in it (the form submits on Enter, `form_keys`).
fn field(ui: &mut egui::Ui, label: &str, value: &mut String, password: bool, hint: &str) -> (egui::Response, bool) {
    ui.label(t::caps(label));
    let r = ui.add(
        egui::TextEdit::singleline(value)
            .password(password)
            .hint_text(RichText::new(hint).color(t::ASH))
            .return_key(None::<egui::KeyboardShortcut>)
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(14, 11))
            .font(egui::FontId::new(15.0, egui::FontFamily::Proportional)),
    );
    ui.add_space(8.0);
    (r, value.trim().is_empty())
}

/// The keyboard on a form. `focus` (set when the form opens) puts the cursor in the first empty field. Enter in a field returns
/// true when the form is `ready` (the caller submits); when it is not, the cursor moves to the first empty field.
fn form_keys(ui: &egui::Ui, fields: &[(egui::Response, bool)], focus: &mut bool, ready: bool) -> bool {
    let first_empty = fields.iter().find(|(_, empty)| *empty).map(|(r, _)| r);
    if std::mem::take(focus) {
        if let Some(r) = first_empty.or(fields.first().map(|(r, _)| r)) {
            r.request_focus();
        }
    }
    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter)) && fields.iter().any(|(r, _)| r.has_focus());
    if enter && !ready {
        if let Some(r) = first_empty {
            r.request_focus();
        }
    }
    enter && ready
}

fn row_toggle(ui: &mut egui::Ui, label: &str, v: &mut bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(t::BONE));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            t::toggle(ui, v);
        });
    });
}

/// The site's <Stat>: a kicker label over a number in the data font.
fn stat(ui: &mut egui::Ui, label: &str, value: &str, color: Color32) {
    t::card().inner_margin(egui::Margin::symmetric(18, 14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(t::caps(label));
        ui.label(RichText::new(value).monospace().size(28.0).color(color));
    });
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}
