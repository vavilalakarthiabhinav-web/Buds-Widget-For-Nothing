//! Bluetooth worker thread: owns the link to the earbuds and reports to the UI.
//!
//! It also acts as the connection watcher: while the buds are disconnected it
//! checks the paired device list every 1.5 s (and the link itself is the real
//! "connected" signal). A `Connected` event is sent only when a link to the
//! buds opens, so the UI can pop the flyout on the disconnected -> connected
//! transition only.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::protocol::{self, AncLevel, Battery, FrameReader, Mode};
use crate::settings;
use crate::transport::{self, BtDevice, BtLink};

const POLL_BATTERY_EVERY: Duration = Duration::from_secs(20);
const RETRY_LINK_AFTER: Duration = Duration::from_secs(8);
/// Fallback check while disconnected. Windows has no simple "buds connected"
/// event for classic Bluetooth, so the paired device list is polled quickly.
const DISCONNECTED_CHECK_EVERY: Duration = Duration::from_millis(1500);
const NOTHING_PREFIXES: [&str; 3] = ["cmf ", "nothing ", "ear ("];

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum Event {
    Device { name: String, address: String },
    Connected { name: String },
    Disconnected { name: String },
    Battery(Battery),
    Mode(Mode),
    AncLevel(AncLevel),
    Bass { enabled: bool, level: u8 },
    Eq(u8),
    LowLag(bool),
    InEar(bool),
    Dual(bool),
    Firmware(String),
    LinkError { name: String, message: String },
    NoDevice,
    BluetoothError(String),
    DeviceList(Vec<DeviceChoice>),
}

#[derive(Clone, Debug)]
pub struct DeviceChoice {
    pub name: String,
    pub address: String,
    pub connected: bool,
}

#[derive(Clone, Debug)]
pub enum Command {
    SetMode(Mode),
    SetAncLevel(AncLevel),
    SetBass { enabled: bool, level: u8 },
    SetEq(u8),
    SetLowLag(bool),
    /// Hook for Nothing Ear models (in-ear detection toggle). CMF Buds 2a does
    /// not document this feature, so the flyout shows Dual Connection instead.
    #[allow(dead_code)]
    SetInEar(bool),
    SetDual(bool),
    Refresh,
    ListDevices,
    UseDevice(String),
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

fn is_nothing_device(dev: &BtDevice) -> bool {
    let lower = dev.name.to_lowercase();
    NOTHING_PREFIXES.iter().any(|p| lower.starts_with(p))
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
                device_name: None,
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
    device_name: Option<String>,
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
            std::thread::sleep(
                Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }

    fn cmf(&self) -> bool {
        protocol::is_cmf(self.device_name.as_deref().unwrap_or(""))
    }

    fn emit_device_list(&self) {
        let list = transport::list_devices();
        let mut choices: Vec<DeviceChoice> = list
            .iter()
            .filter(|d| is_nothing_device(d) || self.saved_address.as_deref() == Some(d.address.as_str()))
            .map(|d| DeviceChoice {
                name: d.name.clone(),
                address: d.address.clone(),
                connected: d.connected,
            })
            .collect();
        choices.sort_by(|a, b| {
            let a_saved = self.saved_address.as_deref() == Some(a.address.as_str());
            let b_saved = self.saved_address.as_deref() == Some(b.address.as_str());
            b_saved.cmp(&a_saved).then_with(|| a.name.cmp(&b.name))
        });
        choices.dedup_by(|a, b| a.address == b.address);
        self.emit(Event::DeviceList(choices));
    }

    fn run(&mut self) {
        let mut retry_after = Instant::now();
        let mut last_notice = String::new();

        while !self.stop.load(Ordering::SeqCst) {
            // Device list requests work at any time (settings panel).
            while let Ok(command) = self.commands.try_recv() {
                match command {
                    Command::ListDevices => self.emit_device_list(),
                    other => self.handle_offline_command(other),
                }
            }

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
                self.device_name = Some(dev.name.clone());
                let _ = settings::save_address(&dev.address);
                self.emit(Event::Device {
                    name: dev.name.clone(),
                    address: dev.address.clone(),
                });
            } else {
                self.device_name = Some(dev.name.clone());
            }

            if !dev.connected {
                if last_notice != "disconnected" {
                    self.emit(Event::Disconnected {
                        name: dev.name.clone(),
                    });
                    last_notice = "disconnected".into();
                }
                self.sleeping(DISCONNECTED_CHECK_EVERY);
                continue;
            }

            if Instant::now() < retry_after {
                self.sleeping(Duration::from_millis(500));
                continue;
            }

            let link = match BtLink::connect(&dev.address, 250) {
                Ok(link) => link,
                Err(message) => {
                    self.emit(Event::LinkError {
                        name: dev.name.clone(),
                        message,
                    });
                    retry_after = Instant::now() + RETRY_LINK_AFTER;
                    self.sleeping(Duration::from_secs(1));
                    continue;
                }
            };

            self.emit(Event::Connected {
                name: dev.name.clone(),
            });
            self.session(link);
            self.emit(Event::Disconnected {
                name: dev.name.clone(),
            });
            last_notice = "disconnected".into();
            self.sleeping(Duration::from_millis(500));
        }
    }

    /// Commands that arrive while no session is open.
    fn handle_offline_command(&mut self, command: Command) {
        match command {
            Command::UseDevice(address) => {
                self.saved_address = Some(address.to_uppercase());
                let _ = settings::save_address(&address);
            }
            Command::ListDevices => self.emit_device_list(),
            _ => {}
        }
    }

