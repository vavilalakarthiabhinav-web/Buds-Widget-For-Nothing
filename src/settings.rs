//! Remembers the paired earbuds address and the UI accent in
//! `%APPDATA%\BudsWidgetForNothing\settings.txt` (simple `key=value` lines).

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

fn read_all() -> Vec<(String, String)> {
    let Ok(text) = fs::read_to_string(settings_file()) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            Some((key.trim().to_string(), value.trim().to_string()))
        })
        .collect()
}

fn write_all(entries: &[(String, String)]) -> std::io::Result<()> {
    let dir = app_dir();
    fs::create_dir_all(&dir)?;
    let mut text = String::new();
    for (key, value) in entries {
        text.push_str(&format!("{key}={value}\n"));
    }
    fs::write(settings_file(), text)
}

fn set_value(key: &str, value: &str) -> std::io::Result<()> {
    let mut entries = read_all();
    if let Some(entry) = entries.iter_mut().find(|(k, _)| k == key) {
        entry.1 = value.to_string();
    } else {
        entries.push((key.to_string(), value.to_string()));
    }
    write_all(&entries)
}

fn get_value(key: &str) -> Option<String> {
    read_all()
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, value)| value)
        .filter(|value| !value.is_empty())
}

pub fn load_address() -> Option<String> {
    get_value("address").map(|value| value.to_uppercase())
}

pub fn save_address(address: &str) -> std::io::Result<()> {
    set_value("address", &address.to_uppercase())
}

/// `true` = CMF Signature Orange accent, `false` = Nothing Red (default).
pub fn load_accent_orange() -> bool {
    get_value("accent").map(|value| value == "orange").unwrap_or(false)
}

pub fn save_accent_orange(orange: bool) -> std::io::Result<()> {
    set_value("accent", if orange { "orange" } else { "red" })
}
