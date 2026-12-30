//! The flyout widget: a compact "Nothing OS x liquid frosted glass" panel that
//! drops in above the taskbar in the bottom-right corner when the earbuds
//! connect (and from the tray icon, the desktop shortcut or `--show`).
//!
//! Everything is painted by hand with `egui::Painter`; Windows blurs the
//! desktop behind the window (`glass.rs`) and rounds the window corners.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Pos2, Rect, Sense, Stroke,
    StrokeKind, Vec2,
};

use crate::protocol::{self, AncLevel, Battery, Mode};
use crate::settings;
use crate::startup;
use crate::tray::{Tray, UiEvent};
use crate::win;
use crate::worker::{self, Command, DeviceChoice, Event, WorkerHandle};

// --------------------------------------------------------------------------
// Geometry
// --------------------------------------------------------------------------

pub const WIN_W: f32 = 360.0;
const H_BASE: f32 = 428.0;
const H_TALL: f32 = 462.0;
const PAD: f32 = 18.0;
const RADIUS: f32 = 28.0;
const BOTTOM_MARGIN: f32 = 16.0;

const OPEN_TIME: f32 = 0.26;
const CLOSE_TIME: f32 = 0.18;
const SHOW_TIME: f32 = 6.5;

// Layout in card space (0..WIN_W, 0..height).
const HEADER_Y: f32 = 32.0;
const ART_Y: f32 = 58.0;
const ART_H: f32 = 50.0;
const PILL_Y: f32 = 118.0;
const PILL_H: f32 = 62.0;
const BAR_Y: f32 = 190.0;
const BAR_H: f32 = 50.0;
const CHIP_Y: f32 = 248.0;
const CHIP_H: f32 = 26.0;
const TILES_Y: f32 = 250.0;
const TILES_Y_CHIPS: f32 = 284.0;
const TILE_H: f32 = 62.0;
const TILE_GAP: f32 = 10.0;
const FOOTER_FROM_END: f32 = 24.0;

// Settings view layout.
const SET_ACCENT_LABEL_Y: f32 = 70.0;
const SET_ACCENT_Y: f32 = 84.0;
const SET_ACCENT_H: f32 = 34.0;
const SET_DEVICE_LABEL_Y: f32 = 142.0;
const SET_DEVICE_BOX_Y: f32 = 154.0;
const SET_DEVICE_ROW_H: f32 = 38.0;

// --------------------------------------------------------------------------
// Palette
// --------------------------------------------------------------------------

const C_WHITE: Color32 = Color32::WHITE;
const C_TEXT: Color32 = Color32::from_rgb(255, 255, 255);
const C_MUTED: Color32 = Color32::from_rgb(142, 142, 147); // #8E8E93
const C_RECESS: Color32 = Color32::from_rgb(10, 10, 12); // #0A0A0C
const C_RED: Color32 = Color32::from_rgb(215, 25, 33); // Nothing Red #D71921
const C_ORANGE: Color32 = Color32::from_rgb(255, 79, 0); // CMF Signature Orange #FF4F00
const C_GREEN: Color32 = Color32::from_rgb(48, 209, 88);
const C_WARN: Color32 = Color32::from_rgb(255, 69, 58);

const MODES: [Mode; 3] = [Mode::Anc, Mode::Transparency, Mode::Off];

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Hidden,
    Opening(Instant),
    Shown(Instant),
    Closing(Instant),
}

/// Card-space to window-space transform (used for the entrance/exit animation).
#[derive(Clone, Copy)]
struct Xf {
    w: f32,
    h: f32,
    scale: f32,
    dy: f32,
    alpha: f32,
}

impl Xf {
    fn pt(&self, x: f32, y: f32) -> Pos2 {
        Pos2::new(
            self.w / 2.0 + (x - self.w / 2.0) * self.scale,
            self.h / 2.0 + (y - self.h / 2.0) * self.scale + self.dy,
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

// --------------------------------------------------------------------------
// Small helpers
// --------------------------------------------------------------------------

fn fade(color: Color32, alpha: f32) -> Color32 {
    let a = (alpha.clamp(0.0, 1.0) * color.a() as f32).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

fn white(alpha: f32) -> Color32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(255, 255, 255, a)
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

fn fam(name: &str) -> FontFamily {
    FontFamily::Name(Arc::from(name))
}

/// CSS `cubic-bezier(x1, y1, x2, y2)` evaluated at `x`.
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;
    let sample_x = |t: f32| ((ax * t + bx) * t + cx) * t;
    let sample_dx = |t: f32| (3.0 * ax * t + 2.0 * bx) * t + cx;
    let sample_y = |t: f32| ((ay * t + by) * t + cy) * t;
    let mut t = x;
    for _ in 0..8 {
        let err = sample_x(t) - x;
        if err.abs() < 1e-4 {
            break;
        }
        let d = sample_dx(t);
        if d.abs() < 1e-6 {
            break;
        }
        t = (t - err / d).clamp(0.0, 1.0);
    }
    sample_y(t)
}

/// `cubic-bezier(0.22, 1, 0.36, 1)`: fast leave, soft landing.
fn fluid(x: f32) -> f32 {
    bezier(0.22, 1.0, 0.36, 1.0, x)
}

/// Fill a rounded rectangle with a top-to-bottom colour gradient (colour stops, 0..1 in y).
fn gradient_rounded_rect_stops(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    stops: &[(f32, Color32)],
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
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
    let mut points = Vec::with_capacity(4 * 9);
    if r <= 0.05 {
        points.push(rect.left_top());
        points.push(rect.right_top());
        points.push(rect.right_bottom());
        points.push(rect.left_bottom());
    } else {
        let corners = [
            (Pos2::new(rect.left() + r, rect.top() + r), 180.0_f32),
            (Pos2::new(rect.right() - r, rect.top() + r), 270.0),
            (Pos2::new(rect.right() - r, rect.bottom() - r), 0.0),
            (Pos2::new(rect.left() + r, rect.bottom() - r), 90.0),
        ];
        for (corner, start) in corners {
            for i in 0..=8 {
                let angle = (start + 90.0 * i as f32 / 8.0).to_radians();
                points.push(corner + Vec2::new(angle.cos(), angle.sin()) * r);
            }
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

/// Glass hairline card: soft fill, a faint top highlight and 1px border.
fn glass_fill(painter: &egui::Painter, rect: Rect, radius: f32, fill: Color32, border: Color32) {
    painter.rect_filled(rect, CornerRadius::same(radius.round() as u8), fill);
    if rect.height() > 6.0 {
        let sheen = Rect::from_min_max(
            rect.min,
            Pos2::new(rect.right(), rect.top() + rect.height() * 0.45),
        );
        gradient_rounded_rect_stops(
            painter,
            sheen,
            radius,
            &[(0.0, white(0.045)), (1.0, white(0.0))],
        );
    }
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius.round() as u8),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // Nothing-inspired dot-matrix display font (NDot 55, from the Nothing brand
    // typeface). Used only for the device title, status header and battery %.
    fonts.font_data.insert(
        "dot".to_string(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Ndot-55.otf"
        ))),
    );
    fonts.font_data.insert(
        "dot_bold".to_string(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Ndot-55.otf"
        ))),
    );
    fonts.families.insert(fam("dot"), vec!["dot".to_string()]);
    fonts
        .families
        .insert(fam("dot_bold"), vec!["dot_bold".to_string()]);

    // Clean geometric sans for labels and buttons (Segoe UI).
    let sources = [
        ("sans", "C:/Windows/Fonts/segoeui.ttf"),
        ("semi", "C:/Windows/Fonts/seguisb.ttf"),
        ("bold", "C:/Windows/Fonts/segoeuib.ttf"),
    ];
    for (name, path) in sources {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        fonts
            .font_data
            .insert(name.to_string(), Arc::new(egui::FontData::from_owned(bytes)));
        fonts.families.insert(fam(name), vec![name.to_string()]);
        if name == "sans" {
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, name.to_string());
        }
    }
    ctx.set_fonts(fonts);
}

