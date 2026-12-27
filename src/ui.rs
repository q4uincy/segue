//! Tray icon plus a popup search bar. A front end only: all logic stays in `DjHandle`.
use crate::dj::DjHandle;
use anyhow::Result;
use std::{path::PathBuf, sync::Mutex, time::Instant};
use tauri::{
    AppHandle, Manager, State, WindowEvent,
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu},
    PhysicalPosition,
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

const HOTKEY: &str = "Ctrl+Alt+S";

#[tauri::command]
async fn ask(dj: State<'_, DjHandle>, input: String) -> Result<String, String> {
    dj.ask(input).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn hide(window: tauri::WebviewWindow, closed: State<'_, Closed>) {
    *closed.0.lock().unwrap() = Some(Instant::now());
    let _ = window.hide();
}

/// When the flyout last closed, so the tray click that blurred it does not reopen it.
struct Closed(Mutex<Option<Instant>>);

/// Opens above the tray, in the bottom-right corner of the work area.
fn show(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    if let Ok(Some(m)) = w.primary_monitor() {
        // From the configured size: a window that was never shown can report zero.
        let (area, scale) = (m.work_area(), m.scale_factor());
        let _ = w.set_position(PhysicalPosition::new(
            area.position.x + area.size.width as i32 - ((380.0 + 8.0) * scale) as i32,
            area.position.y + area.size.height as i32 - ((560.0 + 8.0) * scale) as i32,
        ));
    }
    let _ = w.show();
    let _ = w.set_focus();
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
        .manage(Closed(Mutex::new(None)))
        .invoke_handler(tauri::generate_handler![ask, hide])
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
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
                &item("open", "Open Segue")?, &line()?,
                &item("pause", "Pause")?, &item("resume", "Resume")?, &item("skip", "Skip")?,
                &item("clear queue", "Clear queue")?, &line()?,
                &game, &startup, &line()?,
                &item("quit", "Quit")?,
            ])?;
            let mut tray = TrayIconBuilder::new()
                .tooltip(format!("Segue ({HOTKEY})"))
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "open" => show(app),
                    "quit" => app.exit(0),
                    "startup" => autostart(&dir, startup.is_checked().unwrap_or(false)),
                    command => send(app, command),
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        let app = tray.app_handle();
                        let just_closed = app.state::<Closed>().0.lock().unwrap()
                            .is_some_and(|t| t.elapsed().as_millis() < 500);
                        if !just_closed {
                            show(app);
                        }
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            let registered = app.global_shortcut().on_shortcut(HOTKEY, |app, _, event| {
                if event.state() == ShortcutState::Pressed {
                    show(app);
                }
            });
            match registered {
                Ok(()) => println!("Segue is in the tray. Press {HOTKEY} to search."),
                Err(e) => eprintln!("{HOTKEY} is taken ({e}); use the tray icon."),
            }
            show(app.handle());
            Ok(())
        })
        .run(tauri::generate_context!())?;
    Ok(())
}
