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
    let mut dj = Dj { index, llm, player, gaming: false, music: false };
    tokio::spawn(async move {
        while let Some((input, reply)) = rx.recv().await {
            // The UI polls these; they must not interrupt the tagger.
            if !matches!(input.trim(), "show queue" | "now playing" | "game status") {
                busy.send_replace(true);
            }
            let out = dj.handle(input.trim()).await;
            // Staying "busy" keeps the tagger parked for as long as game mode is on.
            busy.send_replace(dj.gaming);
            let _ = reply.send(out);
        }
    });
    DjHandle(tx)
}

struct Dj { index: Index, llm: Ollama, player: mpsc::Sender<Cmd>, gaming: bool, music: bool }

impl Dj {
    // `&mut self` keeps this future Send: the SQLite connection is Send, not Sync.
    async fn handle(&mut self, input: &str) -> Result<String> {
        match input {
            "game status" => {
                return Ok(match (self.gaming, self.music) { (false, _) => "off", (_, true) => "music", _ => "full" }.into());
            }
            "now playing" | "show queue" => {
                let (tx, rx) = oneshot::channel();
                self.player.send(Cmd::Status(tx)).await.ok().context("player stopped")?;
                let (now, queue) = rx.await.context("player stopped")?;
                let mut text = match now {
                    Some(u) => format!("Now playing: {}", self.index.label(&u)),
                    None => "Nothing is playing.".into(),
                };
                if input == "show queue" {
                    text += &format!("\n{} queued", queue.len());
                    for u in queue.iter().take(20) {
                        text += &format!("\n  {}", self.index.label(u));
                    }
                }
                return Ok(text);
            }
            "clear queue" => {
                self.player.send(Cmd::Clear).await.ok().context("player stopped")?;
                return Ok("queue cleared".into());
            }
            "game on" | "game music" => {
                if self.gaming {
                    return Ok("game mode is already on; type `game off` first to change it".into());
                }
                self.gaming = true;
                let music = input == "game music";
                self.music = music;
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
                let prompt = &digits(prompt);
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

/// "three chill songs" -> "3 chill songs". Only before song/track, so titles stay intact.
fn digits(prompt: &str) -> String {
    const N: [&str; 9] = ["two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
    let words: Vec<&str> = prompt.split_whitespace().collect();
    words.iter().enumerate().map(|(i, w)| {
        let counts = words[i + 1..].iter().take(3).any(|x| {
            let x = x.to_lowercase();
            x.starts_with("song") || x.starts_with("track")
        });
        match N.iter().position(|n| n.eq_ignore_ascii_case(w)) {
            Some(p) if counts => (p + 2).to_string(),
            _ => w.to_string(),
        }
    }).collect::<Vec<_>>().join(" ")
}
