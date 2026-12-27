//! Front-end-agnostic core: prompt -> SQLite + Ollama -> player.
use crate::{index::Index, models::Action, ollama::Ollama, spotify::Cmd};
use anyhow::{Context, Result};
use tokio::sync::{mpsc, oneshot, watch};

type Reply = oneshot::Sender<Result<String>>;

#[derive(Clone)]
pub struct DjHandle(mpsc::Sender<(String, Reply)>);

impl DjHandle {
    /// For async front ends. A tray or hotkey thread can drive this with `Handle::block_on`.
    pub async fn ask(&self, input: impl Into<String>) -> Result<String> {
        let (tx, rx) = oneshot::channel();
        self.0.send((input.into(), tx)).await.ok().context("DJ core stopped")?;
        rx.await.context("DJ core stopped")?
    }
}

pub fn spawn(index: Index, llm: Ollama, player: mpsc::Sender<Cmd>, busy: watch::Sender<bool>) -> DjHandle {
    let (tx, mut rx) = mpsc::channel::<(String, Reply)>(8);
    let mut dj = Dj { index, llm, player, gaming: false };
    tokio::spawn(async move {
        while let Some((input, reply)) = rx.recv().await {
            busy.send_replace(true);
            let out = dj.handle(input.trim()).await;
            // Staying "busy" keeps the tagger parked for as long as game mode is on.
            busy.send_replace(dj.gaming);
            let _ = reply.send(out);
        }
    });
    DjHandle(tx)
}

struct Dj { index: Index, llm: Ollama, player: mpsc::Sender<Cmd>, gaming: bool }

impl Dj {
    // `&mut self` keeps this future Send: the SQLite connection is Send, not Sync.
    async fn handle(&mut self, input: &str) -> Result<String> {
        match input {
            "game on" | "game music" => {
                if self.gaming {
                    return Ok("game mode is already on; type `game off` first to change it".into());
                }
                self.gaming = true;
                let music = input == "game music";
                if !music {
                    self.player.send(Cmd::Stop).await.ok().context("player stopped")?;
                }
                self.llm.shutdown().await?;
                return Ok(if music {
                    "game mode on: music keeps playing; tagger and Ollama are stopped"
                } else {
                    "game mode on: music, tagger and Ollama are stopped"
                }.into());
            }
            "game off" => {
                if !self.gaming {
                    return Ok("game mode is already off".into());
                }
                self.llm.start().await?;
                self.gaming = false;
                return Ok("game mode off".into());
            }
            "pause" | "resume" | "skip" => {}
            _ if self.gaming => return Ok("game mode is on; type `game off` first".into()),
            _ => {}
        }
        let (cmd, text) = match input {
            "pause" => (Cmd::Pause, "paused".to_string()),
            "resume" => (Cmd::Resume, "resumed".to_string()),
            "skip" => (Cmd::Skip, "skipped".to_string()),
            prompt => {
                let found = self.index.candidates(prompt, 60)?;
                let plan = self.llm.plan(prompt, &found).await?;
                let n = plan.tracks.len();
                let songs = if n == 1 { "song" } else { "songs" };
                let mut text = match plan.action {
                    Action::Play if n > 0 => format!("Playing {n} {songs}:"),
                    Action::Queue if n > 0 => format!("Queued {n} {songs}:"),
                    Action::Pause => "paused".into(),
                    Action::Resume => "resumed".into(),
                    Action::Skip => "skipped".into(),
                    _ => return Ok("I couldn't match that. Try naming an artist, mood or song.".into()),
                };
                for &i in &plan.tracks {
                    text += &format!("\n  {} - {}", found[i].title, found[i].artist);
                }
                let uris: Vec<String> = plan.tracks.iter().map(|&i| found[i].uri.clone()).collect();
                let cmd = match plan.action {
                    Action::Play if !uris.is_empty() => Cmd::Play(uris),
                    Action::Queue if !uris.is_empty() => Cmd::Queue(uris),
                    Action::Pause => Cmd::Pause,
                    Action::Resume => Cmd::Resume,
                    Action::Skip => Cmd::Skip,
                    _ => return Ok(text),
                };
                (cmd, text)
            }
        };
        self.player.send(cmd).await.ok().context("player stopped")?;
        Ok(text)
    }
}
