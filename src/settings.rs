//! Remembers the paired earbuds address in `%APPDATA%\BudsWidgetForNothing\settings.txt`.

use std::fs;
use std::path::PathBuf;

fn app_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("BudsWidgetForNothing")
}

fn settings_file() -> PathBuf {
    app_dir().join("settings.txt")
}

pub fn load_address() -> Option<String> {
    let text = fs::read_to_string(settings_file()).ok()?;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("address=") {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_uppercase());
            }
        }
    }
    None
}

pub fn save_address(address: &str) -> std::io::Result<()> {
    let dir = app_dir();
    fs::create_dir_all(&dir)?;
    fs::write(settings_file(), format!("address={}\n", address.to_uppercase()))
}
