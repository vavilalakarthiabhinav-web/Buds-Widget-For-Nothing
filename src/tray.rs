//! Tray icon, its menu, and the events it sends to the UI thread.

use std::sync::mpsc::Sender;
use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::startup;

#[derive(Clone, Copy, Debug)]
pub enum UiEvent {
    /// Tray left click: open the flyout, or close it when it is already open.
    Toggle,
    /// Desktop shortcut / second launch: open the flyout.
    Open,
    ToggleStartup,
    Quit,
}

const ID_OPEN: &str = "open";
const ID_STARTUP: &str = "startup";
const ID_QUIT: &str = "quit";

pub struct Tray {
    icon: TrayIcon,
    pub startup: CheckMenuItem,
    _open: MenuItem,
    _quit: MenuItem,
    _menu: Menu,
}

impl Tray {
    pub fn set_tooltip(&self, text: &str) {
        let _ = self.icon.set_tooltip(Some(text));
    }

    pub fn set_startup_checked(&self, checked: bool) {
        self.startup.set_checked(checked);
    }
}

fn tray_icon() -> Option<Icon> {
    const PNG: &[u8] = include_bytes!("../assets/icon.png");
    let img = image::load_from_memory(PNG).ok()?;
    let img = img
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}

/// Create the tray icon and menu. Must run on the UI thread.
/// `wake` is called after every event so the UI can handle it.
pub fn create(ui_tx: Sender<UiEvent>, wake: impl Fn() + Send + Sync + 'static) -> Option<Tray> {
    let open = MenuItem::with_id(ID_OPEN, "Open Controls", true, None);
    let startup_item =
        CheckMenuItem::with_id(ID_STARTUP, "Start with Windows", true, startup::is_enabled(), None);
    let quit = MenuItem::with_id(ID_QUIT, "Quit", true, None);
    let sep = PredefinedMenuItem::separator();

    let menu = Menu::new();
    for item in [
        &open as &dyn tray_icon::menu::IsMenuItem,
        &sep,
        &startup_item,
        &sep,
        &quit,
    ] {
        let _ = menu.append(item);
    }

    let wake = Arc::new(wake);
    {
        let tx = ui_tx.clone();
        let wake = wake.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let ui_event = match event.id.0.as_str() {
                ID_OPEN => UiEvent::Open,
                ID_STARTUP => UiEvent::ToggleStartup,
                ID_QUIT => UiEvent::Quit,
                _ => return,
            };
            let _ = tx.send(ui_event);
            wake();
        })));
    }
    {
        let tx = ui_tx;
        let wake = wake.clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = tx.send(UiEvent::Toggle);
                wake();
            }
        }));
    }

    let mut builder = TrayIconBuilder::new()
        .with_tooltip("Buds Widget for Nothing")
        .with_menu(Box::new(menu.clone()))
        .with_menu_on_left_click(false);
    if let Some(icon) = tray_icon() {
        builder = builder.with_icon(icon);
    }
    match builder.build() {
        Ok(icon) => Some(Tray {
            icon,
            startup: startup_item,
            _open: open,
            _quit: quit,
            _menu: menu,
        }),
        Err(_) => None,
    }
}
