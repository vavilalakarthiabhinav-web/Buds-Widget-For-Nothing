//! Bluetooth worker thread: owns the link to the earbuds and reports to the UI.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::protocol::{self, Battery, FrameReader, Mode};
use crate::settings;
use crate::transport::{self, BtDevice, BtLink};

const POLL_BATTERY_EVERY: Duration = Duration::from_secs(20);
const RETRY_LINK_AFTER: Duration = Duration::from_secs(8);
const NOTHING_PREFIXES: [&str; 3] = ["cmf ", "nothing ", "ear ("];

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum Event {
    Device { name: String, address: String },
    Connected { name: String },
    Disconnected { name: String },
    Battery(Battery),
    Mode(Mode),
    Firmware(String),
    LinkError { name: String, message: String },
    NoDevice,
    BluetoothError(String),
}

#[derive(Clone, Copy, Debug)]
pub enum Command {
    SetMode(Mode),
    Refresh,
}

/// Pick the paired Nothing / CMF earbuds (saved address first, then by name).
pub fn pick_device(devices: &[BtDevice], saved_address: Option<&str>) -> Option<BtDevice> {
    if let Some(saved) = saved_address {
        if let Some(dev) = devices.iter().find(|d| d.address == saved) {
            return Some(dev.clone());
        }
    }
    devices
        .iter()
        .find(|d| {
            let lower = d.name.to_lowercase();
            NOTHING_PREFIXES.iter().any(|p| lower.starts_with(p))
        })
        .cloned()
}

pub struct WorkerHandle {
    stop: Arc<AtomicBool>,
}

impl WorkerHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Start the Bluetooth thread. `wake` is called after every event so the UI can
/// repaint even when its window is hidden.
pub fn spawn(
    events: Sender<Event>,
    commands: Receiver<Command>,
    saved_address: Option<String>,
    wake: impl Fn() + Send + Sync + 'static,
) -> WorkerHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    std::thread::Builder::new()
        .name("buds-worker".into())
        .spawn(move || {
            Worker {
                events,
                commands,
                saved_address,
                stop: stop_thread,
                wake: Box::new(wake),
            }
            .run()
        })
        .expect("failed to start the Bluetooth thread");
    WorkerHandle { stop }
}

struct Worker {
    events: Sender<Event>,
    commands: Receiver<Command>,
    saved_address: Option<String>,
    stop: Arc<AtomicBool>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Worker {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
        (self.wake)();
    }

    fn sleeping(&self, duration: Duration) {
        let deadline = Instant::now() + duration;
        while !self.stop.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())));
        }
    }

    fn run(&mut self) {
        let mut retry_after = Instant::now();
        let mut last_notice = String::new();

        while !self.stop.load(Ordering::SeqCst) {
            let devices = match std::panic::catch_unwind(transport::list_devices) {
                Ok(list) => list,
                Err(_) => {
                    self.emit(Event::BluetoothError("Bluetooth device list failed".into()));
                    self.sleeping(Duration::from_secs(3));
                    continue;
                }
            };

            let Some(dev) = pick_device(&devices, self.saved_address.as_deref()) else {
                if last_notice != "no_device" {
                    self.emit(Event::NoDevice);
                    last_notice = "no_device".into();
                }
                self.sleeping(Duration::from_secs(2));
                continue;
            };

            if self.saved_address.as_deref() != Some(dev.address.as_str()) {
                self.saved_address = Some(dev.address.clone());
                let _ = settings::save_address(&dev.address);
                self.emit(Event::Device { name: dev.name.clone(), address: dev.address.clone() });
            }

            if !dev.connected {
                if last_notice != "disconnected" {
                    self.emit(Event::Disconnected { name: dev.name.clone() });
                    last_notice = "disconnected".into();
                }
                self.sleeping(Duration::from_millis(1500));
                continue;
            }

            if Instant::now() < retry_after {
                self.sleeping(Duration::from_millis(500));
                continue;
            }

            let link = match BtLink::connect(&dev.address, 250) {
                Ok(link) => link,
                Err(message) => {
                    self.emit(Event::LinkError { name: dev.name.clone(), message });
                    retry_after = Instant::now() + RETRY_LINK_AFTER;
                    self.sleeping(Duration::from_secs(1));
                    continue;
                }
            };

            self.emit(Event::Connected { name: dev.name.clone() });
            self.session(link);
            self.emit(Event::Disconnected { name: dev.name.clone() });
            last_notice = "disconnected".into();
            self.sleeping(Duration::from_millis(500));
        }
    }

    fn session(&mut self, mut link: BtLink) {
        let mut reader = FrameReader::new();
        let mut op: u8 = 0;
        let mut buf = [0u8; 512];

        macro_rules! send {
            ($command:expr, $payload:expr) => {{
                op = if op >= 250 { 1 } else { op + 1 };
                if link.send_all(&protocol::build_frame($command, $payload, op)).is_err() {
                    return;
                }
            }};
        }

        send!(protocol::CMD_READ_BATTERY, &[]);
        send!(protocol::CMD_READ_ANC, &[]);
        send!(protocol::CMD_READ_FIRMWARE, &[]);

        let mut last_poll = Instant::now();
        while !self.stop.load(Ordering::SeqCst) {
            while let Ok(command) = self.commands.try_recv() {
                match command {
                    Command::SetMode(mode) => {
                        send!(protocol::CMD_SET_ANC, &[0x01, mode.code(), 0x00]);
                    }
                    Command::Refresh => {
                        send!(protocol::CMD_READ_BATTERY, &[]);
                        send!(protocol::CMD_READ_ANC, &[]);
                    }
                }
            }

            match link.recv(&mut buf) {
                Ok(Some(n)) => {
                    for (command, payload) in reader.feed(&buf[..n]) {
                        match command {
                            protocol::RESP_BATTERY | protocol::PUSH_BATTERY => {
                                self.emit(Event::Battery(protocol::parse_battery(&payload)));
                            }
                            protocol::RESP_ANC | protocol::PUSH_ANC => {
                                if let Some(mode) = protocol::parse_mode(&payload) {
                                    self.emit(Event::Mode(mode));
                                }
                            }
                            protocol::RESP_FIRMWARE => {
                                self.emit(Event::Firmware(protocol::parse_firmware(&payload)));
                            }
                            protocol::ACK_SET_ANC => {
                                // Confirm the new mode by reading it back.
                                send!(protocol::CMD_READ_ANC, &[]);
                            }
                            _ => {}
                        }
                    }
                }
                Ok(None) => {}
                Err(_) => return,
            }

            if last_poll.elapsed() >= POLL_BATTERY_EVERY {
                last_poll = Instant::now();
                send!(protocol::CMD_READ_BATTERY, &[]);
                send!(protocol::CMD_READ_ANC, &[]);
            }
        }
    }
}
