//! The summon/dismiss shortcut, saved in `app_data_dir()/config.json`.
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Config {
    /// Empty text disables the shortcut.
    shortcut: String,
}

impl Default for Config {
    fn default() -> Self {
        Self { shortcut: "Alt+Shift+S".into() }
    }
}

#[derive(Default, Clone, Serialize)]
pub struct Status { shortcut: String, error: Option<String> }

#[derive(Default)]
pub struct Hotkey(Mutex<Status>);

fn path(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_data_dir().ok()?.join("config.json"))
}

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
    let config: Config = path(app)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let error = register(app, &config.shortcut).err();
    if let Some(e) = &error {
        eprintln!("{e}");
    }
    // Write the file on first run so it can be found and edited.
    if let Some(p) = path(app).filter(|p| !p.exists()) {
        let _ = p.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(p, serde_json::to_vec_pretty(&config).unwrap_or_default());
    }
    *app.state::<Hotkey>().0.lock().unwrap() = Status { shortcut: config.shortcut, error };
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
    let file = path(&app).ok_or("no data folder")?;
    let bytes = serde_json::to_vec_pretty(&Config { shortcut }).map_err(|e| e.to_string())?;
    std::fs::write(file, bytes).map_err(|e| e.to_string())
}