// --------------------------------------------------------------------------
// App
// --------------------------------------------------------------------------

pub struct BudsApp {
    events: Receiver<Event>,
    commands: Sender<Command>,
    ui_events: Receiver<UiEvent>,
    worker: WorkerHandle,
    tray: Option<Tray>,

    device_name: Option<String>,
    device_address: Option<String>,
    connected: bool,
    battery: Battery,
    mode: Option<Mode>,
    anc_level: Option<AncLevel>,
    bass: Option<(bool, u8)>,
    eq: Option<u8>,
    low_lag: Option<bool>,
    in_ear: Option<bool>,
    dual: Option<bool>,
    firmware: Option<String>,
    devices: Vec<DeviceChoice>,
    accent_orange: bool,
    startup_on: bool,
    show_settings: bool,

    // Smoothly animated display values.
    shown_left: Option<f32>,
    shown_right: Option<f32>,
    shown_case: Option<f32>,
    mode_pos: f32,
    mode_vel: f32,
    tile_hover: [f32; 4],
    tile_press: [f32; 4],
    sheen: Pos2,
    sheen_alpha: f32,
    sheen_init: bool,
    cursor_local: Option<Pos2>,
    time: f32,

    phase: Phase,
    pending_show: bool,
    outside_closed_at: Option<Instant>,
    view_scale: f32,
    view_dy: f32,
    view_alpha: f32,
    last_tick: Instant,
    last_size: (f32, f32),
    last_pos: (f32, f32),
}

impl BudsApp {
    pub fn new(cc: &eframe::CreationContext<'_>, show_now: bool, show_event: Option<usize>) -> Self {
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
        let tray = crate::tray::create(ui_tx.clone(), move || wake_ctx.request_repaint());

        // A second launch (Desktop shortcut) wakes the running copy through
        // this event: open the flyout, never start a duplicate window.
        if let Some(event) = show_event {
            let wake_ctx = ctx.clone();
            let tx = ui_tx.clone();
            win::spawn_show_waiter(event as *mut std::ffi::c_void, move || {
                let _ = tx.send(UiEvent::Open);
                wake_ctx.request_repaint();
            });
        }

        Self {
            events: events_rx,
            commands: commands_tx,
            ui_events: ui_rx,
            worker,
            tray,
            device_name: None,
            device_address: settings::load_address(),
            connected: false,
            battery: Battery::default(),
            mode: None,
            anc_level: None,
            bass: None,
            eq: None,
            low_lag: None,
            in_ear: None,
            dual: None,
            firmware: None,
            devices: Vec::new(),
            accent_orange: settings::load_accent_orange(),
            startup_on: startup::is_enabled(),
            show_settings: false,
            shown_left: None,
            shown_right: None,
            shown_case: None,
            mode_pos: 0.0,
            mode_vel: 0.0,
            tile_hover: [0.0; 4],
            tile_press: [1.0; 4],
            sheen: Pos2::ZERO,
            sheen_alpha: 0.0,
            sheen_init: false,
            cursor_local: None,
            time: 0.0,
            phase: Phase::Hidden,
            pending_show: show_now,
            outside_closed_at: None,
            view_scale: 0.95,
            view_dy: 18.0,
            view_alpha: 0.0,
            last_tick: Instant::now(),
            last_size: (0.0, 0.0),
            last_pos: (f32::NAN, f32::NAN),
        }
    }

    fn accent(&self) -> Color32 {
        if self.accent_orange {
            C_ORANGE
        } else {
            C_RED
        }
    }

    fn cmf(&self) -> bool {
        protocol::is_cmf(self.device_name.as_deref().unwrap_or(""))
    }

    /// ANC strength levels are a Nothing Ear feature. CMF Buds 2a only has one
    /// ANC level, so the chips stay hidden for it.
    fn anc_levels_supported(&self) -> bool {
        let lower = self.device_name.as_deref().unwrap_or("").to_lowercase();
        self.connected && !lower.is_empty() && !lower.contains("buds 2a") && !lower.contains("b185")
    }

    fn chips_shown(&self) -> bool {
        self.mode == Some(Mode::Anc) && self.anc_levels_supported()
    }

    fn win_h(&self) -> f32 {
        if self.show_settings {
            H_BASE
        } else if self.chips_shown() {
            H_TALL
        } else {
            H_BASE
        }
    }

    fn footer_y(&self) -> f32 {
        if self.show_settings {
            self.win_h() - 24.0
        } else {
            let tiles_y = if self.chips_shown() {
                TILES_Y_CHIPS
            } else {
                TILES_Y
            };
            tiles_y + TILE_H * 2.0 + TILE_GAP + FOOTER_FROM_END
        }
    }

    /// Open the flyout. It sits above the taskbar in the bottom-right corner.
    fn show(&mut self, ctx: &egui::Context) {
        self.phase = Phase::Opening(Instant::now());
        self.view_alpha = 0.0;
        self.outside_closed_at = None;
        crate::glass::apply();
        self.layout(ctx, true);
        let _ = self.commands.send(Command::Refresh);
        if self.show_settings {
            let _ = self.commands.send(Command::ListDevices);
        }
        ctx.request_repaint();
    }

    /// Keep the window size and bottom-right anchor (16 px above the taskbar)
    /// in sync with the content. Win32 does the move and the show directly.
    fn layout(&mut self, ctx: &egui::Context, force: bool) {
        let h = self.win_h();
        let ppp = ctx.pixels_per_point().max(0.5);
        let (wl, wt, wr, wb) = win::work_area();
        let x = (wr as f32 / ppp - WIN_W - BOTTOM_MARGIN).max(wl as f32 / ppp);
        let y = (wb as f32 / ppp - h - BOTTOM_MARGIN).max(wt as f32 / ppp);
        let moved = (self.last_pos.0 - x).abs() > 0.5 || (self.last_pos.1 - y).abs() > 0.5;
        let resized = self.last_size != (WIN_W, h);
        if force || moved || resized {
            self.last_pos = (x, y);
            self.last_size = (WIN_W, h);
            win::place_flyout(x, y, WIN_W, h, ppp);
        }
    }

    fn start_closing(&mut self) {
        if !matches!(self.phase, Phase::Closing(_) | Phase::Hidden) {
            self.phase = Phase::Closing(Instant::now());
        }
    }

    /// Mouse cursor in window-local points, or `None` when it is outside the flyout.
    fn cursor_in_window(&self, ctx: &egui::Context) -> Option<Pos2> {
        if matches!(self.phase, Phase::Hidden) || !self.last_pos.0.is_finite() {
            return None;
        }
        let (cx, cy) = win::cursor_pos()?;
        let ppp = ctx.pixels_per_point().max(0.5);
        let lx = cx as f32 - self.last_pos.0 * ppp;
        let ly = cy as f32 - self.last_pos.1 * ppp;
        if lx >= 0.0 && ly >= 0.0 && lx <= WIN_W * ppp && ly <= self.win_h() * ppp {
            Some(Pos2::new(lx / ppp, ly / ppp))
        } else {
            None
        }
    }

