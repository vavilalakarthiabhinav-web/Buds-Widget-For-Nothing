//! Nothing / CMF earbuds control protocol (Bluetooth SPP).
//!
//! Frame layout (all little-endian):
//!
//! `0x55 | control (0x60 0x01) | command (2) | payload length (1) | 0x00 | op id (1)`
//! `| payload ... | CRC-16/MODBUS (2)`
//!
//! Reads start with `0xC0..`, writes with `0xF0..`, unsolicited pushes with `0xE0..`.
//! A reply carries the request command with bit 15 cleared (`0xC007` -> `0x4007`).
//!
//! The table is from the community reverse engineering of the Nothing X app
//! (radiance-project/ear-web, FormalSnake/nothingctl, chukfinley/nada) and was
//! checked against a CMF Buds 2a (B185, firmware 1.0.1.6).

pub const SOF: u8 = 0x55;
pub const HEADER_LEN: usize = 8;

pub const CMD_READ_BATTERY: u16 = 0xC007;
pub const CMD_READ_ANC: u16 = 0xC01E;
pub const CMD_READ_FIRMWARE: u16 = 0xC042;
pub const CMD_SET_ANC: u16 = 0xF00F;

pub const PUSH_BATTERY: u16 = 0xE001;
pub const PUSH_ANC: u16 = 0xE003;

/// A reply carries the request command with bit 15 cleared.
pub const RESP_BATTERY: u16 = CMD_READ_BATTERY & 0x7FFF;
pub const RESP_ANC: u16 = CMD_READ_ANC & 0x7FFF;
pub const RESP_FIRMWARE: u16 = CMD_READ_FIRMWARE & 0x7FFF;
pub const ACK_SET_ANC: u16 = CMD_SET_ANC & 0x7FFF;

const BUD_LEFT: u8 = 0x02;
const BUD_RIGHT: u8 = 0x03;
const BUD_CASE: u8 = 0x04;
const BUD_SINGLE: u8 = 0x06;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Anc,
    Transparency,
    Off,
}

impl Mode {
    pub fn code(self) -> u8 {
        match self {
            Mode::Anc => 0x01,
            Mode::Transparency => 0x07,
            Mode::Off => 0x05,
        }
    }

