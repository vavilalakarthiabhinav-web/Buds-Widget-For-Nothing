//! The popup widget: a frosted liquid-glass card that slides and scales in at
//! the top of the primary screen when the earbuds connect. Windows blurs the
//! desktop behind the window (see `glass.rs`); the card paints a translucent
//! tint, light sheen and borders on top of that blur.
//!
//! Everything is painted by hand with `egui::Painter` so the layout stays
//! pixel-stable while the card scales and fades.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Pos2, Rect, Sense,
    Stroke, StrokeKind, Vec2,
};

use crate::protocol::{Battery, Mode};
use crate::settings;
use crate::startup;
use crate::tray::{Tray, UiEvent};
use crate::worker::{self, Command, Event, WorkerHandle};

const CARD_W: f32 = 428.0;
const CARD_H: f32 = 332.0;
/// The window is exactly the card: Windows rounds its corners and blurs the
/// desktop behind it.
pub const WIN_W: f32 = CARD_W;
pub const WIN_H: f32 = CARD_H;

const OPEN_TIME: f32 = 0.62;
const CLOSE_TIME: f32 = 0.26;
const SHOW_TIME: f32 = 6.5;
const TOP_OFFSET: f32 = 42.0;

// Glass body: translucent, so the blurred desktop shows through.
const GLASS_TOP: Color32 = Color32::from_rgba_premultiplied(32, 36, 46, 82);
const GLASS_MID: Color32 = Color32::from_rgba_premultiplied(18, 20, 26, 74);
const GLASS_BOTTOM: Color32 = Color32::from_rgba_premultiplied(5, 6, 9, 112);
const COL_WHITE: Color32 = Color32::from_rgb(255, 255, 255);
const COL_ACCENT: Color32 = Color32::from_rgb(226, 32, 40);
const COL_GREEN: Color32 = Color32::from_rgb(48, 209, 88);
const COL_RED: Color32 = Color32::from_rgb(255, 69, 58);
const COL_AMBER: Color32 = Color32::from_rgb(255, 179, 64);
const COL_TRACK: Color32 = Color32::from_rgba_premultiplied(44, 44, 44, 44);
const COL_TEXT: Color32 = Color32::from_rgb(248, 249, 251);
const COL_DIM: Color32 = Color32::from_rgb(196, 199, 208);
const COL_FAINT: Color32 = Color32::from_rgb(156, 160, 172);
const COL_PILL: Color32 = Color32::from_rgba_premultiplied(36, 36, 36, 36);
const COL_SUNKEN: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 72);

// Card layout, in card space (0..CARD_W, 0..CARD_H).
const HEADER_Y: f32 = 38.0;
const RING_Y: f32 = 126.0;
const RING_X: [f32; 3] = [84.0, 214.0, 344.0];
const DIVIDER_Y: f32 = 196.0;
const SEG_X: f32 = 28.0;
const SEG_Y: f32 = 216.0;
const SEG_W: f32 = CARD_W - 56.0;
const SEG_H: f32 = 56.0;
const FOOTER_Y: f32 = 300.0;
const MODES: [Mode; 3] = [Mode::Anc, Mode::Transparency, Mode::Off];

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Hidden,
    Opening(Instant),
    Shown(Instant),
    Closing(Instant),
}

#[derive(Clone, Copy)]
struct Xf {
    scale: f32,
    dy: f32,
}

impl Xf {
    /// Card-space point to window-space point.
    fn pt(&self, x: f32, y: f32) -> Pos2 {
        let cx = WIN_W / 2.0;
        let cy = WIN_H / 2.0;
        Pos2::new(
            cx + (x - CARD_W / 2.0) * self.scale,
            cy + (y - CARD_H / 2.0) * self.scale + self.dy,
        )
    }

    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(self.pt(x0, y0), self.pt(x1, y1))
    }

    /// Card-space length to window-space length.
    fn r(&self, v: f32) -> f32 {
        v * self.scale
    }
}