    /// True when the mouse is over a window-space rectangle.
    fn hover_at(&self, rect: Rect) -> bool {
        self.cursor_local
            .map(|p| rect.contains(p))
            .unwrap_or(false)
            && !matches!(self.phase, Phase::Hidden | Phase::Closing(_))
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

    fn toggle_startup(&mut self) {
        let enabled = !startup::is_enabled();
        let _ = startup::set_enabled(enabled);
        startup::mark_chosen();
        self.startup_on = enabled;
        if let Some(tray) = &self.tray {
            tray.set_startup_checked(enabled);
        }
    }

    fn handle_ui_event(&mut self, ctx: &egui::Context, event: UiEvent) -> bool {
        match event {
            UiEvent::Open => {
                if matches!(self.phase, Phase::Hidden) {
                    self.show(ctx);
                }
            }
            UiEvent::Toggle => match self.phase {
                Phase::Hidden => self.show(ctx),
                Phase::Closing(started) => {
                    // A click on the tray icon also counts as a click outside the
                    // flyout; if that is what closed it, let it close.
                    let by_outside = self
                        .outside_closed_at
                        .map(|t| t.duration_since(started) < Duration::from_millis(700))
                        .unwrap_or(false);
                    if !by_outside {
                        self.show(ctx);
                    }
                }
                _ => self.start_closing(),
            },
            UiEvent::ToggleStartup => self.toggle_startup(),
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
            Event::Device { name, address } => {
                self.device_name = Some(name);
                self.device_address = Some(address);
                self.update_tooltip();
            }
            Event::Connected { name } => {
                let was_connected = self.connected;
                self.device_name = Some(name);
                self.connected = true;
                self.update_tooltip();
                // Strict transition trigger: pop open only on
                // disconnected -> connected, never again while connected.
                let visible = matches!(self.phase, Phase::Opening(_) | Phase::Shown(_));
                if !was_connected && !visible {
                    self.show(ctx);
                }
            }
            Event::Disconnected { .. } | Event::LinkError { .. } => {
                self.connected = false;
                self.clear_features();
                self.update_tooltip();
            }
            Event::NoDevice | Event::BluetoothError(_) => {
                if self.connected {
                    self.connected = false;
                    self.clear_features();
                }
                self.update_tooltip();
            }
            Event::Battery(battery) => {
                self.battery = battery;
                self.update_tooltip();
            }
            Event::Mode(mode) => {
                // Size depends on whether the ANC level chips show.
                self.mode = Some(mode);
                if let Some(v) = self.mode_target() {
                    if matches!(self.phase, Phase::Hidden) {
                        self.mode_pos = v;
                        self.mode_vel = 0.0;
                    }
                }
            }
            Event::AncLevel(level) => self.anc_level = Some(level),
            Event::Bass { enabled, level } => self.bass = Some((enabled, level)),
            Event::Eq(code) => self.eq = Some(code),
            Event::LowLag(on) => self.low_lag = Some(on),
            Event::InEar(on) => self.in_ear = Some(on),
            Event::Dual(on) => self.dual = Some(on),
            Event::Firmware(text) => self.firmware = Some(text),
            Event::DeviceList(list) => self.devices = list,
        }
    }

    fn clear_features(&mut self) {
        self.mode = None;
        self.anc_level = None;
        self.bass = None;
        self.eq = None;
        self.low_lag = None;
        self.in_ear = None;
        self.dual = None;
    }

    fn mode_target(&self) -> Option<f32> {
        self.mode.map(|mode| match mode {
            Mode::Anc => 0.0,
            Mode::Transparency => 1.0,
            Mode::Off => 2.0,
        })
    }

    fn animate_values(&mut self, dt: f32, pointer: Option<Pos2>) {
        let k = 1.0 - (-dt * 10.0).exp();
        let step = |current: Option<f32>, target: Option<f32>| match (current, target) {
            (Some(c), Some(t)) => Some(c + (t - c) * k),
            (None, Some(t)) => Some(t * k),
            (_, None) => None,
        };
        self.shown_left = step(self.shown_left, self.battery.left.map(|c| c.percent as f32));
        self.shown_right = step(self.shown_right, self.battery.right.map(|c| c.percent as f32));
        self.shown_case = step(self.shown_case, self.battery.case.map(|c| c.percent as f32));

        // Liquid spring for the sliding mode thumb.
        if let Some(target) = self.mode_target() {
            let steps = ((dt / 0.008).ceil() as usize).clamp(1, 16);
            let h = dt / steps as f32;
            for _ in 0..steps {
                let accel = (target - self.mode_pos) * 420.0 - self.mode_vel * 34.0;
                self.mode_vel += accel * h;
                self.mode_pos += self.mode_vel * h;
            }
        }

        // Cursor sheen follows the pointer with a soft lag.
        let ks = 1.0 - (-dt * 9.0).exp();
        if let Some(p) = pointer {
            if !self.sheen_init {
                self.sheen = p;
                self.sheen_init = true;
            }
            self.sheen += (p - self.sheen) * ks;
        }
        let target_alpha = if pointer.is_some() { 1.0 } else { 0.0 };
        self.sheen_alpha += (target_alpha - self.sheen_alpha) * (1.0 - (-dt * 8.0).exp());
    }

    fn values_moving(&self) -> bool {
        let near = |current: Option<f32>, target: Option<f32>| match (current, target) {
            (Some(c), Some(t)) => (c - t).abs() > 0.15,
            _ => false,
        };
        near(self.shown_left, self.battery.left.map(|c| c.percent as f32))
            || near(self.shown_right, self.battery.right.map(|c| c.percent as f32))
            || near(self.shown_case, self.battery.case.map(|c| c.percent as f32))
            || (self.mode_vel.abs() > 0.01 && self.mode_target().is_some())
    }

    // ------------------------------------------------------------------ //
    // Painting: shared pieces
    // ------------------------------------------------------------------ //

    fn paint(&mut self, ui: &mut egui::Ui) {
        let h = self.win_h();
        let xf = Xf {
            w: WIN_W,
            h,
            scale: self.view_scale,
            dy: self.view_dy,
            alpha: self.view_alpha,
        };
        let painter = ui.painter().clone();
        let alpha = xf.alpha;
        let accent = self.accent();
        let connected = self.connected;

        // --- Smoked liquid glass body -------------------------------------
        let card = xf.rect(0.0, 0.0, WIN_W, h);
        let r = xf.r(RADIUS);
        let radius = CornerRadius::same(r.round() as u8);
        gradient_rounded_rect_stops(
            &painter,
            card,
            r,
            &[
                (0.0, fade(Color32::from_rgb(28, 28, 32), alpha * 0.74)),
                (0.45, fade(Color32::from_rgb(14, 14, 16), alpha * 0.72)),
                (1.0, fade(Color32::from_rgb(7, 7, 9), alpha * 0.80)),
            ],
        );

        // Barely visible micro dot grid (3% white), clipped to the rounded shape.
        let spacing = 14.0_f32;
        let mut y = 8.0_f32;
        while y < h - 4.0 {
            let mut x = 8.0_f32;
            while x < WIN_W - 4.0 {
                if rounded_contains(x, y, WIN_W, h, RADIUS + 3.0) {
                    painter.circle_filled(
                        xf.pt(x, y),
                        xf.r(0.9).max(0.4),
                        white(alpha * 0.03),
                    );
                }
                x += spacing;
            }
            y += spacing;
        }

        // Cursor-reactive sheen: a soft light that follows the mouse.
        if self.sheen_alpha > 0.01 {
            let clipped = painter.with_clip_rect(card);
            let layers = 8;
            for i in 0..layers {
                let t = i as f32 / (layers - 1) as f32;
                let rad = xf.r(92.0 * (1.0 - t * 0.86));
                clipped.circle_filled(
                    self.sheen,
                    rad,
                    white(alpha * self.sheen_alpha * 0.0085),
                );
            }
        }

        // Top glass sheen and bright top rim.
        let sheen = xf.rect(0.0, 0.0, WIN_W, h * 0.34);
        gradient_rounded_rect_stops(
            &painter,
            sheen,
            r,
            &[
                (0.0, fade(C_WHITE, alpha * 0.10)),
                (1.0, fade(C_WHITE, alpha * 0.0)),
            ],
        );
        let rim = xf.rect(0.0, 0.0, WIN_W, 2.2);
        gradient_rounded_rect_stops(
            &painter,
            rim,
            r.min(1.1),
            &[
                (0.0, fade(C_WHITE, alpha * 0.24)),
                (1.0, fade(C_WHITE, alpha * 0.03)),
            ],
        );
        // Hairline glass border.
        painter.rect_stroke(
            card,
            radius,
            Stroke::new(1.0, fade(C_WHITE, alpha * 0.14)),
            StrokeKind::Inside,
        );

        if self.show_settings {
            let footer_y = self.footer_y();
            self.paint_header(ui, &painter, &xf, alpha, accent, connected);
            self.paint_settings(ui, &painter, &xf, alpha, accent);
            painter.text(
                xf.pt(WIN_W / 2.0, footer_y),
                Align2::CENTER_CENTER,
                "Buds Widget for Nothing · v1.0.1",
                FontId::new(xf.r(10.0), fam("sans")),
                fade(C_MUTED, alpha * 0.8),
            );
        } else {
            let footer_y = self.footer_y();
            self.paint_header(ui, &painter, &xf, alpha, accent, connected);
            self.paint_battery_art(&painter, &xf, alpha, accent, connected);
            self.paint_battery_pills(&painter, &xf, alpha, accent, connected);
            self.paint_noise_bar(ui, &painter, &xf, alpha, accent, connected);
            if self.chips_shown() {
                self.paint_anc_chips(ui, &painter, &xf, alpha, accent);
            }
            self.paint_tiles(ui, &painter, &xf, alpha, accent, connected);
            let footer = match (&self.device_name, &self.firmware) {
                (Some(name), Some(fw)) if !fw.is_empty() => format!("{name} · FW {fw}"),
                (Some(name), _) => name.clone(),
                _ => "Buds Widget for Nothing".to_string(),
            };
            painter.text(
                xf.pt(WIN_W / 2.0, footer_y),
                Align2::CENTER_CENTER,
                footer,
                FontId::new(xf.r(10.0), fam("sans")),
                fade(C_MUTED, alpha * 0.8),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_header(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        xf: &Xf,
        alpha: f32,
        accent: Color32,
        connected: bool,
    ) {
        // Pulsing status LED.
        let pulse = 0.55 + 0.45 * (0.5 + 0.5 * (self.time * 3.0).sin());
        let led_color = if connected { C_GREEN } else { C_WARN };
        let led = xf.pt(28.0, HEADER_Y);
        painter.circle_filled(led, xf.r(9.5), fade(led_color, alpha * 0.14 * pulse));
        painter.circle_filled(led, xf.r(4.0), fade(led_color, alpha * (0.65 + 0.35 * pulse)));

        // Dot-matrix device title.
        let raw = self
            .device_name
            .clone()
            .unwrap_or_else(|| "Nothing buds".to_string());
        let mut title = raw.to_uppercase();
        if title.chars().count() > 14 {
            title = title.chars().take(13).collect::<String>() + "…";
        }
        painter.text(
            xf.pt(40.0, HEADER_Y - 1.0),
            Align2::LEFT_CENTER,
            title,
            FontId::new(xf.r(16.0), fam("dot_bold")),
            fade(C_TEXT, alpha),
        );
        let subtitle = if connected { "CONNECTED" } else { "WAITING FOR BUDS" };
        painter.text(
            xf.pt(41.0, HEADER_Y + 15.0),
            Align2::LEFT_CENTER,
            subtitle,
            FontId::new(xf.r(8.0), fam("dot")),
            fade(C_MUTED, alpha),
        );

        // Minimize and settings icons.
        let interactive = matches!(self.phase, Phase::Shown(_));
        let min_rect = xf.rect(WIN_W - 76.0, HEADER_Y - 14.0, WIN_W - 48.0, HEADER_Y + 14.0);
        let gear_rect = xf.rect(WIN_W - 42.0, HEADER_Y - 14.0, WIN_W - 14.0, HEADER_Y + 14.0);
        let min_hover = interactive && self.hover_at(min_rect);
        let gear_hover = interactive && self.hover_at(gear_rect);
        if min_hover || gear_hover {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        for (rect, hov, active) in [
            (min_rect, min_hover, false),
            (gear_rect, gear_hover, self.show_settings),
        ] {
            if hov || active {
                painter.rect_filled(
                    rect,
                    CornerRadius::same(xf.r(14.0).round() as u8),
                    fade(C_WHITE, alpha * if hov { 0.10 } else { 0.06 }),
                );
            }
        }
        // Minimize glyph.
        let min_col = if min_hover { C_WHITE } else { C_MUTED };
        let mc = xf.pt(WIN_W - 62.0, HEADER_Y);
        painter.line_segment(
            [mc + Vec2::new(-5.5, 0.0) * xf.scale, mc + Vec2::new(5.5, 0.0) * xf.scale],
            Stroke::new(xf.r(1.5), fade(min_col, alpha)),
        );
        // Gear glyph.
        let gear_col = if gear_hover || self.show_settings {
            accent
        } else {
            C_MUTED
        };
        let gc = xf.pt(WIN_W - 28.0, HEADER_Y);
        painter.circle_stroke(
            gc,
            xf.r(4.8),
            Stroke::new(xf.r(1.5), fade(gear_col, alpha)),
        );
        painter.circle_filled(gc, xf.r(1.6), fade(gear_col, alpha));
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::TAU / 8.0 + 0.2;
            let dir = Vec2::new(a.cos(), a.sin());
            painter.line_segment(
                [gc + dir * xf.r(6.2), gc + dir * xf.r(8.2)],
                Stroke::new(xf.r(1.6), fade(gear_col, alpha)),
            );
        }

        // Clicks.
        if interactive {
            let min_resp = ui.interact(
                min_rect,
                ui.make_persistent_id("header-min"),
                Sense::click(),
            );
            if min_resp.clicked() {
                self.start_closing();
            }
            let gear_resp = ui.interact(
                gear_rect,
                ui.make_persistent_id("header-gear"),
                Sense::click(),
            );
            if gear_resp.clicked() {
                self.show_settings = !self.show_settings;
                if self.show_settings {
                    let _ = self.commands.send(Command::ListDevices);
                }
                // Height may change between views: layout is applied in logic.
            }
        }
    }

    fn paint_battery_art(
        &self,
        painter: &egui::Painter,
        xf: &Xf,
        alpha: f32,
        accent: Color32,
        connected: bool,
    ) {
        let top = ART_Y;
        let dim = if connected { 1.0 } else { 0.45 };
        let outline = |on: bool| -> Color32 {
            if on {
                fade(C_WHITE, alpha * 0.34 * dim)
            } else {
                fade(C_WHITE, alpha * 0.13)
            }
        };
        let fill = |on: bool| -> Color32 {
            if on {
                fade(C_WHITE, alpha * 0.08 * dim)
            } else {
                fade(C_WHITE, alpha * 0.03)
            }
        };

        // Two earbuds, each with a round head and a slim stem.
        let buds = [
            (76.0_f32, self.battery.left.is_some()),
            (284.0_f32, self.battery.right.is_some()),
        ];
        for (cx, on) in buds {
            let head_c = xf.pt(cx, top + 9.0);
            let head_r = xf.r(9.5);
            painter.circle_filled(head_c, head_r, fill(on));
            painter.circle_stroke(head_c, head_r, Stroke::new(xf.r(1.3), outline(on)));
            let stem = xf.rect(cx - 4.0, top + 15.0, cx + 4.0, top + ART_H);
            let stem_r = CornerRadius::same(xf.r(4.0).round() as u8);
            painter.rect_filled(stem, stem_r, fill(on));
            painter.rect_stroke(
                stem,
                stem_r,
                Stroke::new(xf.r(1.3), outline(on)),
                StrokeKind::Inside,
            );
        }

        // Charging case in the middle.
        let case_on = self.battery.case.is_some();
        let case_rect = xf.rect(180.0 - 34.0, top + 3.0, 180.0 + 34.0, top + ART_H - 2.0);
        let case_r = CornerRadius::same(xf.r(13.0).round() as u8);
        painter.rect_filled(case_rect, case_r, fill(case_on || connected));
        painter.rect_stroke(
            case_rect,
            case_r,
            Stroke::new(xf.r(1.3), outline(case_on || connected)),
            StrokeKind::Inside,
        );
        // Lid seam.
        let lid_y = top + 16.0;
        painter.line_segment(
            [xf.pt(180.0 - 30.0, lid_y), xf.pt(180.0 + 30.0, lid_y)],
            Stroke::new(xf.r(1.1), fade(C_WHITE, alpha * 0.20 * dim)),
        );
        // Case LED.
        let charging = self.battery.case.map(|c| c.charging).unwrap_or(false)
            || self.battery.left.map(|c| c.charging).unwrap_or(false)
            || self.battery.right.map(|c| c.charging).unwrap_or(false);
        let led_color = if charging { C_GREEN } else { accent };
        painter.circle_filled(
            xf.pt(180.0, top + 26.0),
            xf.r(1.9),
            fade(led_color, alpha * if connected { 0.95 } else { 0.35 }),
        );
    }

    fn paint_battery_pills(
        &self,
        painter: &egui::Painter,
        xf: &Xf,
        alpha: f32,
        accent: Color32,
        connected: bool,
    ) {
        let gap = 10.0;
        let pw = (WIN_W - 2.0 * PAD - 2.0 * gap) / 3.0;
        let items: [(Option<f32>, Option<protocol::Cell>, &str); 3] = [
            (self.shown_left, self.battery.left, "L"),
            (self.shown_right, self.battery.right, "R"),
            (self.shown_case, self.battery.case, "CASE"),
        ];
        for (i, (value, cell, label)) in items.into_iter().enumerate() {
            let x0 = PAD + i as f32 * (pw + gap);
            let rect = xf.rect(x0, PILL_Y, x0 + pw, PILL_Y + PILL_H);
            glass_fill(
                painter,
                rect,
                xf.r(20.0),
                fade(C_WHITE, alpha * 0.06),
                fade(C_WHITE, alpha * 0.10),
            );
            let dim = if connected { 1.0 } else { 0.5 };

            painter.text(
                xf.pt(x0 + 14.0, PILL_Y + 19.0),
                Align2::LEFT_CENTER,
                label,
                FontId::new(xf.r(10.5), fam("semi")),
                fade(C_MUTED, alpha * dim),
            );

            // Thin progress ring on the right side of the pill.
            let ring_c = xf.pt(x0 + pw - 24.0, PILL_Y + PILL_H / 2.0);
            let ring_r = xf.r(12.5);
            let ring_t = xf.r(3.2);
            painter.circle_stroke(
                ring_c,
                ring_r,
                Stroke::new(ring_t, fade(C_RECESS, alpha * 0.95)),
            );
            painter.circle_stroke(
                ring_c,
                ring_r + ring_t * 0.5,
                Stroke::new(1.0, fade(C_WHITE, alpha * 0.08)),
            );

            let shown = value.map(|v| v.clamp(0.0, 100.0));
            let (percent_text, percent_color) = match shown {
                Some(v) => (format!("{}%", v.round() as i32), C_TEXT),
                None => ("--".to_string(), C_MUTED),
            };
            painter.text(
                xf.pt(x0 + 13.0, PILL_Y + 40.0),
                Align2::LEFT_CENTER,
                percent_text,
                FontId::new(xf.r(15.0), fam("dot_bold")),
                fade(percent_color, alpha * dim),
            );

            if let Some(v) = shown {
                if v > 0.5 {
                    let charging = cell.map(|c| c.charging).unwrap_or(false);
                    let ring_color = if charging {
                        C_GREEN
                    } else if v <= 20.0 {
                        C_WARN
                    } else {
                        accent
                    };
                    let frac = v / 100.0;
                    let radius = ring_r - ring_t * 0.0;
                    if frac >= 0.995 {
                        painter.circle_stroke(
                            ring_c,
                            ring_r,
                            Stroke::new(ring_t, fade(ring_color, alpha)),
                        );
                    } else {
                        let steps = ((frac * 48.0) as usize).max(2);
                        let mut points = Vec::with_capacity(steps + 1);
                        for s in 0..=steps {
                            let angle = -std::f32::consts::FRAC_PI_2
                                + std::f32::consts::TAU * frac * (s as f32 / steps as f32);
                            points.push(ring_c + Vec2::new(angle.cos(), angle.sin()) * radius);
                        }
                        let first = points[0];
                        let last = *points.last().unwrap_or(&first);
                        painter.line(points, Stroke::new(ring_t, fade(ring_color, alpha)));
                        painter.circle_filled(first, ring_t / 2.0, fade(ring_color, alpha));
                        painter.circle_filled(last, ring_t / 2.0, fade(ring_color, alpha));
                    }
                }
            }
        }
    }

    fn paint_noise_bar(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        xf: &Xf,
        alpha: f32,
        accent: Color32,
        connected: bool,
    ) {
        let bar = xf.rect(PAD, BAR_Y, WIN_W - PAD, BAR_Y + BAR_H);
        let bar_r = xf.r(BAR_H / 2.0);
        let bar_corner = CornerRadius::same(bar_r.round() as u8);
        painter.rect_filled(bar, bar_corner, fade(C_RECESS, alpha * 0.62));
        gradient_rounded_rect_stops(
            painter,
            Rect::from_min_max(
                xf.pt(PAD, BAR_Y),
                xf.pt(WIN_W - PAD, BAR_Y + BAR_H * 0.45),
            ),
            bar_r,
            &[(0.0, white(alpha * 0.0)), (1.0, white(alpha * 0.0))],
        );
        painter.rect_stroke(
            bar,
            bar_corner,
            Stroke::new(1.0, fade(C_WHITE, alpha * 0.09)),
            StrokeKind::Inside,
        );

        let inner_pad = 4.0;
        let inner_x = PAD + inner_pad;
        let inner_w = WIN_W - 2.0 * PAD - 2.0 * inner_pad;
        let item_w = inner_w / 3.0;
        let thumb_h = BAR_H - 2.0 * inner_pad;

        // Sliding liquid glass thumb behind the active mode.
        if self.mode.is_some() {
            let pos = self.mode_pos.clamp(-0.08, 2.08);
            let tx0 = inner_x + pos * item_w;
            let thumb = xf.rect(tx0, BAR_Y + inner_pad, tx0 + item_w, BAR_Y + inner_pad + thumb_h);
            let thumb_r = xf.r(thumb_h / 2.0);
            // Soft accent glow.
            for (grow, a) in [(xf.r(5.0), 0.08_f32), (xf.r(2.5), 0.15)] {
                painter.rect_filled(
                    thumb.expand(grow),
                    CornerRadius::same((thumb_r + grow).round() as u8),
                    fade(accent, alpha * a),
                );
            }
            gradient_rounded_rect_stops(
                painter,
                thumb,
                thumb_r,
                &[
                    (0.0, fade(C_WHITE, alpha * 0.22)),
                    (0.55, fade(C_WHITE, alpha * 0.13)),
                    (1.0, fade(C_WHITE, alpha * 0.09)),
                ],
            );
            painter.rect_stroke(
                thumb,
                CornerRadius::same(thumb_r.round() as u8),
                Stroke::new(1.0, fade(C_WHITE, alpha * 0.34)),
                StrokeKind::Inside,
            );
            // Thin accent underline for the active mode.
            let line_y = BAR_Y + BAR_H - inner_pad - 3.0;
            painter.line_segment(
                [
                    xf.pt(tx0 + item_w * 0.32, line_y),
                    xf.pt(tx0 + item_w * 0.68, line_y),
                ],
                Stroke::new(xf.r(2.0), fade(accent, alpha)),
            );
        }

        let interactive = matches!(self.phase, Phase::Shown(_)) && connected;
        for (i, mode) in MODES.into_iter().enumerate() {
            let active = self.mode == Some(mode);
            let seg_rect = xf.rect(
                inner_x + i as f32 * item_w,
                BAR_Y + inner_pad,
                inner_x + (i as f32 + 1.0) * item_w,
                BAR_Y + inner_pad + thumb_h,
            );
            let hovered = interactive && self.hover_at(seg_rect);
            if hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if interactive {
                let resp = ui.interact(
                    seg_rect,
                    ui.make_persistent_id(("mode-segment", i)),
                    Sense::click(),
                );
                if resp.clicked() {
                    // Optimistic update; the worker confirms with a read-back.
                    self.mode = Some(mode);
                    let _ = self.commands.send(Command::SetMode(mode));
                }
            }
            let color = if active {
                C_WHITE
            } else if hovered {
                Color32::from_rgb(215, 216, 222)
            } else {
                C_MUTED
            };
            let family = if active { fam("semi") } else { fam("sans") };
            let label = mode.label();
            let max_w = item_w - 10.0;
            let mut size = 11.0_f32;
            let mut font = FontId::new(xf.r(size), family.clone());
            let mut width = painter
                .layout_no_wrap(label.to_string(), font.clone(), color)
                .size()
                .x;
            if width > xf.r(max_w) {
                size = (size * xf.r(max_w) / width).max(8.5);
                font = FontId::new(xf.r(size), family);
                width = painter
                    .layout_no_wrap(label.to_string(), font.clone(), color)
                    .size()
                    .x;
            }
            let _ = width;
            painter.text(
                xf.pt(inner_x + (i as f32 + 0.5) * item_w, BAR_Y + BAR_H / 2.0),
                Align2::CENTER_CENTER,
                label,
                font,
                fade(color, alpha * if connected { 1.0 } else { 0.55 }),
            );
        }
    }

    fn paint_anc_chips(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        xf: &Xf,
        alpha: f32,
        accent: Color32,
    ) {
        let gap = 8.0;
        let cw = (WIN_W - 2.0 * PAD - 3.0 * gap) / 4.0;
        let interactive = matches!(self.phase, Phase::Shown(_)) && self.connected;
        for (i, level) in protocol::ANC_LEVELS.into_iter().enumerate() {
            let x0 = PAD + i as f32 * (cw + gap);
            let rect = xf.rect(x0, CHIP_Y, x0 + cw, CHIP_Y + CHIP_H);
            let active = self.anc_level == Some(level);
            let hovered = self.hover_at(rect);
            if interactive && hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if interactive {
                let resp = ui.interact(rect, ui.make_persistent_id(("anc-chip", i)), Sense::click());
                if resp.clicked() {
                    self.anc_level = Some(level);
                    let _ = self.commands.send(Command::SetAncLevel(level));
                }
            }
            let corner = CornerRadius::same(xf.r(CHIP_H / 2.0).round() as u8);
            let fill = if active {
                fade(accent, alpha * 0.85)
            } else if hovered {
                fade(C_WHITE, alpha * 0.11)
            } else {
                fade(C_WHITE, alpha * 0.06)
            };
            painter.rect_filled(rect, corner, fill);
            painter.rect_stroke(
                rect,
                corner,
                Stroke::new(
                    1.0,
                    if active {
                        fade(C_WHITE, alpha * 0.30)
                    } else {
                        fade(C_WHITE, alpha * 0.10)
                    },
                ),
                StrokeKind::Inside,
            );
            painter.text(
                xf.pt(x0 + cw / 2.0, CHIP_Y + CHIP_H / 2.0),
                Align2::CENTER_CENTER,
                level.label(),
                FontId::new(xf.r(11.0), if active { fam("semi") } else { fam("sans") }),
                fade(if active { C_WHITE } else { C_MUTED }, alpha),
            );
        }
    }

    fn paint_tiles(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        xf: &Xf,
        alpha: f32,
        accent: Color32,
        connected: bool,
    ) {
        let tiles_y = if self.chips_shown() {
            TILES_Y_CHIPS
        } else {
            TILES_Y
        };
        let tw = (WIN_W - 2.0 * PAD - TILE_GAP) / 2.0;
        let interactive = matches!(self.phase, Phase::Shown(_)) && connected;
        let titles = ["Ultra Bass", "Equalizer", "Low Lag Mode", "Dual Connection"];

        for i in 0..4 {
            let col = i % 2;
            let row = i / 2;
            let x0 = PAD + col as f32 * (tw + TILE_GAP);
            let y0 = tiles_y + row as f32 * (TILE_H + TILE_GAP);
            let base = xf.rect(x0, y0, x0 + tw, y0 + TILE_H);
            let id = ("tile", i);

            let mut resp = None;
            if interactive {
                let r = ui.interact(base, ui.make_persistent_id(id), Sense::click());
                resp = Some(r);
            }
            let over_tile = self.hover_at(base);
            if interactive && over_tile {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let hover_target = if over_tile { 1.0 } else { 0.0 };
            let press_target = if over_tile && win::left_button_down() {
                0.97
            } else {
                1.0
            };
            self.tile_hover[i] += (hover_target - self.tile_hover[i]) * 0.22;
            self.tile_press[i] += (press_target - self.tile_press[i]) * 0.35;
            let hov = self.tile_hover[i].clamp(0.0, 1.0);
            let press = self.tile_press[i];

            let rect = if (press - 1.0).abs() > 0.001 {
                Rect::from_center_size(base.center(), base.size() * xf.scale * press)
            } else {
                base
            };
            let dim = if connected { 1.0 } else { 0.5 };
            glass_fill(
                painter,
                rect,
                xf.r(18.0) * press,
                fade(C_WHITE, alpha * (0.06 + 0.05 * hov)),
                fade(C_WHITE, alpha * (0.10 + 0.07 * hov)),
            );

            // Title and value.
            painter.text(
                xf.pt(x0 + 14.0, y0 + 20.0),
                Align2::LEFT_CENTER,
                titles[i],
                FontId::new(xf.r(12.0) * press, fam("semi")),
                fade(C_TEXT, alpha * dim),
            );

            let (value_text, toggle, dots) = match i {
                0 => {
                    let (enabled, level) = self.bass.unwrap_or((false, 1));
                    (
                        match self.bass {
                            Some((true, l)) => format!("On · Level {l}"),
                            Some((false, _)) => "Off".to_string(),
                            None => "—".to_string(),
                        },
                        Some(enabled),
                        Some((enabled, level)),
                    )
                }
                1 => (
                    match self.eq {
                        Some(code) => protocol::eq_label(self.cmf(), code),
                        None => "—".to_string(),
                    },
                    None,
                    None,
                ),
                2 => (
                    match self.low_lag {
                        Some(true) => "On",
                        Some(false) => "Off",
                        None => "—",
                    }
                    .to_string(),
                    Some(self.low_lag.unwrap_or(false)),
                    None,
                ),
                _ => (
                    match self.dual {
                        Some(true) => "On",
                        Some(false) => "Off",
                        None => "—",
                    }
                    .to_string(),
                    Some(self.dual.unwrap_or(false)),
                    None,
                ),
            };
            painter.text(
                xf.pt(x0 + 14.0, y0 + 42.0),
                Align2::LEFT_CENTER,
                value_text,
                FontId::new(xf.r(10.5) * press, fam("sans")),
                fade(C_MUTED, alpha * dim),
            );

            // Right side: glass switch, or a chevron for the preset cycle.
            if let Some(on) = toggle {
                let sw_w = 30.0;
                let sw_h = 16.0;
                let sx0 = x0 + tw - 14.0 - sw_w;
                let sy0 = y0 + 20.0 - sw_h / 2.0;
                let sw = xf.rect(sx0, sy0, sx0 + sw_w, sy0 + sw_h);
                let sw_r = CornerRadius::same(xf.r(sw_h / 2.0).round() as u8);
                if on {
                    painter.rect_filled(
                        sw.expand(xf.r(2.0)),
                        CornerRadius::same(xf.r(sw_h / 2.0 + 2.0).round() as u8),
                        fade(accent, alpha * 0.22),
                    );
                    painter.rect_filled(sw, sw_r, fade(accent, alpha * 0.95 * dim));
                } else {
                    painter.rect_filled(sw, sw_r, fade(C_WHITE, alpha * 0.14));
                }
                painter.rect_stroke(
                    sw,
                    sw_r,
                    Stroke::new(1.0, fade(C_WHITE, alpha * if on { 0.25 } else { 0.12 })),
                    StrokeKind::Inside,
                );
                let knob_x = if on { sx0 + sw_w - sw_h / 2.0 } else { sx0 + sw_h / 2.0 };
                painter.circle_filled(
                    xf.pt(knob_x, sy0 + sw_h / 2.0),
                    xf.r(sw_h / 2.0 - 2.5),
                    fade(C_WHITE, alpha * if on { 1.0 } else { 0.7 }),
                );
            } else {
                // Cycle chevron.
                let c = xf.pt(x0 + tw - 22.0, y0 + 20.0);
                let col = fade(if hov > 0.5 { C_WHITE } else { C_MUTED }, alpha);
                for k in 0..2 {
                    let ox = (k as f32 - 0.5) * xf.r(5.0);
                    painter.line_segment(
                        [
                            c + Vec2::new(ox - xf.r(2.0), -xf.r(4.0)),
                            c + Vec2::new(ox + xf.r(2.0), 0.0),
                        ],
                        Stroke::new(xf.r(1.4), col),
                    );
                    painter.line_segment(
                        [
                            c + Vec2::new(ox + xf.r(2.0), 0.0),
                            c + Vec2::new(ox - xf.r(2.0), xf.r(4.0)),
                        ],
                        Stroke::new(xf.r(1.4), col),
                    );
                }
            }

            // Ultra Bass level dots (click to change the level).
            let mut dots_clicked = false;
            if let Some((enabled, level)) = dots {
                let dots_rect = xf.rect(x0 + tw - 14.0 - 44.0, y0 + 33.0, x0 + tw - 10.0, y0 + 51.0);
                let level_ok = interactive && enabled;
                if level_ok {
                    let r = ui.interact(
                        dots_rect,
                        ui.make_persistent_id(("bass-level", i)),
                        Sense::click(),
                    );
                    if r.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if r.clicked() {
                        dots_clicked = true;
                        let next = level % protocol::BASS_LEVELS + 1;
                        self.bass = Some((enabled, next));
                        let _ = self
                            .commands
                            .send(Command::SetBass { enabled, level: next });
                    }
                }
                for k in 0..protocol::BASS_LEVELS {
                    let dot_x = x0 + tw - 14.0 - 34.0 + k as f32 * 7.5;
                    let col = if enabled && k < level {
                        accent
                    } else {
                        C_MUTED
                    };
                    let a = if enabled { 1.0 } else { 0.45 };
                    painter.circle_filled(
                        xf.pt(dot_x, y0 + 42.0),
                        xf.r(2.3),
                        fade(col, alpha * a * dim),
                    );
                }
            }

            // Tile clicks.
            if !dots_clicked {
                if let Some(r) = resp.as_ref() {
                    if r.clicked() {
                        match i {
                            0 => {
                                let (enabled, level) = self.bass.unwrap_or((false, 1));
                                let next = !enabled;
                                self.bass = Some((next, level));
                                let _ = self.commands.send(Command::SetBass {
                                    enabled: next,
                                    level,
                                });
                            }
                            1 => {
                                let next = protocol::next_eq_code(self.cmf(), self.eq);
                                self.eq = Some(next);
                                let _ = self.commands.send(Command::SetEq(next));
                            }
                            2 => {
                                let next = !self.low_lag.unwrap_or(false);
                                self.low_lag = Some(next);
                                let _ = self.commands.send(Command::SetLowLag(next));
                            }
                            _ => {
                                let next = !self.dual.unwrap_or(false);
                                self.dual = Some(next);
                                let _ = self.commands.send(Command::SetDual(next));
                            }
                        }
                    }
                }
            }
        }
    }

    fn paint_settings(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        xf: &Xf,
        alpha: f32,
        accent: Color32,
    ) {
        let interactive = matches!(self.phase, Phase::Shown(_));

        // --- Accent choice -------------------------------------------------
        painter.text(
            xf.pt(PAD + 2.0, SET_ACCENT_LABEL_Y),
            Align2::LEFT_CENTER,
            "ACCENT",
            FontId::new(xf.r(8.5), fam("dot")),
            fade(C_MUTED, alpha),
        );
        let gap = 10.0;
        let cw = (WIN_W - 2.0 * PAD - gap) / 2.0;
        let accents = [
            ("Nothing Red", C_RED, false),
            ("CMF Orange", C_ORANGE, true),
        ];
        for (i, (name, color, orange)) in accents.into_iter().enumerate() {
            let x0 = PAD + i as f32 * (cw + gap);
            let rect = xf.rect(x0, SET_ACCENT_Y, x0 + cw, SET_ACCENT_Y + SET_ACCENT_H);
            let selected = self.accent_orange == orange;
            let hovered = self.hover_at(rect);
            if interactive && hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if interactive {
                let r = ui.interact(rect, ui.make_persistent_id(("accent", i)), Sense::click());
                if r.clicked() {
                    self.accent_orange = orange;
                    let _ = settings::save_accent_orange(orange);
                }
            }
            let corner = CornerRadius::same(xf.r(SET_ACCENT_H / 2.0).round() as u8);
            painter.rect_filled(
                rect,
                corner,
                if selected {
                    fade(color, alpha * 0.20)
                } else {
                    fade(C_WHITE, alpha * if hovered { 0.10 } else { 0.06 })
                },
            );
            painter.rect_stroke(
                rect,
                corner,
                Stroke::new(
                    1.0,
                    if selected {
                        fade(color, alpha * 0.85)
                    } else {
                        fade(C_WHITE, alpha * 0.10)
                    },
                ),
                StrokeKind::Inside,
            );
            painter.circle_filled(xf.pt(x0 + 19.0, SET_ACCENT_Y + SET_ACCENT_H / 2.0), xf.r(5.0), fade(color, alpha));
            painter.text(
                xf.pt(x0 + 31.0, SET_ACCENT_Y + SET_ACCENT_H / 2.0),
                Align2::LEFT_CENTER,
                name,
                FontId::new(xf.r(11.0), if selected { fam("semi") } else { fam("sans") }),
                fade(if selected { C_TEXT } else { C_MUTED }, alpha),
            );
        }

        // --- Device picker -------------------------------------------------
        painter.text(
            xf.pt(PAD + 2.0, SET_DEVICE_LABEL_Y),
            Align2::LEFT_CENTER,
            "DEVICE",
            FontId::new(xf.r(8.5), fam("dot")),
            fade(C_MUTED, alpha),
        );
        let rows = self.devices.len().clamp(1, 3);
        let box_h = rows as f32 * SET_DEVICE_ROW_H + 8.0;
        let list_rect = xf.rect(PAD, SET_DEVICE_BOX_Y, WIN_W - PAD, SET_DEVICE_BOX_Y + box_h);
        glass_fill(
            painter,
            list_rect,
            xf.r(16.0),
            fade(C_WHITE, alpha * 0.05),
            fade(C_WHITE, alpha * 0.10),
        );
        if self.devices.is_empty() {
            painter.text(
                xf.pt(PAD + 14.0, SET_DEVICE_BOX_Y + 4.0 + SET_DEVICE_ROW_H / 2.0),
                Align2::LEFT_CENTER,
                "No paired Nothing / CMF buds found",
                FontId::new(xf.r(11.5), fam("sans")),
                fade(C_MUTED, alpha),
            );
        } else {
            let mut chosen: Option<String> = None;
            for (idx, dev) in self.devices.iter().take(3).enumerate() {
                let row_y = SET_DEVICE_BOX_Y + 4.0 + idx as f32 * SET_DEVICE_ROW_H;
                let rect = xf.rect(PAD + 2.0, row_y, WIN_W - PAD - 2.0, row_y + SET_DEVICE_ROW_H);
                let selected = self.device_address.as_deref() == Some(dev.address.as_str());
                let hovered = self.hover_at(rect);
                if interactive && hovered {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if interactive {
                    let r = ui.interact(rect, ui.make_persistent_id(("device", idx)), Sense::click());
                    if r.clicked() {
                        chosen = Some(dev.address.clone());
                    }
                }
                if hovered {
                    painter.rect_filled(
                        rect,
                        CornerRadius::same(xf.r(10.0).round() as u8),
                        fade(C_WHITE, alpha * 0.06),
                    );
                }
                if idx > 0 {
                    painter.line_segment(
                        [
                            xf.pt(PAD + 12.0, row_y),
                            xf.pt(WIN_W - PAD - 12.0, row_y),
                        ],
                        Stroke::new(1.0, fade(C_WHITE, alpha * 0.06)),
                    );
                }
                let mut name = dev.name.clone();
                if name.chars().count() > 22 {
                    name = name.chars().take(21).collect::<String>() + "…";
                }
                painter.text(
                    xf.pt(PAD + 14.0, row_y + 13.0),
                    Align2::LEFT_CENTER,
                    name,
                    FontId::new(xf.r(12.0), fam("semi")),
                    fade(C_TEXT, alpha),
                );
                let status = if selected {
                    format!("{} · selected", dev.address)
                } else if dev.connected {
                    format!("{} · connected", dev.address)
                } else {
                    dev.address.clone()
                };
                painter.text(
                    xf.pt(PAD + 14.0, row_y + 27.0),
                    Align2::LEFT_CENTER,
                    status,
                    FontId::new(xf.r(9.5), fam("sans")),
                    fade(C_MUTED, alpha),
                );
                if selected {
                    let c = xf.pt(WIN_W - PAD - 16.0, row_y + SET_DEVICE_ROW_H / 2.0);
                    painter.circle_filled(c, xf.r(4.0), fade(accent, alpha));
                }
            }
            if let Some(address) = chosen {
                self.device_address = Some(address.clone());
                let _ = self.commands.send(Command::UseDevice(address));
            }
        }

        // --- Start with Windows -------------------------------------------
        let startup_y = SET_DEVICE_BOX_Y + box_h + 12.0;
        let startup_rect = xf.rect(PAD, startup_y, WIN_W - PAD, startup_y + 46.0);
        let hovered = self.hover_at(startup_rect);
        if interactive && hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if interactive {
            let r = ui.interact(
                startup_rect,
                ui.make_persistent_id("startup-toggle"),
                Sense::click(),
            );
            if r.clicked() {
                self.toggle_startup();
            }
        }
        glass_fill(
            painter,
            startup_rect,
            xf.r(16.0),
            fade(C_WHITE, alpha * if hovered { 0.11 } else { 0.06 }),
            fade(C_WHITE, alpha * if hovered { 0.16 } else { 0.10 }),
        );
        painter.text(
            xf.pt(PAD + 14.0, startup_y + 23.0),
            Align2::LEFT_CENTER,
            "Start with Windows",
            FontId::new(xf.r(12.0), fam("semi")),
            fade(C_TEXT, alpha),
        );
        let sw_w = 30.0;
        let sw_h = 16.0;
        let sx0 = WIN_W - PAD - 14.0 - sw_w;
        let sy0 = startup_y + 23.0 - sw_h / 2.0;
        let sw = xf.rect(sx0, sy0, sx0 + sw_w, sy0 + sw_h);
        let sw_r = CornerRadius::same(xf.r(sw_h / 2.0).round() as u8);
        if self.startup_on {
            painter.rect_filled(
                sw.expand(xf.r(2.0)),
                CornerRadius::same(xf.r(sw_h / 2.0 + 2.0).round() as u8),
                fade(accent, alpha * 0.22),
            );
            painter.rect_filled(sw, sw_r, fade(accent, alpha * 0.95));
        } else {
            painter.rect_filled(sw, sw_r, fade(C_WHITE, alpha * 0.14));
        }
        painter.rect_stroke(
            sw,
            sw_r,
            Stroke::new(
                1.0,
                fade(C_WHITE, alpha * if self.startup_on { 0.25 } else { 0.12 }),
            ),
            StrokeKind::Inside,
        );
        let knob_x = if self.startup_on {
            sx0 + sw_w - sw_h / 2.0
        } else {
            sx0 + sw_h / 2.0
        };
        painter.circle_filled(
            xf.pt(knob_x, sy0 + sw_h / 2.0),
            xf.r(sw_h / 2.0 - 2.5),
            fade(C_WHITE, alpha * if self.startup_on { 1.0 } else { 0.7 }),
        );
    }
}

/// True when a card-space point is inside the rounded card shape.
fn rounded_contains(x: f32, y: f32, w: f32, h: f32, radius: f32) -> bool {
    let cx = x.clamp(radius, w - radius);
    let cy = y.clamp(radius, h - radius);
    (x - cx) * (x - cx) + (y - cy) * (y - cy) <= radius * radius
}

// --------------------------------------------------------------------------
// eframe App
// --------------------------------------------------------------------------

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
        self.time += dt;

        while let Ok(event) = self.ui_events.try_recv() {
            if self.handle_ui_event(ctx, event) {
                return;
            }
        }

        while let Ok(event) = self.events.try_recv() {
            self.handle_worker_event(ctx, event);
        }

        // The flyout usually does not have keyboard focus, so the mouse position
        // is read from Windows directly (window-local points), not from egui events.
        let cursor = self.cursor_in_window(ctx);
        let hovered = cursor.is_some();
        self.cursor_local = cursor;
        self.animate_values(dt, cursor);

        // Window size and bottom-right anchor follow the current view.
        if !matches!(self.phase, Phase::Hidden) {
            self.layout(ctx, false);
        }

        match self.phase {
            Phase::Hidden => {
                self.view_scale = 0.95;
                self.view_dy = 18.0;
                self.view_alpha = 0.0;
                // eframe shows the window after its first frame even when the
                // app is idle. Keep the window hidden while there is no flyout,
                // so no empty transparent window is left on the desktop.
                if win::flyout_is_visible() {
                    win::hide_flyout();
                }
            }
            Phase::Opening(started) => {
                let t = ((now.duration_since(started).as_secs_f32()) / OPEN_TIME).clamp(0.0, 1.0);
                let e = fluid(t);
                self.view_scale = 0.95 + 0.05 * e;
                self.view_dy = 18.0 * (1.0 - e);
                self.view_alpha = (t / 0.7).clamp(0.0, 1.0);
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
                let since = if hovered { now } else { since };
                self.phase = Phase::Shown(since);
                // Dev helper: debug builds with BUDS_KEEP_OPEN=1 stay open for UI checks.
                let pinned = cfg!(debug_assertions) && std::env::var_os("BUDS_KEEP_OPEN").is_some();
                // Esc closes.
                let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                // Click outside closes (the flyout never takes focus, so a global
                // mouse check is used instead of a focus event).
                let outside_click = !pinned
                    && !hovered
                    && now.duration_since(since).as_millis() > 150
                    && win::left_button_down();
                if esc
                    || outside_click
                    || (!pinned && now.duration_since(since).as_secs_f32() >= SHOW_TIME)
                {
                    if outside_click {
                        self.outside_closed_at = Some(now);
                    }
                    self.phase = Phase::Closing(now);
                }
                let delay = if self.values_moving() {
                    15
                } else {
                    33
                };
                ctx.request_repaint_after(Duration::from_millis(delay));
            }
            Phase::Closing(started) => {
                let t = ((now.duration_since(started).as_secs_f32()) / CLOSE_TIME).clamp(0.0, 1.0);
                let e = t * t * (3.0 - 2.0 * t);
                self.view_scale = 1.0 - 0.04 * e;
                self.view_dy = 12.0 * e;
                self.view_alpha = 1.0 - t;
                if t >= 1.0 {
                    self.phase = Phase::Hidden;
                    self.show_settings = false;
                    win::hide_flyout();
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
