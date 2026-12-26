//! Frosted-glass window: asks Windows 11 for an acrylic backdrop (the desktop
//! behind the popup is blurred) and for rounded window corners, so the card
//! looks like liquid glass. All calls are optional: if Windows refuses, the
//! card falls back to a plain translucent panel.

use std::ffi::c_void;

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMWCP_ROUND: u32 = 2;
const DWMSBT_TRANSIENTWINDOW: u32 = 3; // acrylic
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

#[link(name = "user32")]
extern "system" {
    fn FindWindowW(class: *const u16, title: *const u16) -> *mut c_void;
}

type DwmSetWindowAttributeFn = unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn proc_address(module: *mut c_void, name: &str) -> *mut c_void {
    if module.is_null() {
        return std::ptr::null_mut();
    }
    let mut ansi = name.as_bytes().to_vec();
    ansi.push(0);
    GetProcAddress(module, ansi.as_ptr())
}

/// Blur what is behind the popup and round the window corners. Safe to call
/// again each time the popup opens.
pub fn apply() {
    unsafe {
        let title = wide("Buds Widget for Nothing");
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd.is_null() {
            return;
        }
        let dwmapi = LoadLibraryW(wide("dwmapi.dll").as_ptr());
        let set_attr = proc_address(dwmapi, "DwmSetWindowAttribute");
        if set_attr.is_null() {
            return;
        }
        let set_attr: DwmSetWindowAttributeFn = std::mem::transmute(set_attr);
        let set = |attribute: u32, value: u32| {
            set_attr(hwnd, attribute, &value as *const u32 as *mut c_void, 4);
        };
        set(DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW);
        set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
        set(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
    }
}
