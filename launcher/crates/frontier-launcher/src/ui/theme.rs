//! The look, matched to the website (website/src/app/globals.css): void black, bone text, hairline white lines, square panels,
//! Inter for text, Inter Tight in wide-tracked capitals for headings and buttons, JetBrains Mono for numbers, and the off-white
//! "light" that fills a primary button. The site's mark (a ring, a horizon line, a point of light) is drawn here as vectors.

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Pos2, Rect, RichText, Stroke, TextStyle, Vec2};

// The site's tokens (@theme in globals.css).
pub const VOID: Color32 = Color32::from_rgb(6, 7, 11);
pub const INK: Color32 = Color32::from_rgb(12, 15, 21);
pub const BONE: Color32 = Color32::from_rgb(236, 232, 223);
pub const DUST: Color32 = Color32::from_rgb(163, 169, 180);
pub const ASH: Color32 = Color32::from_rgb(102, 109, 121);
pub const LIGHT: Color32 = Color32::from_rgb(246, 241, 227);
pub const DARK_TEXT: Color32 = Color32::from_rgb(11, 13, 18);
pub const LIVE: Color32 = Color32::from_rgb(127, 216, 151);
pub const OPTIN: Color32 = Color32::from_rgb(122, 184, 234);
pub const EXPERIMENTAL: Color32 = Color32::from_rgb(233, 187, 95);
pub const CRUCIBLE: Color32 = Color32::from_rgb(224, 96, 63);

/// rgb(255 255 255 / 0.12) over the void.
pub const LINE: Color32 = Color32::from_rgb(36, 37, 41);
/// rgb(255 255 255 / 0.35): the button hairline.
pub const LINE_STRONG: Color32 = Color32::from_rgb(93, 94, 97);
/// .panel: rgb(14 17 24 / 0.66) over the void.
pub const PANEL: Color32 = Color32::from_rgb(11, 13, 19);
pub const PANEL_HI: Color32 = Color32::from_rgb(17, 20, 27);
pub const FIELD: Color32 = Color32::from_rgb(4, 5, 8);

// The names the screens use.
pub const BG: Color32 = VOID;
pub const CARD: Color32 = PANEL;
pub const CARD_HI: Color32 = PANEL_HI;
pub const TEXT: Color32 = BONE;
pub const MUTED: Color32 = DUST;
pub const FAINT: Color32 = ASH;
pub const ACCENT: Color32 = LIGHT;
pub const ACCENT_INK: Color32 = DARK_TEXT;
pub const OK: Color32 = LIVE;
pub const ERR: Color32 = CRUCIBLE;
pub const WARN: Color32 = EXPERIMENTAL;
pub const INFO: Color32 = OPTIN;

pub fn display() -> FontFamily {
    FontFamily::Name("display".into())
}
pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let add = |f: &mut FontDefinitions, name: &str, data: &'static [u8]| {
        f.font_data.insert(name.into(), FontData::from_static(data).into());
    };
    add(&mut fonts, "inter", include_bytes!("../../assets/Inter-Regular.ttf"));
    add(&mut fonts, "inter-semibold", include_bytes!("../../assets/Inter-SemiBold.ttf"));
    add(&mut fonts, "tight-600", include_bytes!("../../assets/InterTight-SemiBold.ttf"));
    add(&mut fonts, "tight-700", include_bytes!("../../assets/InterTight-Bold.ttf"));
    add(&mut fonts, "tight-800", include_bytes!("../../assets/InterTight-ExtraBold.ttf"));
    add(&mut fonts, "mono", include_bytes!("../../assets/JetBrainsMono-Regular.ttf"));
    let fallback: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let with_fallback = |first: &str| {
        let mut v = vec![first.to_string()];
        v.extend(fallback.iter().cloned());
        v
    };
    fonts.families.insert(FontFamily::Proportional, with_fallback("inter"));
    fonts.families.insert(semibold(), with_fallback("tight-600"));
    fonts.families.insert(display(), with_fallback("tight-700"));
    fonts.families.insert(bold(), with_fallback("tight-800"));
    fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::new(12.5, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(15.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(12.5, semibold())),
            (TextStyle::Heading, FontId::new(30.0, bold())),
            (TextStyle::Monospace, FontId::new(13.5, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(10.0, 10.0);
        s.spacing.button_padding = egui::vec2(18.0, 10.0);
        s.spacing.interact_size.y = 34.0;
        s.spacing.text_edit_width = 320.0;
        s.spacing.window_margin = Margin::same(20);
        s.spacing.scroll.bar_width = 6.0;
        s.spacing.scroll.floating = true;
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = VOID;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::ZERO;
        v.menu_corner_radius = CornerRadius::ZERO;
        v.extreme_bg_color = FIELD;
        v.text_edit_bg_color = Some(FIELD);
        v.faint_bg_color = PANEL_HI;
        v.override_text_color = None;
        v.hyperlink_color = BONE;
        v.selection.bg_fill = Color32::from_rgba_unmultiplied(246, 241, 227, 210);
        v.selection.stroke = Stroke::new(1.0, BONE);
        for (w, fill, stroke, fg) in [
            (&mut v.widgets.noninteractive, PANEL, LINE, DUST),
            (&mut v.widgets.inactive, FIELD, LINE, BONE),
            (&mut v.widgets.hovered, PANEL_HI, LINE_STRONG, BONE),
            (&mut v.widgets.active, PANEL_HI, BONE, BONE),
            (&mut v.widgets.open, PANEL_HI, LINE_STRONG, BONE),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, stroke);
            w.corner_radius = CornerRadius::ZERO;
            w.fg_stroke = Stroke::new(1.2, fg);
            w.expansion = 0.0;
        }
    });
}

