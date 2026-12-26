//! Windows Bluetooth helpers: paired classic devices and the Nothing SPP link.
//!
//! Two Win32 APIs are called directly through FFI, so no extra runtime is needed:
//!
//! * `bthprops.cpl` `BluetoothFindFirstDevice()` lists paired devices and their
//!   connected flag. It is loaded at run time, so no extra import library is
//!   needed at link time.
//! * `ws2_32` `connect()` with a packed `SOCKADDR_BTH` that carries the Nothing SPP
//!   service UUID, so Windows finds the RFCOMM channel over SDP.

use std::ffi::c_void;
use std::sync::OnceLock;

pub const SPP_UUID: &str = "aeac4a03-dff5-498f-843a-34487cf133eb";

const AF_BTH: i32 = 32;
const SOCK_STREAM: i32 = 1;
const BTHPROTO_RFCOMM: i32 = 3;
const SOL_SOCKET: i32 = 0xFFFF;
const SO_RCVTIMEO: i32 = 0x1006;
const WSAETIMEDOUT: i32 = 10060;
const INVALID_SOCKET: usize = usize::MAX;

#[repr(C)]
#[derive(Clone, Debug)]
pub struct BtDevice {
    pub name: String,
    pub address: String,
    pub connected: bool,
}

// --------------------------------------------------------------------------- //
// Paired device list (bthprops.cpl)
// --------------------------------------------------------------------------- //

#[repr(C)]
struct SystemTime {
    _fields: [u16; 8],
}

#[repr(C)]
struct BtDeviceInfo {
    dw_size: u32,
    address: u64,
    _class_of_device: u32,
    f_connected: i32,
    _f_remembered: i32,
    _f_authenticated: i32,
    _last_seen: SystemTime,
    _last_used: SystemTime,
    name: [u16; 248],
}

#[repr(C)]
struct BtSearchParams {
    dw_size: u32,
    return_authenticated: i32,
    return_remembered: i32,
    return_unknown: i32,
    return_connected: i32,
    issue_inquiry: i32,
    timeout_multiplier: u8,
    radio: *mut c_void,
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

type FindFirstFn = unsafe extern "system" fn(*const BtSearchParams, *mut BtDeviceInfo) -> *mut c_void;
type FindNextFn = unsafe extern "system" fn(*mut c_void, *mut BtDeviceInfo) -> i32;
type FindCloseFn = unsafe extern "system" fn(*mut c_void) -> i32;

struct BthApi {
    find_first: FindFirstFn,
    find_next: FindNextFn,
    find_close: FindCloseFn,
}

fn bth_api() -> Option<&'static BthApi> {
    static API: OnceLock<Option<BthApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let module_name: Vec<u16> = "bthprops.cpl\0".encode_utf16().collect();
        let module = LoadLibraryW(module_name.as_ptr());
        if module.is_null() {
            return None;
        }
        let first = GetProcAddress(module, b"BluetoothFindFirstDevice\0".as_ptr());
        let next = GetProcAddress(module, b"BluetoothFindNextDevice\0".as_ptr());
        let close = GetProcAddress(module, b"BluetoothFindDeviceClose\0".as_ptr());
        if first.is_null() || next.is_null() || close.is_null() {
            return None;
        }
        Some(BthApi {
            find_first: std::mem::transmute::<*mut c_void, FindFirstFn>(first),
            find_next: std::mem::transmute::<*mut c_void, FindNextFn>(next),
            find_close: std::mem::transmute::<*mut c_void, FindCloseFn>(close),
        })
    })
    .as_ref()
}

fn format_addr(value: u64) -> String {
    (0..6)
        .rev()
        .map(|i| format!("{:02X}", (value >> (i * 8)) & 0xFF))
        .collect::<Vec<_>>()
        .join(":")
}

fn wide_to_string(wide: &[u16]) -> String {
    let len = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..len])
}

/// Return all remembered / connected classic Bluetooth devices.
pub fn list_devices() -> Vec<BtDevice> {
    let mut params = BtSearchParams {
        dw_size: std::mem::size_of::<BtSearchParams>() as u32,
        return_authenticated: 1,
        return_remembered: 1,
        return_unknown: 0,
        return_connected: 1,
        issue_inquiry: 0,
        timeout_multiplier: 0,
        radio: std::ptr::null_mut(),
    };
    let mut info: BtDeviceInfo = unsafe { std::mem::zeroed() };
    info.dw_size = std::mem::size_of::<BtDeviceInfo>() as u32;
    params.dw_size = std::mem::size_of::<BtSearchParams>() as u32;

    let mut devices = Vec::new();
    let Some(api) = bth_api() else {
        return devices;
    };
    unsafe {
        let handle = (api.find_first)(&params, &mut info);
        if handle.is_null() {
            return devices;
        }
        let mut seen = std::collections::HashSet::new();
        loop {
            let address = format_addr(info.address);
            let name = wide_to_string(&info.name);
            if seen.insert((address.clone(), name.clone())) {
                devices.push(BtDevice {
                    name,
                    address,
                    connected: info.f_connected != 0,
                });
            }
            if (api.find_next)(handle, &mut info) == 0 {
                break;
            }
        }
        (api.find_close)(handle);
    }
    devices
}

