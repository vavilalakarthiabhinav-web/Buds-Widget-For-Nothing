//! Small Win32 helpers: the primary work area (to anchor the flyout above the
//! taskbar), global mouse state (click outside to close) and the single
//! instance hand-off (a second launch wakes the running flyout).

use std::ffi::c_void;
use std::time::Duration;

const SPI_GETWORKAREA: u32 = 0x0030;
const VK_LBUTTON: i32 = 0x01;
const ERROR_ALREADY_EXISTS: u32 = 183;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const SYNCHRONIZE: u32 = 0x0010_0000;
const WAIT_OBJECT_0: u32 = 0;

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
extern "system" {
    fn SystemParametersInfoW(action: u32, param: u32, data: *mut c_void, win_ini: u32) -> i32;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn FindWindowW(class: *const u16, title: *const u16) -> *mut c_void;
    fn SetWindowPos(hwnd: *mut c_void, after: *mut c_void, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn SetEvent(event: *mut c_void) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: *mut c_void, owner: i32, name: *const u16) -> *mut c_void;
    fn CreateEventW(attrs: *mut c_void, manual_reset: i32, initial: i32, name: *const u16) -> *mut c_void;
    fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
    fn GetLastError() -> u32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Primary screen work area in physical pixels: `(left, top, right, bottom)`.
/// This is the desktop without the taskbar, so the flyout can sit above it.
pub fn work_area() -> (i32, i32, i32, i32) {
    let mut rect = Rect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut rect as *mut Rect as *mut c_void,
            0,
        );
    }
    (rect.left, rect.top, rect.right, rect.bottom)
}

/// True while the physical left mouse button is held down.
pub fn left_button_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) != 0 }
}

/// Mouse cursor position in physical screen pixels.
pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut point = Point { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut point) };
    (ok != 0).then_some((point.x, point.y))
}

fn flyout_hwnd() -> *mut c_void {
    let title = wide("Buds Widget for Nothing");
    unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) }
}

/// Move, resize and show the flyout window (logical points, converted with
/// `ppp`). Uses Win32 directly: a hidden window may not get repaint events, so
/// `ViewportCommand`s alone are not always applied. Never activates the window.
/// Returns false when the window handle is not ready yet.
pub fn place_flyout(x: f32, y: f32, w: f32, h: f32, ppp: f32) -> bool {
    let hwnd = flyout_hwnd();
    if hwnd.is_null() {
        return false;
    }
    const HWND_TOPMOST: isize = -1;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const SWP_NOACTIVATE: u32 = 0x0010;
    unsafe {
        // SetWindowPos with SWP_SHOWWINDOW is not always enough to reveal a
        // window that was created hidden, so show it explicitly first.
        ShowWindow(hwnd, 4); // SW_SHOWNOACTIVATE
        SetWindowPos(
            hwnd,
            HWND_TOPMOST as *mut c_void,
            (x * ppp).round() as i32,
            (y * ppp).round() as i32,
            (w * ppp).round() as i32,
            (h * ppp).round() as i32,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
    }
    true
}

/// True when the flyout window is on screen.
pub fn flyout_is_visible() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    }
    let hwnd = flyout_hwnd();
    !hwnd.is_null() && unsafe { IsWindowVisible(hwnd) != 0 }
}

/// Hide the flyout window.
pub fn hide_flyout() {
    let hwnd = flyout_hwnd();
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, 0); // SW_HIDE
        }
    }
}

/// Claim the single running copy.
///
/// * First copy: returns `Some(event)`; call [`spawn_show_waiter`] with it so a
///   second launch can pop the flyout open.
/// * Another copy is already running: asks it to show the flyout and returns
///   `None`. The new process should exit.
pub fn claim_single_instance() -> Option<*mut c_void> {
    unsafe {
        let mutex_name = wide("Local\\BudsWidgetForNothing");
        let handle = CreateMutexW(std::ptr::null_mut(), 0, mutex_name.as_ptr());
        if !handle.is_null() && GetLastError() != ERROR_ALREADY_EXISTS {
            let event_name = wide("Local\\BudsWidgetForNothingShow");
            return Some(CreateEventW(std::ptr::null_mut(), 0, 0, event_name.as_ptr()));
        }
        // Another copy holds the mutex: signal it. It may still be starting, so retry.
        for _ in 0..40 {
            let event_name = wide("Local\\BudsWidgetForNothingShow");
            let event = OpenEventW(EVENT_MODIFY_STATE | SYNCHRONIZE, 0, event_name.as_ptr());
            if !event.is_null() {
                SetEvent(event);
                return None;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        None
    }
}

/// Wait for the "show" signal from a second launch (for example, the Desktop
/// shortcut clicked while the widget already runs in the tray).
pub fn spawn_show_waiter(event: *mut c_void, on_show: impl Fn() + Send + 'static) {
    if event.is_null() {
        return;
    }
    let event = event as usize;
    let _ = std::thread::Builder::new()
        .name("show-signal".into())
        .spawn(move || loop {
            let rc = unsafe { WaitForSingleObject(event as *mut c_void, u32::MAX) };
            if rc != WAIT_OBJECT_0 {
                break;
            }
            on_show();
        });
}