/// A `.panel`: square, hairline, the translucent ink of the site's menus.
pub fn card() -> egui::Frame {
    egui::Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(CornerRadius::ZERO).inner_margin(Margin::same(24))
}

/// `.kicker` text (wide-tracked small capitals).
pub fn caps(t: &str) -> RichText {
    RichText::new(t.to_uppercase()).size(11.0).color(DUST).family(semibold()).extra_letter_spacing(3.0)
}

/// `<Kicker>`: a short hairline, then the kicker text.
pub fn kicker(ui: &mut egui::Ui, t: &str) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(24.0, 14.0), egui::Sense::hover());
        ui.painter().line_segment([Pos2::new(r.left(), r.center().y), Pos2::new(r.right(), r.center().y)], Stroke::new(1.0, DUST.gamma_multiply(0.6)));
        ui.add_space(4.0);
        ui.label(caps(t));
    });
}

/// `.title`: Inter Tight in capitals.
pub fn title(t: &str) -> RichText {
    RichText::new(t.to_uppercase()).size(40.0).family(display()).color(BONE).extra_letter_spacing(2.4)
}

pub fn subtitle(t: &str) -> RichText {
    RichText::new(t).size(15.5).color(DUST)
}

/// `.hairline`: a line that fades out to the right.
pub fn hairline(ui: &mut egui::Ui) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(egui::vec2(w, 1.0), egui::Sense::hover());
    let n = 24;
    for i in 0..n {
        let a = i as f32 / n as f32;
        let b = (i + 1) as f32 / n as f32;
        let alpha = (0.35 * (1.0 - (a / 0.7).min(1.0)) + 0.06 * (a / 0.7).min(1.0)) * if a > 0.7 { 1.0 - (a - 0.7) / 0.3 } else { 1.0 };
        ui.painter().line_segment(
            [Pos2::new(r.left() + w * a, r.center().y), Pos2::new(r.left() + w * b, r.center().y)],
            Stroke::new(1.0, Color32::from_white_alpha((alpha * 255.0) as u8)),
        );
    }
}

/// `.brackets`: two thin corner brackets around a rect (top-left and bottom-right), `t` = 0..1 (hover fade).
pub fn brackets(painter: &egui::Painter, r: Rect, t: f32) {
    if t <= 0.01 {
        return;
    }
    let c = Color32::from_white_alpha((140.0 * t) as u8);
    let s = Stroke::new(1.0, c);
    let o = 5.0 - 4.0 * (1.0 - t);
    let len = 10.0;
    let tl = r.left_top() - egui::vec2(o, o);
    painter.line_segment([tl, tl + egui::vec2(len, 0.0)], s);
    painter.line_segment([tl, tl + egui::vec2(0.0, len)], s);
    let br = r.right_bottom() + egui::vec2(o, o);
    painter.line_segment([br, br - egui::vec2(len, 0.0)], s);
    painter.line_segment([br, br - egui::vec2(0.0, len)], s);
}

