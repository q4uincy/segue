//! First-run screen. Runs before the core exists, then restarts into the normal tray app.
use crate::{config::Config, index::Index, spotify};
use anyhow::Result;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::runtime::Handle;

struct Ctx { dir: PathBuf, runtime: Handle }

#[tauri::command]
fn setup_needed(ctx: State<'_, Ctx>) -> serde_json::Value {
    let config = Config::load();
    serde_json::json!({ "connected": ctx.dir.join("credentials.json").exists(), "model": config.ollama_model,
        "builtin": config.use_builtin_client_id, "clientId": config.spotify_client_id })
}

#[tauri::command]
async fn connect_spotify(app: AppHandle, builtin: bool, client_id: String) -> Result<(), String> {
    let mut config = Config::load();
    let id = client_id.trim();
    if !builtin && (id.len() != 32 || !id.chars().all(|c| c.is_ascii_hexdigit())) {
        return Err("A Client ID is 32 letters and numbers".into());
    }
    let changed = config.use_builtin_client_id != builtin || config.client_id().as_deref() != (!builtin).then_some(id);
    config.use_builtin_client_id = builtin;
    config.spotify_client_id = Some(id.to_string()).filter(|s| !s.is_empty());
    config.save().map_err(|e| e.to_string())?;
    let (dir, runtime) = { let c = app.state::<Ctx>(); (c.dir.clone(), c.runtime.clone()) };
    // A login made with the other client ID would be silently reused.
    if changed {
        let _ = std::fs::remove_file(dir.join("credentials.json"));
    }
    tauri::async_runtime::spawn_blocking(move || {
        runtime.block_on(async {
            let _ = app.emit("auth-status", "Waiting for browser login...");
            let session = spotify::connect(&dir, config.client_id()).await?;
            let _ = app.emit("auth-status", "Connected. Reading Liked Songs...");
            let index = Index::open(&dir.join("library.db"))?;
            spotify::sync_liked(&session, &index, &|done, total| {
                let _ = app.emit("sync-progress", (done, total));
            }).await
        })
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e: anyhow::Error| format!("{e:#}{}", if builtin { "" } else { ". Try the built-in Client ID." }))
}

#[tauri::command]
fn finish_setup(app: AppHandle, model: String) -> Result<(), String> {
    let mut config = Config::load();
    config.ollama_model = model;
    config.onboarding_complete = true;
    config.save().map_err(|e| e.to_string())?;
    app.restart();
}

pub fn run(dir: PathBuf, runtime: Handle) -> Result<()> {
    tauri::Builder::default()
        .manage(Ctx { dir, runtime })
        .invoke_handler(tauri::generate_handler![setup_needed, connect_spotify, finish_setup, crate::ui::fetch_ollama_models, crate::ui::open_ollama, crate::ui::ollama_installed, crate::ui::install_requirements, crate::ui::drives])
        .setup(|app| {
            if let Some(w) = app.get_webview_window("main") {
                // Stays put while the user is in the browser, and is reachable from the taskbar.
                let _ = w.set_always_on_top(false);
                let _ = w.set_skip_taskbar(false);
                let _ = w.show();
            }
            Ok(())
        })
        .run(tauri::generate_context!())?;
    Ok(())
}
