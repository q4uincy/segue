//! Tray icon plus a popup search bar. A front end only: all logic stays in `DjHandle`.
use crate::{config::Config, dj::DjHandle, hotkey, settings::Settings};
use anyhow::Result;
use std::{path::PathBuf, sync::Mutex, time::Instant};
use tauri::{
    AppHandle, Emitter, Manager, State, WindowEvent,
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu},
    PhysicalPosition, WebviewUrl, WebviewWindowBuilder,
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

#[tauri::command]
async fn ask(dj: State<'_, DjHandle>, input: String) -> Result<String, String> {
    dj.ask(input).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn hide(window: tauri::WebviewWindow, closed: State<'_, Closed>) {
    *closed.0.lock().unwrap() = Some(Instant::now());
    let _ = window.hide();
}

struct Dir(PathBuf);

#[tauri::command]
pub async fn fetch_ollama_models() -> Result<Vec<String>, String> {
    crate::ollama::models("http://localhost:11434").await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn redo_setup(app: AppHandle) -> Result<(), String> {
    let mut config = Config::load();
    config.onboarding_complete = false;
    config.save().map_err(|e| e.to_string())?;
    app.restart();
}

#[tauri::command]
fn get_settings(dir: State<'_, Dir>) -> serde_json::Value {
    let mut prefs = Settings::load(&dir.0);
    let config = Config::load();
    if !config.ollama_model.is_empty() {
        prefs.model = config.ollama_model;
    }
    serde_json::json!({ "prefs": prefs, "startup": reg(&["query", RUN_KEY, "/v", "Segue"]),
        "version": env!("CARGO_PKG_VERSION") })
}

#[tauri::command]
async fn save_settings(prefs: Settings, dir: State<'_, Dir>, dj: State<'_, DjHandle>) -> Result<(), String> {
    dj.volume(prefs.volume).await;
    let mut config = Config::load();
    if config.ollama_model != prefs.model {
        config.ollama_model = prefs.model.clone();
        config.save().map_err(|e| e.to_string())?;
    }
    prefs.save(&dir.0).map_err(|e| e.to_string())
}

/// Fixed targets only: the page cannot open arbitrary programs.
#[tauri::command]
fn open_link(what: &str, dir: State<'_, Dir>) {
    const REPO: &str = "https://github.com/q4uincy/segue";
    let target = match what {
        "repo" => REPO.to_string(),
        "issue" => format!("{REPO}/issues/new"),
        "releases" => format!("{REPO}/releases"),
        "folder" => dir.0.display().to_string(),
        _ => return,
    };
    let program = if cfg!(windows) { "explorer" } else { "xdg-open" };
    let _ = std::process::Command::new(program).arg(target).spawn();
}

#[tauri::command]
fn set_startup(on: bool, dir: State<'_, Dir>) {
    autostart(&dir.0, on);
}

#[tauri::command]
fn restart(app: AppHandle) {
    app.restart();
}

// Async: creating a window from a blocking command deadlocks on Windows.
#[tauri::command]
async fn settings_window(app: AppHandle) {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(&app, "settings", WebviewUrl::App("settings.html".into()))
        .title("Segue Settings").inner_size(780.0, 560.0).min_inner_size(620.0, 440.0).center().build();
    if let Err(e) = built {
        eprintln!("settings window: {e}");
    }
}

/// When the flyout last closed, so the tray click that blurred it does not reopen it.
struct Closed(Mutex<Option<Instant>>);

/// Last known tray icon rectangle: x, y, width, height in physical pixels.
struct Anchor(Mutex<Option<(f64, f64, f64, f64)>>);

/// Hotkey: hide if open, otherwise open in the corner of the monitor under the cursor.
pub fn toggle(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    if w.is_visible().unwrap_or(false) {
        let _ = w.hide();
    } else {
        show(app, false);
    }
}

fn show(app: &AppHandle, from_tray: bool) {
    let Some(w) = app.get_webview_window("main") else { return };
    let under_cursor = (!from_tray)
        .then(|| app.cursor_position().ok())
        .flatten()
        .and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten());
    if let Some(m) = under_cursor.or_else(|| w.primary_monitor().ok().flatten()) {
        let (area, scale) = (m.work_area(), m.scale_factor());
        let (width, height, gap) = (360.0 * scale, 500.0 * scale, 8.0 * scale);
        let (left, top) = (area.position.x as f64, area.position.y as f64);
        let (right, bottom) = (left + area.size.width as f64, top + area.size.height as f64);
        // Without a click to go by (hotkey, menu) use the corner next to the tray.
        let (mut x, mut y) = (right - width - gap, if cfg!(target_os = "macos") { top + gap } else { bottom - height - gap });
        if from_tray && let Some((ix, iy, iw, ih)) = *app.state::<Anchor>().0.lock().unwrap() {
            x = ix + iw / 2.0 - width / 2.0;
            y = if iy > top + (bottom - top) / 2.0 { iy - height - gap } else { iy + ih + gap };
        }
        // Stay inside the work area: not under the taskbar or menu bar.
        x = x.min(right - width - gap).max(left + gap);
        y = y.min(bottom - height - gap).max(top + gap);
        let _ = w.set_position(PhysicalPosition::new(x as i32, y as i32));
    }
    let _ = w.show();
    let _ = w.set_focus();
    let _ = w.emit("summon", ());
}

fn send(app: &AppHandle, command: &str) {
    let dj = app.state::<DjHandle>().inner().clone();
    let command = command.to_string();
    tauri::async_runtime::spawn(async move {
        // Switching between the two game modes goes through "off".
        if command.starts_with("game ") && command != "game off" {
            let _ = dj.ask("game off").await;
        }
        match dj.ask(command).await {
            Ok(text) => println!("{text}"),
            Err(e) => eprintln!("{e:#}"),
        }
    });
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

fn reg(args: &[&str]) -> bool {
    let mut cmd = std::process::Command::new("reg");
    cmd.args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    cmd.output().is_ok_and(|o| o.status.success())
}

fn autostart(dir: &std::path::Path, on: bool) {
    let Ok(exe) = std::env::current_exe() else { return };
    let line = format!("\"{}\" --data-dir \"{}\" ui", exe.display(), dir.display());
    let ok = if on {
        reg(&["add", RUN_KEY, "/v", "Segue", "/d", &line, "/f"])
    } else {
        reg(&["delete", RUN_KEY, "/v", "Segue", "/f"])
    };
    if !ok {
        eprintln!("could not change the startup setting");
    }
}

pub fn run(dj: DjHandle, dir: PathBuf) -> Result<()> {
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(dj)
        .manage(hotkey::Hotkey::default())
        .manage(Dir(dir.clone()))
        .manage(Closed(Mutex::new(None)))
        .manage(Anchor(Mutex::new(None)))
        .invoke_handler(tauri::generate_handler![ask, hide, get_settings, save_settings, open_link, set_startup, restart, settings_window, hotkey::get_shortcut, hotkey::set_shortcut, fetch_ollama_models, redo_setup])
        .on_window_event(|window, event| match event {
            WindowEvent::Focused(false) if window.label() == "main" => {
                *window.state::<Closed>().0.lock().unwrap() = Some(Instant::now());
                let _ = window.hide();
            }
            WindowEvent::CloseRequested { api, .. } if window.label() == "main" => {
                api.prevent_close();
                let _ = window.hide();
            }
            _ => {}
        })
        .setup(move |app| {
            let item = |id: &str, label: &str| MenuItem::with_id(app, id, label, true, None::<&str>);
            let line = || PredefinedMenuItem::separator(app);
            let game = Submenu::with_items(app, "Game mode", true, &[
                &item("game music", "On, keep music")?,
                &item("game on", "On, stop everything")?,
                &item("game off", "Off")?,
            ])?;
            let startup = CheckMenuItem::with_id(app, "startup", "Start with Windows", cfg!(windows),
                reg(&["query", RUN_KEY, "/v", "Segue"]), None::<&str>)?;
            let menu = Menu::with_items(app, &[
                &item("open", "Open Segue")?, &item("settings", "Settings")?, &line()?,
                &item("pause", "Pause")?, &item("resume", "Resume")?, &item("skip", "Skip")?,
                &item("clear queue", "Clear queue")?, &line()?,
                &game, &startup, &line()?,
                &item("quit", "Quit")?,
            ])?;
            let mut tray = TrayIconBuilder::new()
                .tooltip("Segue")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "open" => show(app, true),
                    "quit" => app.exit(0),
                    "settings" => { tauri::async_runtime::spawn(settings_window(app.clone())); }
                    "startup" => autostart(&dir, startup.is_checked().unwrap_or(false)),
                    command => send(app, command),
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { rect, .. } = &event {
                        let app = tray.app_handle();
                        let scale = app.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor());
                        let (p, z) = (rect.position.to_physical::<f64>(scale), rect.size.to_physical::<f64>(scale));
                        *app.state::<Anchor>().0.lock().unwrap() = Some((p.x, p.y, z.width, z.height));
                    }
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        let app = tray.app_handle();
                        let just_closed = app.state::<Closed>().0.lock().unwrap()
                            .is_some_and(|t| t.elapsed().as_millis() < 500);
                        if !just_closed {
                            show(app, true);
                        }
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            hotkey::init(app.handle());
            let (handle, mut progress) = (app.handle().clone(), crate::index::PROGRESS.subscribe());
            tauri::async_runtime::spawn(async move {
                loop {
                    let now = *progress.borrow_and_update();
                    let _ = handle.emit("tag-progress", now);
                    if progress.changed().await.is_err() {
                        break;
                    }
                }
            });
            show(app.handle(), true);
            Ok(())
        })
        .run(tauri::generate_context!())?;
    Ok(())
}
