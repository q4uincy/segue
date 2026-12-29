//! The summon/dismiss shortcut, saved in `app_data_dir()/config.json`.
use crate::config::Config;
use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

#[derive(Default, Clone, Serialize)]
pub struct Status { shortcut: String, error: Option<String> }

#[derive(Default)]
pub struct Hotkey(Mutex<Status>);

fn register(app: &AppHandle, combo: &str) -> Result<(), String> {
    if combo.is_empty() {
        return Ok(());
    }
    // A bare key would be stolen from every other program.
    if !combo.contains('+') {
        return Err("Use a modifier, such as Alt+Shift+S".into());
    }
    app.global_shortcut()
        .on_shortcut(combo, |app, _, event| {
            if event.state() == ShortcutState::Pressed {
                crate::ui::toggle(app);
            }
        })
        .map_err(|e| format!("{combo} is unavailable: {e}"))
}

/// Called once at startup. A taken or invalid combo is reported, never fatal.
pub fn init(app: &AppHandle) {
    let config = Config::load();
    let error = register(app, &config.global_shortcut).err();
    if let Some(e) = &error {
        eprintln!("{e}");
    }
    *app.state::<Hotkey>().0.lock().unwrap() = Status { shortcut: config.global_shortcut, error };
}

#[tauri::command]
pub fn get_shortcut(state: tauri::State<'_, Hotkey>) -> Status {
    state.0.lock().unwrap().clone()
}

/// Registers the new combo first, so a conflict leaves the old one working.
#[tauri::command]
pub async fn set_shortcut(app: AppHandle, shortcut: String) -> Result<(), String> {
    let shortcut = shortcut.trim().to_string();
    let state = app.state::<Hotkey>();
    let old = state.0.lock().unwrap().clone();
    if old.shortcut == shortcut && old.error.is_none() {
        return Ok(());
    }
    register(&app, &shortcut)?;
    if old.error.is_none() && !old.shortcut.is_empty() {
        let _ = app.global_shortcut().unregister(old.shortcut.as_str());
    }
    *state.0.lock().unwrap() = Status { shortcut: shortcut.clone(), error: None };
    let mut config = Config::load();
    config.global_shortcut = shortcut;
    config.save().map_err(|e| e.to_string())
}