/// The site's mark (SiteMark.tsx, viewBox 32): a ring, the horizon through it, the arc above it, a point of light.
pub fn mark(painter: &egui::Painter, r: Rect, color: Color32) {
    let k = r.width() / 32.0;
    let p = |x: f32, y: f32| r.left_top() + egui::vec2(x * k, y * k);
    let w = (1.4 * k).max(1.0);
    painter.circle_stroke(p(16.0, 16.0), 12.5 * k, Stroke::new(w, color.gamma_multiply(0.9)));
    painter.line_segment([p(1.5, 19.0), p(30.5, 19.0)], Stroke::new(w, color));
    let arc: Vec<Pos2> = (0..=24)
        .map(|i| {
            let a = std::f32::consts::PI + i as f32 / 24.0 * std::f32::consts::PI;
            p(16.0 + 8.0 * a.cos(), 19.0 + 8.0 * a.sin())
        })
        .collect();
    painter.add(egui::Shape::line(arc, Stroke::new(w, color.gamma_multiply(0.55))));
    painter.circle_filled(p(16.0, 9.5), 2.0 * k, color);
}

/// The site's hero as a quiet backdrop: a few hundred faint stars, a tilted orbit, a soft glow (cheap: drawn every frame).
pub fn backdrop(painter: &egui::Painter, r: Rect, time: f64) {
    // stars from a fixed seed (a tiny LCG)
    let mut s: u32 = 0x9E37_79B9;
    let mut rnd = || {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (s >> 8) as f32 / (1u32 << 24) as f32
    };
    for i in 0..220 {
        let x = r.left() + rnd() * r.width();
        let y = r.top() + rnd() * r.height();
        let size = 0.5 + rnd() * 1.1;
        let tw = 0.55 + 0.45 * ((time as f32 * (0.3 + rnd()) + i as f32).sin() * 0.5 + 0.5);
        let a = (rnd() * 0.35 + 0.08) * tw;
        painter.circle_filled(Pos2::new(x, y), size * 0.5, Color32::from_white_alpha((a * 255.0) as u8));
    }
    // a tilted orbit ellipse on the right, like the hero's rings
    let c = Pos2::new(r.right() - r.width() * 0.18, r.center().y + r.height() * 0.05);
    let (a, b, rot) = (r.width() * 0.42, r.height() * 0.22, -0.32f32);
    let pts: Vec<Pos2> = (0..=96)
        .map(|i| {
            let t = i as f32 / 96.0 * std::f32::consts::TAU;
            let (x, y) = (a * t.cos(), b * t.sin());
            Pos2::new(c.x + x * rot.cos() - y * rot.sin(), c.y + x * rot.sin() + y * rot.cos())
        })
        .collect();
    painter.add(egui::Shape::line(pts, Stroke::new(1.0, Color32::from_white_alpha(18))));
    // the satellite on it
    let t = (time as f32 * 0.05) % std::f32::consts::TAU;
    let (x, y) = (a * t.cos(), b * t.sin());
    painter.circle_filled(Pos2::new(c.x + x * rot.cos() - y * rot.sin(), c.y + x * rot.sin() + y * rot.cos()), 3.5, LIGHT.gamma_multiply(0.85));
    // a soft glow
    for i in 0..10 {
        let rr = r.height() * (0.18 + i as f32 * 0.035);
        painter.circle_filled(c, rr, Color32::from_white_alpha(1));
    }
}

const KEYBOARD_FOCUS: &str = "frontier-keyboard-focus";

/// Keyboard focus is drawn once the keyboard moves it (Tab, an arrow key) and hidden again by a click, as the site's
/// :focus-visible. Called at the start of every frame.
pub fn track_keyboard_focus(ctx: &egui::Context) {
    use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Tab};
    let (keys, click) = ctx.input(|i| ([Tab, ArrowUp, ArrowDown, ArrowLeft, ArrowRight].iter().any(|k| i.key_pressed(*k)), i.pointer.any_pressed()));
    if keys || click {
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique(KEYBOARD_FOCUS), keys));
    }
}

/// The widget has the keyboard focus and it is drawn: it takes its hover look, as on the site.
pub fn focused(ui: &egui::Ui, r: &egui::Response) -> bool {
    r.has_focus() && ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::unique(KEYBOARD_FOCUS))).unwrap_or(false)
}