    pub fn from_code(code: u8) -> Option<Mode> {
        match code {
            0x01..=0x04 => Some(Mode::Anc),
            0x05 => Some(Mode::Off),
            0x07 => Some(Mode::Transparency),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Anc => "ANC",
            Mode::Transparency => "Transparency",
            Mode::Off => "Off",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cell {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Battery {
    pub left: Option<Cell>,
    pub right: Option<Cell>,
    pub case: Option<Cell>,
}

/// CRC-16/MODBUS (poly 0xA001, init 0xFFFF).
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= byte as u16;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

pub fn build_frame(command: u16, payload: &[u8], op_id: u8) -> Vec<u8> {
    let mut frame = Vec::with_capacity(HEADER_LEN + payload.len() + 2);
    frame.push(SOF);
    frame.push(0x60);
    frame.push(0x01);
    frame.push((command & 0xFF) as u8);
    frame.push((command >> 8) as u8);
    frame.push(payload.len() as u8);
    frame.push(0x00);
    frame.push(op_id);
    frame.extend_from_slice(payload);
    let crc = crc16(&frame);
    frame.push((crc & 0xFF) as u8);
    frame.push((crc >> 8) as u8);
    frame
}

/// Collects bytes from the socket and returns complete `(command, payload)` frames.
#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, data: &[u8]) -> Vec<(u16, Vec<u8>)> {
        self.buf.extend_from_slice(data);
        let mut frames = Vec::new();
        loop {
            let Some(start) = self.buf.iter().position(|&b| b == SOF) else {
                self.buf.clear();
                return frames;
            };
            if start > 0 {
                self.buf.drain(..start);
            }
            if self.buf.len() < HEADER_LEN {
                return frames;
            }
            let payload_len = self.buf[5] as usize;
            let total = HEADER_LEN + payload_len + 2;
            if self.buf.len() < total {
                return frames;
            }
            let frame: Vec<u8> = self.buf.drain(..total).collect();
            // The last two bytes of a device frame are not CRC-16/MODBUS over the
            // header (measured on CMF Buds 2a), so they are not checked.
            let command = frame[3] as u16 | ((frame[4] as u16) << 8);
            frames.push((command, frame[HEADER_LEN..HEADER_LEN + payload_len].to_vec()));
        }
    }
}

pub fn parse_battery(payload: &[u8]) -> Battery {
    let mut result = Battery::default();
    let Some(&count) = payload.first() else {
        return result;
    };
    for i in 0..count as usize {
        let pos = 1 + 2 * i;
        if pos + 2 > payload.len() {
            break;
        }
        let dev_id = payload[pos];
        let raw = payload[pos + 1];
        let entry = Cell {
            percent: raw & 0x7F,
            charging: raw & 0x80 != 0,
        };
        match dev_id {
            BUD_LEFT => result.left = Some(entry),
            BUD_RIGHT => result.right = Some(entry),
            BUD_CASE => result.case = Some(entry),
            BUD_SINGLE => {
                if result.left.is_none() {
                    result.left = Some(entry);
                }
                if result.right.is_none() {
                    result.right = Some(entry);
                }
            }
            _ => {}
        }
    }
    result
}

/// Decode the ANC report (groups of `[group, value, 0]`) to a mode.
pub fn parse_mode(payload: &[u8]) -> Option<Mode> {
    if payload.is_empty() {
        return None;
    }
    if payload.len() >= 3 && payload.len() % 3 == 0 {
        for group in payload.chunks_exact(3) {
            if group[0] == 0x01 {
                return Mode::from_code(group[1]);
            }
        }
    }
    if payload.len() == 1 {
        Mode::from_code(payload[0])
    } else {
        None
    }
}

pub fn parse_firmware(payload: &[u8]) -> String {
    let text = payload.split(|&b| b == 0).next().unwrap_or(&[]);
    String::from_utf8_lossy(text).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_known_frame() {
        let frame = build_frame(CMD_READ_BATTERY, &[], 1);
        // CRC-16/MODBUS of the 8 header bytes is 0xDFAC, sent low byte first.
        assert_eq!(frame, vec![0x55, 0x60, 0x01, 0x07, 0xC0, 0x00, 0x00, 0x01, 0xAC, 0xDF]);
    }

    #[test]
    fn parses_real_battery_reply() {
        let bytes = [0x55, 0x60, 0x01, 0x07, 0x40, 0x05, 0x00, 0x01, 0x02, 0x02, 0x5a, 0x03, 0x5a, 0xfc, 0xa0];
        let mut reader = FrameReader::new();
        let frames = reader.feed(&bytes);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, RESP_BATTERY);
        let battery = parse_battery(&frames[0].1);
        assert_eq!(battery.left, Some(Cell { percent: 90, charging: false }));
        assert_eq!(battery.right, Some(Cell { percent: 90, charging: false }));
        assert_eq!(battery.case, None);
    }

    #[test]
    fn parses_real_anc_reply() {
        let payload = [0x02, 0x02, 0x01, 0x01, 0x07, 0x00];
        assert_eq!(parse_mode(&payload), Some(Mode::Transparency));
        assert_eq!(Mode::Anc.code(), 0x01);
        assert_eq!(Mode::Off.code(), 0x05);
    }

    #[test]
    fn splits_two_frames_in_one_read() {
        let mut bytes = build_frame(CMD_READ_BATTERY, &[], 1);
        bytes.extend_from_slice(&[0x00, 0x55, 0x60, 0x01, 0x0F, 0x70, 0x00, 0x00, 0x04, 0xFF, 0xFF, 0x00, 0x00]);
        let mut reader = FrameReader::new();
        let frames = reader.feed(&bytes);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].0, ACK_SET_ANC);
    }
}
