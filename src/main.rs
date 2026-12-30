mod config;
mod dj;
#[cfg(all(feature = "ui", feature = "spotify"))]
mod setup;
mod gamewatch;
#[cfg(feature = "ui")]
mod hotkey;
mod index;
mod models;
mod ollama;
mod settings;
mod search;
mod smart;
mod spotify;
#[cfg(feature = "ui")]
mod ui;
#[cfg(feature = "ui")]
mod updater;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, BufReader};

#[derive(Parser)]
struct Cli {
    #[arg(long, env = "SEGUE_DIR", default_value = ".segue")]
    data_dir: PathBuf,
    #[arg(long, default_value = "http://localhost:11434")]
    ollama_url: String,
    #[arg(long, default_value = "qwen2.5:7b")]
    model: String,
    /// Your own OAuth client ID (used at first login only)
    #[arg(long, env = "SPOTIFY_CLIENT_ID")]
    client_id: Option<String>,
    /// What a detected game does: keep the music, stop everything, or nothing
    #[arg(long, value_enum, default_value = "music")]
    auto_game: gamewatch::Auto,
    /// Process name that counts as the game
    #[arg(long, default_value = "VALORANT-Win64-Shipping.exe")]
    game_process: String,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Load tracks and tags from a JSON array
    Import { file: PathBuf },
    /// Index your playlists (needs --features spotify)
    Sync,
    /// Tray app (the default in UI builds)
    Ui,
    /// Terminal prompt
    Chat,
}

// Built by hand so the tray event loop can own the main thread.
fn main() -> Result<()> {
    let cli = Cli::parse();
    let tray = cfg!(feature = "ui") && matches!(cli.command, None | Some(Command::Ui));
    // Windows: hand over to a copy with no console, so nothing sits in the taskbar.
    #[cfg(windows)]
    if tray && std::env::var_os("SEGUE_CHILD").is_none() {
        return detach(&cli.data_dir);
    }
    std::fs::create_dir_all(&cli.data_dir)?;
    let lock = std::fs::File::create(cli.data_dir.join("tray.lock"))?;
    // A restart from Settings overlaps the old process for a moment.
    let locked = (0..20).any(|_| lock.try_lock().is_ok() || { std::thread::sleep(std::time::Duration::from_millis(150)); false });
    if tray && !locked {
        println!("Segue is already running in the tray.");
        return Ok(());
    }
    let _dir = std::path::absolute(&cli.data_dir)?;
    let runtime = tokio::runtime::Runtime::new()?;
    #[cfg(all(feature = "ui", feature = "spotify"))]
    if tray && !config::Config::load().onboarding_complete {
        return setup::run(_dir, runtime.handle().clone());
    }
    if let Some(_dj) = runtime.block_on(run(cli, tray))? {
        #[cfg(feature = "ui")]
        ui::run(_dj, _dir)?;
    }
    Ok(())
}

#[cfg(windows)]
fn detach(dir: &std::path::Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    std::fs::create_dir_all(dir)?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("segue.log"))?;
    std::process::Command::new(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .env("SEGUE_CHILD", "1")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()?;
    Ok(())
}

async fn run(cli: Cli, tray: bool) -> Result<Option<dj::DjHandle>> {
    std::fs::create_dir_all(&cli.data_dir)?;
    let index = index::Index::open(&cli.data_dir.join("library.db"))?;

    match &cli.command {
        Some(Command::Import { file }) => {
            let tracks: Vec<models::Track> = serde_json::from_slice(&std::fs::read(file.as_path())?)?;
            for t in &tracks {
                index.upsert(t)?;
            }
            println!("imported {}", tracks.len());
            return Ok(None);
        }
        #[cfg(feature = "spotify")]
        Some(Command::Sync) => {
            let session = spotify::connect(&cli.data_dir, cli.client_id.clone()).await?;
            println!("added {}", spotify::sync(&session, &index).await?);
            return Ok(None);
        }
        #[cfg(not(feature = "spotify"))]
        Some(Command::Sync) => anyhow::bail!("rebuild with --features spotify (client id: {:?})", cli.client_id),
        Some(Command::Ui) if !cfg!(feature = "ui") => anyhow::bail!("rebuild with --features ui"),
        Some(Command::Ui) | Some(Command::Chat) | None => {}
    }

    let mut prefs = settings::Settings::load(&cli.data_dir);
    let saved = config::Config::load();
    if !saved.ollama_model.is_empty() {
        prefs.model = saved.ollama_model.clone();
    }
    #[cfg(feature = "spotify")]
    let player = {
        // At Windows startup the network may not be up yet.
        let mut tries = 0;
        let session = loop {
            match spotify::connect(&cli.data_dir, cli.client_id.clone().or_else(|| saved.client_id())).await {
                Ok(s) => break s,
                Err(e) if tray && tries < 24 => {
                    eprintln!("Spotify not reachable yet: {e:#}");
                    tries += 1;
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
                Err(e) => return Err(e),
            }
        };
        // Pick up new likes and playlist changes on every launch.
        let (handle, fresh) = (tokio::runtime::Handle::current(), session.clone());
        let library = index::Index::open(&cli.data_dir.join("library.db"))?;
        std::thread::spawn(move || match handle.block_on(spotify::sync(&fresh, &library)) {
            Ok(n) => println!("sync done, {n} new songs"),
            Err(e) => eprintln!("sync: {e:#}"),
        });
        spotify::start(session, cli.data_dir.clone(), &prefs)?
    };
    #[cfg(not(feature = "spotify"))]
    let player = spotify::start_stub();

    let llm = ollama::Ollama::new(cli.ollama_url, if prefs.model.is_empty() { cli.model } else { prefs.model.clone() })?;
    let (busy, watching) = tokio::sync::watch::channel(false);
    let worker_db = index::Index::open(&cli.data_dir.join("library.db"))?;
    if prefs.tagging {
        tokio::spawn(index::tag_worker(worker_db, llm.clone(), watching));
    }
    let dj = dj::spawn(index, llm, player, busy);
    tokio::spawn(gamewatch::watch(
        dj.clone(),
        match prefs.auto_game.as_str() {
            "music" => gamewatch::Auto::Music,
            "full" => gamewatch::Auto::Full,
            "off" => gamewatch::Auto::Off,
            _ => cli.auto_game,
        },
        if prefs.game_process.is_empty() { cli.game_process } else { prefs.game_process.clone() },
    ));
    if tray {
        return Ok(Some(dj));
    }
    repl(dj).await?;
    Ok(None)
}

/// One front end among several: a tray or hotkey listener gets its own `DjHandle` clone.
async fn repl(dj: dj::DjHandle) -> Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    println!("Type a request, or pause / resume / skip / game on / game music / game off / now playing / show queue / clear queue / quit.");
    while let Some(line) = lines.next_line().await? {
        match line.trim() {
            "" => continue,
            "quit" => break,
            input => match dj.ask(input).await {
                Ok(text) => println!("{text}"),
                Err(e) => eprintln!("{e:#}"),
            },
        }
    }
    Ok(())
}