/// `.btn-primary`: the off-white button with dark capitals.
pub fn primary(ui: &mut egui::Ui, text: &str, enabled: bool, width: f32) -> egui::Response {
    let (fill, ink) = if enabled { (LIGHT, DARK_TEXT) } else { (Color32::from_rgb(52, 52, 52), Color32::from_rgb(120, 120, 118)) };
    let b = egui::Button::new(RichText::new(text.to_uppercase()).size(13.0).family(semibold()).color(ink).extra_letter_spacing(2.6))
        .fill(fill)
        .stroke(Stroke::new(1.0, fill))
        .corner_radius(CornerRadius::ZERO)
        .min_size(egui::vec2(width, 46.0));
    let r = ui.add_enabled(enabled, b);
    if enabled {
        let t = ui.ctx().animate_bool_with_time(r.id.with("hover"), r.hovered() || focused(ui, &r), 0.15);
        if t > 0.0 {
            ui.painter().rect_stroke(r.rect.expand(4.0 * t), CornerRadius::ZERO, Stroke::new(4.0, Color32::from_white_alpha((30.0 * t) as u8)), egui::StrokeKind::Inside);
            brackets(ui.painter(), r.rect, t);
        }
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    r
}

/// `.btn`: a hairline box that fills light with dark text on hover.
pub fn secondary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let id = ui.next_auto_id();
    let hovered_before = ui.ctx().data(|d| d.get_temp::<bool>(id.with("h"))).unwrap_or(false);
    let (fill, ink, stroke) = if hovered_before { (LIGHT, DARK_TEXT, LIGHT) } else { (Color32::from_white_alpha(10), BONE, LINE_STRONG) };
    let b = egui::Button::new(RichText::new(text.to_uppercase()).size(12.0).family(semibold()).color(ink).extra_letter_spacing(2.4))
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::ZERO);
    let r = ui.add(b);
    let hot = r.hovered() || focused(ui, &r);
    ui.ctx().data_mut(|d| d.insert_temp(id.with("h"), hot));
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if hot != hovered_before {
        ui.ctx().request_repaint(); // the look follows one frame later
    }
    r
}

/// A nav-style text button: dust capitals that turn bone, with an underline bar on hover.
pub fn link(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let r = ui.add(egui::Button::new(RichText::new(text.to_uppercase()).size(11.5).family(semibold()).color(DUST).extra_letter_spacing(2.6)).frame(false));
    let t = ui.ctx().animate_bool_with_time(r.id.with("u"), r.hovered() || focused(ui, &r), 0.2);
    if t > 0.0 {
        let y = r.rect.bottom() + 1.0;
        let cx = r.rect.center().x;
        let half = r.rect.width() * 0.5 * t * 0.8;
        ui.painter().line_segment([Pos2::new(cx - half, y), Pos2::new(cx + half, y)], Stroke::new(2.0, BONE));
        ui.painter().text(r.rect.center(), egui::Align2::CENTER_CENTER, "", FontId::default(), BONE);
    }
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r
}

/// A row of choices as hairline boxes; the chosen one is filled light. Returns true when the value changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, items: &[(T, &str)]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (v, label) in items {
            let on = *value == *v;
            let text = RichText::new(label.to_uppercase()).family(semibold()).size(12.0).extra_letter_spacing(1.6).color(if on { DARK_TEXT } else { DUST });
            let b = egui::Button::new(text)
                .fill(if on { LIGHT } else { FIELD })
                .stroke(Stroke::new(1.0, if on { LIGHT } else { LINE }))
                .corner_radius(CornerRadius::ZERO)
                .min_size(egui::vec2(66.0, 32.0));
            let r = ui.add(b);
            if r.hovered() && !on {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if (r.hovered() || focused(ui, &r)) && !on {
                ui.painter().rect_stroke(r.rect, CornerRadius::ZERO, Stroke::new(1.0, LINE_STRONG), egui::StrokeKind::Inside);
            }
            if focused(ui, &r) {
                brackets(ui.painter(), r.rect, 1.0);
            }
            if r.clicked() && !on {
                *value = *v;
                changed = true;
            }
        }
    });
    changed
}

/// Tabs as the site's top navigation: capitals, the chosen one bone with a bar under it.
pub fn tabs<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, items: &[(T, &str)]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 22.0;
        for (v, label) in items {
            let on = *value == *v;
            let r = ui.add(egui::Button::new(RichText::new(label.to_uppercase()).size(12.0).family(semibold()).extra_letter_spacing(2.6).color(if on { BONE } else { DUST })).frame(false));
            let f = focused(ui, &r);
            let t = ui.ctx().animate_bool_with_time(r.id.with("tab"), on || r.hovered() || f, 0.25);
            let full = if on || f { 1.0 } else { 0.5 };
            if f {
                brackets(ui.painter(), r.rect, 1.0);
            }
            if t > 0.0 {
                let y = r.rect.bottom() + 6.0;
                let half = r.rect.width() * 0.5 * t * full;
                ui.painter().line_segment([Pos2::new(r.rect.center().x - half, y), Pos2::new(r.rect.center().x + half, y)], Stroke::new(2.0, BONE));
            }
            if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if r.clicked() && !on {
                *value = *v;
                changed = true;
            }
        }
    });
    ui.add_space(8.0);
    changed
}

