//! Turns game mode on and off by looking at the process list. Never touches the game.
use crate::dj::DjHandle;
use std::{process::Command, time::Duration};

#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum Auto { Music, Full, Off }

fn running(name: &str) -> Option<bool> {
    let mut cmd = if cfg!(windows) {
        // CSV output: the table format cuts long process names short.
        let mut c = Command::new("tasklist");
        c.args(["/FI", &format!("IMAGENAME eq {name}"), "/FO", "CSV", "/NH"]);
        c
    } else {
        let mut c = Command::new("pgrep");
        c.args(["-x", name]);
        c
    };
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let out = cmd.output().ok()?;
    Some(if cfg!(windows) {
        String::from_utf8_lossy(&out.stdout).to_lowercase().contains(&name.to_lowercase())
    } else {
        out.status.success()
    })
}

pub async fn watch(dj: DjHandle, mode: Auto, process: String) {
    let on = match mode {
        Auto::Music => "game music",
        Auto::Full => "game on",
        Auto::Off => return,
    };
    let (mut was_running, mut ours) = (false, false);
    loop {
        // A failed check keeps the previous state.
        let now = running(&process).unwrap_or(was_running);
        if now != was_running {
            // Only undo game mode if this watcher was the one that switched it on.
            if now || ours {
                let result = dj.ask(if now { on } else { "game off" }).await;
                ours = now && !matches!(&result, Ok(t) if t.contains("already"));
                match result {
                    Ok(text) => println!("[auto] {text}"),
                    Err(e) => eprintln!("[auto] {e:#}"),
                }
            }
            was_running = now;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}