fn fade(color: Color32, alpha: f32) -> Color32 {
    let a = (alpha.clamp(0.0, 1.0) * color.a() as f32).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

/// Fill a rounded rectangle with a top-to-bottom colour gradient.
fn gradient_rounded_rect(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    top: Color32,
    bottom: Color32,
) {
    gradient_rounded_rect_stops(painter, rect, radius, &[(0.0, top), (1.0, bottom)]);
}

/// Same as [`gradient_rounded_rect`], with several colour stops (0..1 in y).
/// A triangle fan around the centre keeps the corners smooth because linear
/// colour interpolation in y gives the exact same gradient everywhere.
fn gradient_rounded_rect_stops(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    stops: &[(f32, Color32)],
) {
    let color_at = |t: f32| -> Color32 {
        let t = t.clamp(0.0, 1.0);
        let mut i = 0;
        while i + 2 < stops.len() && t > stops[i + 1].0 {
            i += 1;
        }
        let (t0, c0) = stops[i];
        let (t1, c1) = stops[(i + 1).min(stops.len() - 1)];
        let f = if (t1 - t0).abs() < 1e-6 {
            0.0
        } else {
            (t - t0) / (t1 - t0)
        };
        mix(c0, c1, f)
    };
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let corners = [
        (Pos2::new(rect.left() + r, rect.top() + r), 180.0_f32),
        (Pos2::new(rect.right() - r, rect.top() + r), 270.0),
        (Pos2::new(rect.right() - r, rect.bottom() - r), 0.0),
        (Pos2::new(rect.left() + r, rect.bottom() - r), 90.0),
    ];
    let mut points = Vec::with_capacity(4 * 9);
    for (corner, start) in corners {
        for i in 0..=8 {
            let angle = (start + 90.0 * i as f32 / 8.0).to_radians();
            points.push(corner + Vec2::new(angle.cos(), angle.sin()) * r);
        }
    }
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(
        rect.center(),
        color_at((rect.center().y - rect.top()) / rect.height()),
    );
    for p in &points {
        mesh.colored_vertex(*p, color_at((p.y - rect.top()) / rect.height()));
    }
    let n = points.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn fam(name: &str) -> FontFamily {
    FontFamily::Name(Arc::from(name))
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    const C1: f32 = 1.30;
    const C3: f32 = C1 + 1.0;
    1.0 + C3 * (t - 1.0).powi(3) + C1 * (t - 1.0).powi(2)
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let sources = [
        ("regular", "C:/Windows/Fonts/segoeui.ttf"),
        ("semi", "C:/Windows/Fonts/seguisb.ttf"),
        ("bold", "C:/Windows/Fonts/seguisb.ttf"),
    ];
    for (name, path) in sources {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        fonts
            .font_data
            .insert(name.to_string(), Arc::new(egui::FontData::from_owned(bytes)));
        fonts
            .families
            .insert(fam(name), vec![name.to_string()]);
        if name == "regular" {
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, name.to_string());
        }
    }
    ctx.set_fonts(fonts);
}

pub struct BudsApp {
    events: Receiver<Event>,
    commands: Sender<Command>,
    ui_events: Receiver<UiEvent>,
    worker: WorkerHandle,
    tray: Option<Tray>,

    device_name: Option<String>,
    connected: bool,
    battery: Battery,
    mode: Option<Mode>,
    firmware: Option<String>,

    // Smoothly animated display values.
    shown_left: Option<f32>,
    shown_right: Option<f32>,
    shown_case: Option<f32>,
    mode_pos: f32,

    phase: Phase,
    pending_show: bool,
    view_scale: f32,
    view_dy: f32,
    view_alpha: f32,
    last_tick: Instant,
}

impl BudsApp {
    pub fn new(cc: &eframe::CreationContext<'_>, show_now: bool) -> Self {
        let ctx = cc.egui_ctx.clone();
        setup_fonts(&ctx);

        let (events_tx, events_rx) = std::sync::mpsc::channel();
        let (commands_tx, commands_rx) = std::sync::mpsc::channel();
        let (ui_tx, ui_rx) = std::sync::mpsc::channel();

        let wake_ctx = ctx.clone();
        let worker = worker::spawn(
            events_tx,
            commands_rx,
            settings::load_address(),
            move || wake_ctx.request_repaint(),
        );
        let wake_ctx = ctx.clone();
        let tray = crate::tray::create(ui_tx, move || wake_ctx.request_repaint());

        Self {
            events: events_rx,
            commands: commands_tx,
            ui_events: ui_rx,
            worker,
            tray,
            device_name: None,
            connected: false,
            battery: Battery::default(),
            mode: None,
            firmware: None,
            shown_left: None,
            shown_right: None,
            shown_case: None,
            mode_pos: 0.0,
            phase: Phase::Hidden,
            pending_show: show_now,
            view_scale: 0.86,
            view_dy: -18.0,
            view_alpha: 0.0,
            last_tick: Instant::now(),
        }
    }

    fn window_rect(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(WIN_W, WIN_H))
    }

    /// Place the popup at the top centre of the primary monitor and show it.
    fn show(&mut self, ctx: &egui::Context) {
        let monitor_w = ctx.input(|i| {
            i.viewport()
                .monitor_size
                .map(|s| s.x)
                .unwrap_or(1920.0)
        });
        let x = ((monitor_w - WIN_W) / 2.0).max(0.0);
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new(x, TOP_OFFSET)));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        crate::glass::apply();
        let _ = self.commands.send(Command::Refresh);
        self.phase = Phase::Opening(Instant::now());
        self.view_alpha = 0.0;
        ctx.request_repaint();
    }

    fn start_closing(&mut self) {
        if !matches!(self.phase, Phase::Closing(_) | Phase::Hidden) {
            self.phase = Phase::Closing(Instant::now());
        }
    }

    fn update_tooltip(&self) {
        let Some(tray) = &self.tray else {
            return;
        };
        let text = match (&self.device_name, self.connected) {
            (Some(name), true) => {
                let mut parts = Vec::new();
                if let Some(cell) = self.battery.left {
                    parts.push(format!("L {}%", cell.percent));
                }
                if let Some(cell) = self.battery.right {
                    parts.push(format!("R {}%", cell.percent));
                }
                if let Some(cell) = self.battery.case {
                    parts.push(format!("Case {}%", cell.percent));
                }
                if parts.is_empty() {
                    format!("Buds Widget - {name} connected")
                } else {
                    format!("Buds Widget - {name}: {}", parts.join("  "))
                }
            }
            (Some(name), false) => format!("Buds Widget - {name} not connected"),
            (None, _) => "Buds Widget - waiting for earbuds".to_string(),
        };
        tray.set_tooltip(&text);
    }

    fn handle_ui_event(&mut self, ctx: &egui::Context, event: UiEvent) -> bool {
        match event {
            UiEvent::Show => self.show(ctx),
            UiEvent::Refresh => {
                let _ = self.commands.send(Command::Refresh);
            }
            UiEvent::ToggleStartup => {
                let enabled = !startup::is_enabled();
                let _ = startup::set_enabled(enabled);
                startup::mark_chosen();
                if let Some(tray) = &self.tray {
                    tray.startup.set_checked(enabled);
                }
                self.update_tooltip();
            }
            UiEvent::Quit => {
                self.worker.stop();
                self.tray = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return true;
            }
        }
        false
    }

    fn handle_worker_event(&mut self, ctx: &egui::Context, event: Event) {
        match event {
            Event::Device { name, .. } => {
                self.device_name = Some(name);
                self.update_tooltip();
            }
            Event::Connected { name } => {
                self.device_name = Some(name);
                self.connected = true;
                self.update_tooltip();
                if !matches!(self.phase, Phase::Opening(_) | Phase::Shown(_)) {
                    self.show(ctx);
                }
            }
            Event::Disconnected { .. } | Event::LinkError { .. } => {
                self.connected = false;
                self.mode = None;
                self.start_closing();
                self.update_tooltip();
            }
            Event::NoDevice | Event::BluetoothError(_) => {
                if self.connected {
                    self.connected = false;
                    self.mode = None;
                    self.start_closing();
                }
                self.update_tooltip();
            }
            Event::Battery(battery) => {
                self.battery = battery;
                self.update_tooltip();
            }
            Event::Mode(mode) => self.mode = Some(mode),
            Event::Firmware(text) => self.firmware = Some(text),
        }
    }

    fn animate_values(&mut self, dt: f32) {
        let k = 1.0 - (-dt * 10.0).exp();
        let step = |current: Option<f32>, target: Option<f32>| match (current, target) {
            (Some(c), Some(t)) => Some(c + (t - c) * k),
            (None, Some(t)) => Some(t * k),
            (_, None) => None,
        };
        self.shown_left = step(self.shown_left, self.battery.left.map(|c| c.percent as f32));
        self.shown_right = step(self.shown_right, self.battery.right.map(|c| c.percent as f32));
        self.shown_case = step(self.shown_case, self.battery.case.map(|c| c.percent as f32));

        if let Some(mode) = self.mode {
            let target = match mode {
                Mode::Anc => 0.0,
                Mode::Transparency => 1.0,
                Mode::Off => 2.0,
            };
            self.mode_pos += (target - self.mode_pos) * (1.0 - (-dt * 14.0).exp());
        }
    }

    fn values_moving(&self) -> bool {
        let near = |current: Option<f32>, target: Option<f32>| match (current, target) {
            (Some(c), Some(t)) => (c - t).abs() > 0.15,
            _ => false,
        };
        near(self.shown_left, self.battery.left.map(|c| c.percent as f32))
            || near(self.shown_right, self.battery.right.map(|c| c.percent as f32))
            || near(self.shown_case, self.battery.case.map(|c| c.percent as f32))
    }

    // ------------------------------------------------------------------ //
    // Painting
    // ------------------------------------------------------------------ //

    fn paint(&mut self, ui: &mut egui::Ui) {
        let painter = ui.painter().clone();
        let xf = Xf {
            scale: self.view_scale,
            dy: self.view_dy,
        };
        let alpha = self.view_alpha;

        // Glass body: a translucent tint over the blurred desktop.
        let card = xf.rect(0.0, 0.0, CARD_W, CARD_H);
        let r = xf.r(26.0);
        let radius = CornerRadius::same(r.round() as u8);
        gradient_rounded_rect_stops(
            &painter,
            card,
            r,
            &[
                (0.0, fade(GLASS_TOP, alpha)),
                (0.46, fade(GLASS_MID, alpha)),
                (1.0, fade(GLASS_BOTTOM, alpha)),
            ],
        );

        // Light sheen on the top half, like light on a glass edge.
        let sheen = xf.rect(0.0, 0.0, CARD_W, CARD_H * 0.46);
        gradient_rounded_rect_stops(
            &painter,
            sheen,
            r,
            &[
                (0.0, fade(COL_WHITE, alpha * 0.13)),
                (1.0, fade(COL_WHITE, alpha * 0.0)),
            ],
        );
        // Soft bounce light at the bottom rim.
        let bounce = xf.rect(0.0, CARD_H * 0.70, CARD_W, CARD_H);
        gradient_rounded_rect_stops(
            &painter,
            bounce,
            r,
            &[
                (0.0, fade(COL_WHITE, alpha * 0.0)),
                (1.0, fade(COL_WHITE, alpha * 0.06)),
            ],
        );

        // Bright glass rim, plus a faint inner rim for depth.
        painter.rect_stroke(
            card,
            radius,
            Stroke::new(1.2, fade(COL_WHITE, alpha * 0.32)),
            StrokeKind::Inside,
        );
        let inner = card.shrink(xf.r(2.2));
        painter.rect_stroke(
            inner,
            CornerRadius::same(xf.r(23.8).round() as u8),
            Stroke::new(1.0, fade(COL_WHITE, alpha * 0.08)),
            StrokeKind::Inside,
        );

        // Header: red dot, device name, status pill.
        painter.circle_filled(xf.pt(28.0, HEADER_Y), xf.r(5.0), fade(COL_ACCENT, alpha));
        let name = self.device_name.clone().unwrap_or_else(|| "Nothing earbuds".into());
        let name: String = if name.chars().count() > 22 {
            let mut s: String = name.chars().take(21).collect();
            s.push('…');
            s
        } else {
            name
        };
        painter.text(
            xf.pt(41.0, HEADER_Y - 0.5),
            Align2::LEFT_CENTER,
            name,
            FontId::new(xf.r(18.5), fam("semi")),
            fade(COL_TEXT, alpha),
        );

        let (status_text, status_dot) = if self.connected {
            ("Connected", COL_GREEN)
        } else {
            ("Waiting", COL_AMBER)
        };
        let measure_font = |size: f32| FontId::new(size, fam("semi"));
        let text_w = painter
            .layout_no_wrap(status_text.to_string(), measure_font(12.5), fade(COL_TEXT, alpha))
            .size()
            .x;
        let pill_w = text_w + 31.0;
        let pill_h = 25.0;
        let pill_x1 = CARD_W - 26.0;
        let pill_x0 = pill_x1 - pill_w;
        painter.rect_filled(
            xf.rect(pill_x0, HEADER_Y - pill_h / 2.0, pill_x1, HEADER_Y + pill_h / 2.0),
            CornerRadius::same(xf.r(pill_h / 2.0).round() as u8),
            fade(COL_PILL, alpha),
        );
        painter.circle_filled(xf.pt(pill_x0 + 11.0, HEADER_Y), xf.r(3.0), fade(status_dot, alpha));
        painter.text(
            xf.pt(pill_x0 + 19.0, HEADER_Y),
            Align2::LEFT_CENTER,
            status_text,
            FontId::new(xf.r(12.5), fam("semi")),
            fade(COL_TEXT, alpha),
        );

        // Battery rings.
        let rings: [(Option<f32>, Option<crate::protocol::Cell>, &str); 3] = [
            (self.shown_left, self.battery.left, "Left"),
            (self.shown_right, self.battery.right, "Right"),
            (self.shown_case, self.battery.case, "Case"),
        ];
        for (i, (value, cell, label)) in rings.into_iter().enumerate() {
            self.paint_ring(&painter, &xf, alpha, RING_X[i], value, cell, label);
        }

        // Divider.
        painter.line_segment(
            [xf.pt(40.0, DIVIDER_Y), xf.pt(CARD_W - 40.0, DIVIDER_Y)],
            Stroke::new(1.0, fade(COL_WHITE, alpha * 0.13)),
        );

        // Segmented noise control.
        let seg = xf.rect(SEG_X, SEG_Y, SEG_X + SEG_W, SEG_Y + SEG_H);
        let seg_radius = CornerRadius::same(xf.r(SEG_H / 2.0).round() as u8);
        painter.rect_filled(seg, seg_radius, fade(COL_SUNKEN, alpha));
        painter.rect_stroke(
            seg,
            seg_radius,
            Stroke::new(1.0, fade(COL_WHITE, alpha * 0.13)),
            StrokeKind::Inside,
        );
        let inner_x0 = SEG_X + 4.0;
        let inner_w = SEG_W - 8.0;
        let item_w = inner_w / 3.0;
        let inner_h = SEG_H - 8.0;
        if self.mode.is_some() {
            let ix0 = inner_x0 + self.mode_pos * item_w;
            let indicator = xf.rect(ix0, SEG_Y + 4.0, ix0 + item_w, SEG_Y + SEG_H - 4.0);
            // Soft red glow under the active pill.
            for (grow, a) in [(xf.r(5.0), 0.10_f32), (xf.r(2.5), 0.16)] {
                painter.rect_filled(
                    indicator.expand(grow),
                    CornerRadius::same(xf.r(inner_h / 2.0 + grow).round() as u8),
                    Color32::from_rgba_unmultiplied(226, 32, 40, (alpha * a * 255.0) as u8),
                );
            }
            gradient_rounded_rect(
                &painter,
                indicator,
                xf.r(inner_h / 2.0),
                fade(Color32::from_rgb(246, 66, 74), alpha),
                fade(Color32::from_rgb(204, 24, 34), alpha),
            );
        }
        for (i, mode) in MODES.into_iter().enumerate() {
            let active = self.mode == Some(mode);
            let cx = inner_x0 + (i as f32 + 0.5) * item_w;
            let (family, color) = if active {
                (fam("semi"), COL_TEXT)
            } else {
                (fam("regular"), COL_DIM)
            };
            painter.text(
                xf.pt(cx, SEG_Y + SEG_H / 2.0),
                Align2::CENTER_CENTER,
                mode.label(),
                FontId::new(xf.r(13.5), family),
                fade(color, alpha),
            );
        }

        // Footer: firmware version.
        let footer = match &self.firmware {
            Some(fw) if !fw.is_empty() => format!("Firmware {fw}"),
            _ => "Buds Widget for Nothing".to_string(),
        };
        painter.text(
            xf.pt(CARD_W / 2.0, FOOTER_Y),
            Align2::CENTER_CENTER,
            footer,
            FontId::new(xf.r(11.5), fam("regular")),
            fade(COL_FAINT, alpha),
        );

        // Clicks on the noise control (only when fully shown).
        if matches!(self.phase, Phase::Shown(_)) {
            for (i, mode) in MODES.into_iter().enumerate() {
                let rect = xf.rect(
                    inner_x0 + i as f32 * item_w,
                    SEG_Y + 4.0,
                    inner_x0 + (i as f32 + 1.0) * item_w,
                    SEG_Y + SEG_H - 4.0,
                );
                let response =
                    ui.interact(rect, ui.make_persistent_id(("mode-segment", i)), Sense::click());
                if response.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if response.clicked() {
                    let _ = self.commands.send(Command::SetMode(mode));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_ring(
        &self,
        painter: &egui::Painter,
        xf: &Xf,
        alpha: f32,
        cx: f32,
        value: Option<f32>,
        cell: Option<crate::protocol::Cell>,
        label: &str,
    ) {
        let center = xf.pt(cx, RING_Y);
        let thick = xf.r(8.0).max(1.0);
        let radius = (xf.r(46.0) - thick / 2.0).max(0.5);
        painter.circle_stroke(
            center,
            radius,
            Stroke::new(thick, fade(COL_TRACK, alpha)),
        );
        painter.circle_stroke(
            center,
            radius,
            Stroke::new(1.0, fade(COL_WHITE, alpha * 0.10)),
        );

        let Some(value) = value else {
            painter.text(
                xf.pt(cx, RING_Y - 9.0),
                Align2::CENTER_CENTER,
                "--",
                FontId::new(xf.r(25.0), fam("bold")),
                fade(COL_FAINT, alpha),
            );
            painter.text(
                xf.pt(cx, RING_Y + 14.0),
                Align2::CENTER_CENTER,
                label,
                FontId::new(xf.r(12.0), fam("regular")),
                fade(COL_FAINT, alpha),
            );
            return;
        };

        let charging = cell.map(|c| c.charging).unwrap_or(false);
        let percent = value.clamp(0.0, 100.0);
        let (ring_color, number_color) = if charging {
            (COL_GREEN, COL_GREEN)
        } else if percent <= 20.0 {
            (COL_RED, COL_RED)
        } else {
            (COL_ACCENT, COL_TEXT)
        };

        let frac = percent / 100.0;
        if frac >= 0.999 {
            painter.circle_stroke(center, radius, Stroke::new(thick, fade(ring_color, alpha)));
        } else if frac > 0.002 {
            let steps = ((frac * 72.0) as usize).max(2);
            let mut points = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let angle = -std::f32::consts::FRAC_PI_2
                    + frac * std::f32::consts::TAU * (i as f32 / steps as f32);
                points.push(center + Vec2::new(angle.cos(), angle.sin()) * radius);
            }
            let first = points[0];
            let last = *points.last().unwrap_or(&first);
            painter.line(points, Stroke::new(thick, fade(ring_color, alpha)));
            painter.circle_filled(first, thick / 2.0, fade(ring_color, alpha));
            painter.circle_filled(last, thick / 2.0, fade(ring_color, alpha));
        }

        painter.text(
            xf.pt(cx, RING_Y - 9.0),
            Align2::CENTER_CENTER,
            format!("{}%", percent.round() as i32),
            FontId::new(xf.r(25.0), fam("bold")),
            fade(number_color, alpha),
        );
        painter.text(
            xf.pt(cx, RING_Y + 14.0),
            Align2::CENTER_CENTER,
            label,
            FontId::new(xf.r(12.0), fam("regular")),
            fade(COL_DIM, alpha),
        );
        if charging {
            painter.text(
                xf.pt(cx, RING_Y + 28.0),
                Align2::CENTER_CENTER,
                "Charging",
                FontId::new(xf.r(10.5), fam("semi")),
                fade(COL_GREEN, alpha),
            );
        }
    }
}

impl eframe::App for BudsApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.pending_show {
            self.pending_show = false;
            self.show(ctx);
        }

        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().clamp(0.0, 0.1);
        self.last_tick = now;

        while let Ok(event) = self.ui_events.try_recv() {
            if self.handle_ui_event(ctx, event) {
                return;
            }
        }

        while let Ok(event) = self.events.try_recv() {
            self.handle_worker_event(ctx, event);
        }

        self.animate_values(dt);

        match self.phase {
            Phase::Hidden => {
                self.view_scale = 0.86;
                self.view_dy = -18.0;
                self.view_alpha = 0.0;
            }
            Phase::Opening(started) => {
                let t = ((now.duration_since(started).as_secs_f32()) / OPEN_TIME).clamp(0.0, 1.0);
                self.view_scale = 0.86 + 0.14 * ease_out_back(t);
                self.view_dy = -18.0 * (1.0 - ease_out_cubic(t));
                self.view_alpha = (t / 0.35).clamp(0.0, 1.0);
                if t >= 1.0 {
                    self.phase = Phase::Shown(now);
                }
                ctx.request_repaint_after(Duration::from_millis(15));
            }
            Phase::Shown(since) => {
                self.view_scale = 1.0;
                self.view_dy = 0.0;
                self.view_alpha = 1.0;
                // Hover pauses the auto-hide timer.
                let hovered = ctx.input(|i| {
                    i.pointer
                        .hover_pos()
                        .map(|p| self.window_rect().contains(p))
                        .unwrap_or(false)
                });
                let since = if hovered { now } else { since };
                self.phase = Phase::Shown(since);
                if now.duration_since(since).as_secs_f32() >= SHOW_TIME {
                    self.phase = Phase::Closing(now);
                }
                let delay = if self.values_moving() { 16 } else { 50 };
                ctx.request_repaint_after(Duration::from_millis(delay));
            }
            Phase::Closing(started) => {
                let t = ((now.duration_since(started).as_secs_f32()) / CLOSE_TIME).clamp(0.0, 1.0);
                let e = t * t;
                self.view_scale = 1.0 - 0.10 * e;
                self.view_dy = -14.0 * e;
                self.view_alpha = 1.0 - t;
                if t >= 1.0 {
                    self.phase = Phase::Hidden;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                } else {
                    ctx.request_repaint_after(Duration::from_millis(15));
                }
            }
        }

        if self.values_moving() && !matches!(self.phase, Phase::Hidden) {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.phase == Phase::Hidden {
            return;
        }
        self.paint(ui);
    }
}