/// A square switch: a hairline track, filled light when on.
pub fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = egui::vec2(42.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let f = focused(ui, &resp);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::ZERO, FIELD.lerp_to_gamma(LIGHT, t));
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, if resp.hovered() || f { LINE_STRONG } else { LINE }.lerp_to_gamma(LIGHT, t)), egui::StrokeKind::Inside);
    if f {
        brackets(p, rect, 1.0);
    }
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    let knob = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::splat(12.0));
    p.rect_filled(knob, CornerRadius::ZERO, DUST.lerp_to_gamma(DARK_TEXT, t));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// A dot followed by text, as one fixed-size widget.
pub fn status_dot(ui: &mut egui::Ui, color: Color32, text: impl Into<RichText>) -> egui::Response {
    let galley = egui::WidgetText::from(text.into()).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, TextStyle::Body);
    let h = galley.size().y.max(18.0);
    let size = egui::vec2(6.0 + 9.0 + galley.size().x, h);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    let p = ui.painter();
    let c = Pos2::new(rect.left() + 3.0, rect.center().y);
    p.circle_filled(c, 5.0, color.gamma_multiply(0.18));
    p.circle_filled(c, 3.0, color);
    p.galley(Pos2::new(rect.left() + 15.0, rect.center().y - galley.size().y / 2.0), galley, BONE);
    resp
}

/// `.chip` with a dot: the site's status badge (colour at 45 % for the border).
pub fn chip(ui: &mut egui::Ui, color: Color32, text: &str) -> egui::Response {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(Margin::symmetric(9, 4))
        .show(ui, |ui| status_dot(ui, color, RichText::new(text.to_uppercase()).size(10.5).family(semibold()).color(color).extra_letter_spacing(2.0)))
        .inner
}

/// A ring with a turning arc.
pub fn spinner(ui: &mut egui::Ui, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let t = ui.input(|i| i.time) as f32;
    let c = rect.center();
    let r = size * 0.38;
    ui.painter().circle_stroke(c, r, Stroke::new(1.2, LINE_STRONG));
    let pts: Vec<Pos2> = (0..=20)
        .map(|i| {
            let a = t * 4.0 + i as f32 / 20.0 * std::f32::consts::PI * 0.8;
            c + egui::vec2(a.cos(), a.sin()) * r
        })
        .collect();
    ui.painter().add(egui::Shape::line(pts, Stroke::new(2.0, color)));
    ui.ctx().request_repaint();
}

/// A thin progress line (the site's scan bar).
pub fn progress(ui: &mut egui::Ui, f: f32, width: f32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(width, 2.0), egui::Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::ZERO, LINE);
    let mut done = r;
    done.set_width(width * f.clamp(0.0, 1.0));
    ui.painter().rect_filled(done, CornerRadius::ZERO, LIGHT);
}

/// Wide-tracked capitals painted at a point (the painter's own text has no letter spacing).
pub fn paint_caps(ui: &egui::Ui, pos: Pos2, anchor: egui::Align2, text: &str, size: f32, color: Color32) {
    let galley = egui::WidgetText::from(RichText::new(text.to_uppercase()).size(size).family(semibold()).color(color).extra_letter_spacing(size * 0.2))
        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, TextStyle::Body);
    let r = anchor.anchor_size(pos, galley.size());
    ui.painter().galley(r.min, galley, color);
}

/// A column of at most `max_w`, centred in the space (the site's ENTER page).
pub fn centered<R>(ui: &mut egui::Ui, max_w: f32, add: impl FnOnce(&mut egui::Ui, f32) -> R) -> R {
    let avail = ui.available_width();
    let w = avail.min(max_w);
    let pad = ((avail - w) / 2.0).max(0.0);
    ui.horizontal_top(|ui| {
        ui.add_space(pad);
        ui.vertical(|ui| {
            ui.set_width(w);
            add(ui, w)
        })
        .inner
    })
    .inner
}
