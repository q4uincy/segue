mod dj;
mod gamewatch;
mod index;
mod models;
mod ollama;
mod spotify;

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
}

// Built by hand so a future tray event loop can own the main thread (required on macOS).
fn main() -> Result<()> {
    tokio::runtime::Runtime::new()?.block_on(run())
}

async fn run() -> Result<()> {
    let cli = Cli::parse();
    std::fs::create_dir_all(&cli.data_dir)?;
    let index = index::Index::open(&cli.data_dir.join("library.db"))?;

    match cli.command {
        Some(Command::Import { file }) => {
            let tracks: Vec<models::Track> = serde_json::from_slice(&std::fs::read(file)?)?;
            for t in &tracks {
                index.upsert(t)?;
            }
            println!("imported {}", tracks.len());
            return Ok(());
        }
        #[cfg(feature = "spotify")]
        Some(Command::Sync) => {
            let session = spotify::connect(&cli.data_dir, cli.client_id).await?;
            println!("added {}", spotify::sync(&session, &index).await?);
            return Ok(());
        }
        #[cfg(not(feature = "spotify"))]
        Some(Command::Sync) => anyhow::bail!("rebuild with --features spotify (client id: {:?})", cli.client_id),
        None => {}
    }

    #[cfg(feature = "spotify")]
    let player = spotify::start(spotify::connect(&cli.data_dir, cli.client_id).await?, cli.data_dir.clone())?;
    #[cfg(not(feature = "spotify"))]
    let player = spotify::start_stub();

    let llm = ollama::Ollama::new(cli.ollama_url, cli.model)?;
    let (busy, watching) = tokio::sync::watch::channel(false);
    let worker_db = index::Index::open(&cli.data_dir.join("library.db"))?;
    tokio::spawn(index::tag_worker(worker_db, llm.clone(), watching));
    let dj = dj::spawn(index, llm, player, busy);
    tokio::spawn(gamewatch::watch(dj.clone(), cli.auto_game, cli.game_process));
    repl(dj).await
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
