#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod glass;
mod protocol;
mod settings;
mod startup;
mod transport;
mod tray;
mod ui;
mod worker;

use std::ffi::c_void;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: *mut c_void, owner: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
}

/// True when this is the only copy of the widget that is running.
fn single_instance() -> bool {
    let name: Vec<u16> = "Local\\BudsWidgetForNothing\0".encode_utf16().collect();
    let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
    let err = unsafe { GetLastError() };
    // ERROR_ALREADY_EXISTS = 183. The handle is kept for the process lifetime.
    !handle.is_null() && err != 183
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--probe") {
        probe(&args);
        return;
    }

    let show_now = args.iter().any(|a| a == "--show");
    if let Some(pos) = args.iter().position(|a| a == "--address") {
        if let Some(address) = args.get(pos + 1) {
            let _ = settings::save_address(address);
        }
    }

    if !single_instance() {
        return;
    }

    if !cfg!(debug_assertions) {
        startup::enable_on_first_run();
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Buds Widget for Nothing")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top()
            .with_visible(false)
            .with_taskbar(false)
            .with_active(false)
            .with_minimize_button(false)
            .with_maximize_button(false)
            .with_inner_size([ui::WIN_W, ui::WIN_H])
            .with_position([400.0, 34.0]),
        centered: false,
        renderer: eframe::Renderer::Glow,
        multisampling: 0,
        ..Default::default()
    };

    let result = eframe::run_native(
        "Buds Widget for Nothing",
        options,
        Box::new(move |cc| Ok(Box::new(ui::BudsApp::new(cc, show_now)))),
    );
    if let Err(err) = result {
        let _ = std::fs::write(
            std::env::temp_dir().join("buds-widget-error.txt"),
            format!("{err}\n"),
        );
    }
}

/// Connect once, print every event, and exit. Useful to test the Bluetooth
/// link from a terminal: `buds-widget-for-nothing.exe --probe`.
/// Add `--set anc|transparency|off` to also send a noise mode command once
/// the earbuds are connected.
fn probe(args: &[String]) {
    let mode_to_set = args
        .iter()
        .position(|a| a == "--set")
        .and_then(|pos| args.get(pos + 1))
        .and_then(|name| match name.to_lowercase().as_str() {
            "anc" => Some(protocol::Mode::Anc),
            "transparency" => Some(protocol::Mode::Transparency),
            "off" => Some(protocol::Mode::Off),
            _ => None,
        });

    let out_path = std::env::temp_dir().join("buds-widget-probe.txt");
    let mut log = String::new();
    let record = |log: &mut String, line: String| {
        log.push_str(&line);
        log.push('\n');
        println!("{line}");
        let _ = std::fs::write(&out_path, &log);
    };

    let (events_tx, events_rx) = std::sync::mpsc::channel();
    let (commands_tx, commands_rx) = std::sync::mpsc::channel();
    let handle = worker::spawn(events_tx, commands_rx, settings::load_address(), || {});
    record(&mut log, "probing for 15 seconds...".to_string());

    let mut sent = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match events_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(event) => {
                record(&mut log, format!("{event:?}"));
                if !sent {
                    if let (worker::Event::Connected { .. }, Some(mode)) = (&event, mode_to_set) {
                        sent = true;
                        let _ = commands_tx.send(worker::Command::SetMode(mode));
                        record(&mut log, format!("sent SetMode({mode:?})"));
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    handle.stop();
    record(&mut log, "done".to_string());
}
