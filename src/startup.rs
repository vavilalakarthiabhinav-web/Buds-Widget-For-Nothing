//! Start with Windows: a value in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//! No admin rights are needed.

use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "BudsWidgetForNothing";

pub fn command_line() -> String {
    match std::env::current_exe() {
        Ok(exe) => format!("\"{}\"", exe.display()),
        Err(_) => "\"buds-widget-for-nothing.exe\"".to_string(),
    }
}

pub fn is_enabled() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|key| key.get_value::<String, _>(VALUE_NAME))
        .map(|value| !value.is_empty())
        .unwrap_or(false)
}

pub fn set_enabled(enabled: bool) -> std::io::Result<()> {
    let key = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?.0;
    if enabled {
        key.set_value(VALUE_NAME, &command_line())
    } else {
        match key.delete_value(VALUE_NAME) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }
}

fn marker_file() -> std::path::PathBuf {
    std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
        .join("BudsWidgetForNothing")
        .join("startup-chosen")
}

/// Remember that the user (or the first run) has made the startup choice, so
/// the widget never turns startup back on after the user turned it off.
pub fn mark_chosen() {
    let marker = marker_file();
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(marker, "chosen\n");
}

/// The widget is meant to run all the time, so add it to Windows startup once
/// if the user has never made a choice (no value and no "disabled" marker).
pub fn enable_on_first_run() {
    if is_enabled() || marker_file().exists() {
        return;
    }
    let _ = set_enabled(true);
    mark_chosen();
}