    fn session(&mut self, mut link: BtLink) {
        let mut reader = FrameReader::new();
        let mut op: u8 = 0;
        let mut buf = [0u8; 512];
        let cmf = self.cmf();

        macro_rules! send {
            ($command:expr, $payload:expr) => {{
                op = if op >= 250 { 1 } else { op + 1 };
                if link
                    .send_all(&protocol::build_frame($command, $payload, op))
                    .is_err()
                {
                    return;
                }
            }};
        }

        send!(protocol::CMD_READ_FIRMWARE, &[]);
        send!(protocol::CMD_READ_BATTERY, &[]);
        send!(protocol::CMD_READ_ANC, &[]);
        send!(protocol::CMD_READ_BASS, &[]);
        if cmf {
            send!(protocol::CMD_READ_EQ_CMF, &[]);
        } else {
            send!(protocol::CMD_READ_EQ, &[]);
        }
        send!(protocol::CMD_READ_LOW_LAG, &[]);
        send!(protocol::CMD_READ_DUAL, &[]);
        // In-ear detection is documented for Nothing Ear models only.
        if !cmf {
            send!(protocol::CMD_READ_IN_EAR, &[]);
        }

        let mut last_poll = Instant::now();
        while !self.stop.load(Ordering::SeqCst) {
            let mut switch_device = false;
            while let Ok(command) = self.commands.try_recv() {
                match command {
                    Command::SetMode(mode) => {
                        send!(protocol::CMD_SET_ANC, &[0x01, mode.code(), 0x00]);
                    }
                    Command::SetAncLevel(level) => {
                        send!(protocol::CMD_SET_ANC, &[0x01, level.code(), 0x00]);
                    }
                    Command::SetBass { enabled, level } => {
                        send!(
                            protocol::CMD_SET_BASS,
                            &protocol::set_bass_payload(enabled, level)
                        );
                    }
                    Command::SetEq(code) => {
                        if cmf {
                            send!(protocol::CMD_SET_EQ_CMF, &[code, 0x00]);
                        } else {
                            send!(protocol::CMD_SET_EQ, &[code, 0x00]);
                        }
                    }
                    Command::SetLowLag(on) => {
                        send!(
                            protocol::CMD_SET_LOW_LAG,
                            &protocol::set_low_lag_payload(on)
                        );
                    }
                    Command::SetInEar(on) => {
                        send!(protocol::CMD_SET_IN_EAR, &[0x01, 0x01, on as u8]);
                    }
                    Command::SetDual(on) => {
                        send!(protocol::CMD_SET_DUAL, &[on as u8]);
                    }
                    Command::Refresh => {
                        send!(protocol::CMD_READ_BATTERY, &[]);
                        send!(protocol::CMD_READ_ANC, &[]);
                        send!(protocol::CMD_READ_BASS, &[]);
                        if cmf {
                            send!(protocol::CMD_READ_EQ_CMF, &[]);
                        } else {
                            send!(protocol::CMD_READ_EQ, &[]);
                        }
                        send!(protocol::CMD_READ_LOW_LAG, &[]);
                        send!(protocol::CMD_READ_DUAL, &[]);
                        if !cmf {
                            send!(protocol::CMD_READ_IN_EAR, &[]);
                        }
                    }
                    Command::ListDevices => self.emit_device_list(),
                    Command::UseDevice(address) => {
                        self.saved_address = Some(address.to_uppercase());
                        let _ = settings::save_address(&address);
                        switch_device = true;
                    }
                }
            }
            if switch_device {
                return;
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
                                if let Some(level) = protocol::parse_anc_level(&payload) {
                                    self.emit(Event::AncLevel(level));
                                }
                            }
                            protocol::RESP_FIRMWARE => {
                                self.emit(Event::Firmware(protocol::parse_firmware(&payload)));
                            }
                            protocol::RESP_BASS => {
                                if let Some((enabled, level)) = protocol::parse_bass(&payload) {
                                    self.emit(Event::Bass { enabled, level });
                                }
                            }
                            protocol::RESP_EQ | protocol::RESP_EQ_CMF => {
                                if let Some(&code) = payload.first() {
                                    self.emit(Event::Eq(code));
                                }
                            }
                            protocol::RESP_LOW_LAG => {
                                if let Some(on) = protocol::parse_flag(&payload) {
                                    self.emit(Event::LowLag(on));
                                }
                            }
                            protocol::RESP_DUAL => {
                                if let Some(on) = protocol::parse_flag(&payload) {
                                    self.emit(Event::Dual(on));
                                }
                            }
                            protocol::RESP_IN_EAR => {
                                if let Some(on) = protocol::parse_in_ear(&payload) {
                                    self.emit(Event::InEar(on));
                                }
                            }
                            // Confirm a write by reading the value back.
                            protocol::ACK_SET_ANC => send!(protocol::CMD_READ_ANC, &[]),
                            protocol::ACK_SET_BASS => send!(protocol::CMD_READ_BASS, &[]),
                            protocol::ACK_SET_EQ => send!(protocol::CMD_READ_EQ, &[]),
                            protocol::ACK_SET_EQ_CMF => send!(protocol::CMD_READ_EQ_CMF, &[]),
                            protocol::ACK_SET_LOW_LAG => send!(protocol::CMD_READ_LOW_LAG, &[]),
                            protocol::ACK_SET_DUAL => send!(protocol::CMD_READ_DUAL, &[]),
                            protocol::ACK_SET_IN_EAR => send!(protocol::CMD_READ_IN_EAR, &[]),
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