// --------------------------------------------------------------------------- //
// RFCOMM link to the Nothing SPP service (ws2_32)
// --------------------------------------------------------------------------- //

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

impl Guid {
    fn parse(text: &str) -> Result<Guid, String> {
        let hex: String = text.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        if hex.len() != 32 {
            return Err(format!("bad GUID: {text}"));
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0);
        let mut data4 = [0u8; 8];
        for (i, slot) in data4.iter_mut().enumerate() {
            *slot = byte(8 + i);
        }
        Ok(Guid {
            data1: u32::from_be_bytes([byte(0), byte(1), byte(2), byte(3)]),
            data2: u16::from_be_bytes([byte(4), byte(5)]),
            data3: u16::from_be_bytes([byte(6), byte(7)]),
            data4,
        })
    }
}

/// `SOCKADDR_BTH` is packed (30 bytes), as in `ws2bth.h`.
#[repr(C, packed)]
struct SockaddrBth {
    address_family: u16,
    bt_addr: u64,
    service_class_id: Guid,
    port: u32,
}

#[link(name = "ws2_32")]
extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn socket(af: i32, kind: i32, protocol: i32) -> usize;
    fn connect(s: usize, name: *const u8, namelen: i32) -> i32;
    fn send(s: usize, buf: *const u8, len: i32, flags: i32) -> i32;
    fn recv(s: usize, buf: *mut u8, len: i32, flags: i32) -> i32;
    fn closesocket(s: usize) -> i32;
    fn setsockopt(s: usize, level: i32, name: i32, value: *const u8, len: i32) -> i32;
    fn WSAGetLastError() -> i32;
}

fn wsa_init() -> Result<(), String> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        let mut data = [0u8; 512];
        let rc = unsafe { WSAStartup(0x0202, data.as_mut_ptr()) };
        if rc != 0 {
            Err(format!("WSAStartup failed ({rc})"))
        } else {
            Ok(())
        }
    })
    .clone()
}

/// One open RFCOMM link to the earbuds control service.
pub struct BtLink {
    sock: usize,
}

// The socket is only used from the worker thread, one call at a time.
unsafe impl Send for BtLink {}

impl BtLink {
    /// Open the Nothing SPP channel to the device with this MAC address.
    /// The connect call is blocking (Windows resolves the channel over SDP).
    pub fn connect(address: &str, timeout_ms: u32) -> Result<BtLink, String> {
        wsa_init()?;
        let clean = address.replace(':', "").replace('-', "");
        let bt_addr = u64::from_str_radix(&clean, 16)
            .map_err(|_| format!("bad Bluetooth address: {address}"))?;
        let guid = Guid::parse(SPP_UUID)?;

        let sock = unsafe { socket(AF_BTH, SOCK_STREAM, BTHPROTO_RFCOMM) };
        if sock == INVALID_SOCKET || sock == 0 {
            return Err(format!("socket() failed (WSA error {})", unsafe { WSAGetLastError() }));
        }

        let addr = SockaddrBth {
            address_family: AF_BTH as u16,
            bt_addr,
            service_class_id: guid,
            port: 0,
        };
        let rc = unsafe {
            connect(
                sock,
                &addr as *const SockaddrBth as *const u8,
                std::mem::size_of::<SockaddrBth>() as i32,
            )
        };
        if rc != 0 {
            let code = unsafe { WSAGetLastError() };
            unsafe { closesocket(sock) };
            return Err(format!("Bluetooth connect failed (WSA error {code})"));
        }

        let timeout = timeout_ms;
        unsafe {
            setsockopt(
                sock,
                SOL_SOCKET,
                SO_RCVTIMEO,
                &timeout as *const u32 as *const u8,
                std::mem::size_of::<u32>() as i32,
            );
        }
        Ok(BtLink { sock })
    }

    pub fn send_all(&mut self, data: &[u8]) -> Result<(), String> {
        let mut sent = 0;
        while sent < data.len() {
            let n = unsafe {
                send(
                    self.sock,
                    data[sent..].as_ptr(),
                    (data.len() - sent) as i32,
                    0,
                )
            };
            if n <= 0 {
                return Err(format!("send failed (WSA error {})", unsafe { WSAGetLastError() }));
            }
            sent += n as usize;
        }
        Ok(())
    }

    /// Receive some bytes. `Ok(None)` means the read timed out.
    pub fn recv(&mut self, buf: &mut [u8]) -> Result<Option<usize>, String> {
        let n = unsafe { recv(self.sock, buf.as_mut_ptr(), buf.len() as i32, 0) };
        if n > 0 {
            return Ok(Some(n as usize));
        }
        if n == 0 {
            return Err("connection closed".to_string());
        }
        let code = unsafe { WSAGetLastError() };
        if code == WSAETIMEDOUT {
            Ok(None)
        } else {
            Err(format!("recv failed (WSA error {code})"))
        }
    }
}

impl Drop for BtLink {
    fn drop(&mut self) {
        if self.sock != 0 && self.sock != INVALID_SOCKET {
            unsafe { closesocket(self.sock) };
        }
    }
}
