//! Front-end-agnostic core: prompt -> SQLite + Ollama -> player.
use crate::{index::Index, models::{Action, Plan}, ollama::Ollama, spotify::Cmd};
use anyhow::{Context, Result};
use tokio::sync::{mpsc, oneshot, watch};

type Reply = oneshot::Sender<Result<String>>;

#[derive(Clone)]
pub struct DjHandle(mpsc::Sender<(String, Reply)>, mpsc::Sender<Cmd>);

impl DjHandle {
    #[cfg(feature = "ui")]
    pub async fn volume(&self, percent: u8) {
        let _ = self.1.send(Cmd::Volume(percent)).await;
    }

    /// For async front ends. A tray or hotkey thread can drive this with `Handle::block_on`.
    pub async fn ask(&self, input: impl Into<String>) -> Result<String> {
        let input = input.into();
        // Playback controls skip the queue, so they work while the model is thinking.
        if let Some(uri) = input.strip_prefix("info ") {
            let (tx, rx) = oneshot::channel();
            self.1.send(Cmd::Info(uri.to_string(), tx)).await.ok().context("player stopped")?;
            return tokio::time::timeout(std::time::Duration::from_secs(15), rx).await
                .ok().and_then(|r| r.ok()).context("Song details are unavailable");
        }
        let direct = match input.trim() {
            "pause" => Some((Cmd::Pause, "paused")),
            "resume" => Some((Cmd::Resume, "resumed")),
            "skip" => Some((Cmd::Skip, "skipped")),
            "prev" => Some((Cmd::Prev, "")),
            _ => None,
        };
        if let Some((cmd, text)) = direct {
            self.1.send(cmd).await.ok().context("player stopped")?;
            return Ok(text.into());
        }
        let (tx, rx) = oneshot::channel();
        self.0.send((input, tx)).await.ok().context("DJ core stopped")?;
        rx.await.context("DJ core stopped")?
    }
}

pub fn spawn(index: Index, llm: Ollama, player: mpsc::Sender<Cmd>, busy: watch::Sender<bool>) -> DjHandle {
    let (tx, mut rx) = mpsc::channel::<(String, Reply)>(8);
    let direct = player.clone();
    let mut dj = Dj { index, llm, player, gaming: false, music: false };
    tokio::spawn(async move {
        while let Some((input, reply)) = rx.recv().await {
            // The UI polls these; they must not interrupt the tagger.
            if !matches!(input.trim(), "show queue" | "now playing" | "game status" | "snapshot") {
                busy.send_replace(true);
            }
            let out = dj.handle(input.trim()).await;
            // Staying "busy" keeps the tagger parked for as long as game mode is on.
            busy.send_replace(dj.gaming);
            let _ = reply.send(out);
        }
    });
    DjHandle(tx, direct)
}

struct Dj { index: Index, llm: Ollama, player: mpsc::Sender<Cmd>, gaming: bool, music: bool }

impl Dj {
    fn find(&self, prompt: &str, plan: &Plan) -> Result<(Vec<String>, String)> {
        let count = plan.count.clamp(1, 50);
        // A title counts only when the request is essentially that title: "play work", not "I'm at work".
        let said = crate::smart::plain(prompt);
        let title = crate::smart::plain(&plan.title);
        if !title.trim().is_empty() {
            let asked = said.replace(&crate::smart::plain(&plan.artist), " ");
            let rest: Vec<&str> = asked.split_whitespace()
                .filter(|w| !["play", "queue", "the", "song", "by", "called", "me", "please"].contains(w)).collect();
            if rest.join(" ") == title.trim() {
                return Ok((self.index.by_name(&plan.title, true, 1)?, plan.title.clone()));
            }
        }
        if !plan.artist.trim().is_empty() && said.contains(&crate::smart::plain(&plan.artist)) {
            return Ok((self.index.by_name(&plan.artist, false, count)?, plan.artist.clone()));
        }
        let tags: Vec<String> = plan.genres.iter().chain(&plan.moods).map(|t| crate::smart::plain(t).trim().to_string()).collect();
        if tags.is_empty() {
            return Ok((self.index.any(count)?, "a mix".into()));
        }
        let mut wanted: Vec<&str> = tags.iter().map(String::as_str).collect();
        let mut uris = self.index.by_vibe(&wanted, count)?;
        // Too narrow: keep the most important tag only.
        if uris.len() < count.min(5) && wanted.len() > 1 {
            wanted.truncate(1);
            uris = self.index.by_vibe(&wanted, count)?;
        }
        Ok((uris, wanted.join(" + ")))
    }

    fn row(&self, uri: &str) -> serde_json::Value {
        let mut row = self.index.row(uri);
        row["uri"] = uri.into();
        row
    }

    // `&mut self` keeps this future Send: the SQLite connection is Send, not Sync.
    async fn handle(&mut self, input: &str) -> Result<String> {
        if let Some(i) = input.strip_prefix("jump ").and_then(|n| n.parse().ok()) {
            self.player.send(Cmd::Jump(i)).await.ok().context("player stopped")?;
            return Ok(String::new());
        }
        if let Some(ms) = input.strip_prefix("seek ").and_then(|n| n.parse().ok()) {
            self.player.send(Cmd::Seek(ms)).await.ok().context("player stopped")?;
            return Ok(String::new());
        }
        match input {
            "prev" => {
                self.player.send(Cmd::Prev).await.ok().context("player stopped")?;
                return Ok(String::new());
            }
            "snapshot" => {
                let (tx, rx) = oneshot::channel();
                self.player.send(Cmd::Status(tx)).await.ok().context("player stopped")?;
                let s = rx.await.context("player stopped")?;
                let (tagged, total) = self.index.progress()?;
                return Ok(serde_json::json!({
                    "now": s.now.map(|u| self.row(&u)), "cover": s.cover, "paused": s.paused, "position": s.position,
                    "queue": s.queue.iter().take(50).map(|u| self.row(u)).collect::<Vec<_>>(),
                    "tagged": tagged, "total": total, "model": self.llm.model(),
                    "online": !self.gaming && self.llm.running().await, "gaming": self.gaming,
                }).to_string());
            }
            "game status" => {
                return Ok(match (self.gaming, self.music) { (false, _) => "off", (_, true) => "music", _ => "full" }.into());
            }
            "now playing" | "show queue" => {
                let (tx, rx) = oneshot::channel();
                self.player.send(Cmd::Status(tx)).await.ok().context("player stopped")?;
                let s = rx.await.context("player stopped")?;
                let (now, queue) = (s.now, s.queue);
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
            "open ollama" => {
                self.llm.start().await?;
                return Ok("Ollama is open".into());
            }
            _ => {}
        }
        // Playlists, genres and moods need no model, so they also work in game mode.
        if let Some(p) = crate::smart::pick(&self.index, &digits(input))? {
            let n = p.uris.len();
            if n == 0 {
                let (tagged, total) = self.index.progress()?;
                return Ok(format!("No songs found for {} ({tagged}/{total} tagged)", p.what));
            }
            let cmd = if p.queue { Cmd::Queue(p.uris) } else { Cmd::Play(p.uris) };
            self.player.send(cmd).await.ok().context("player stopped")?;
            return Ok(format!("{} {n} songs: {}", if p.queue { "Queued" } else { "Playing" }, p.what));
        }
        match input {
            "pause" | "resume" | "skip" => {}
            _ if self.gaming => return Ok("game mode is on; type `game off` first".into()),
            _ => {}
        }
        let (cmd, text) = match input {
            "pause" => (Cmd::Pause, "paused".to_string()),
            "resume" => (Cmd::Resume, "resumed".to_string()),
            "skip" => (Cmd::Skip, "skipped".to_string()),
            _ if !self.llm.running().await => return Ok("Ollama is closed. Open it?".into()),
            prompt => {
                let started = std::time::Instant::now();
                let plan = self.llm.intent(&digits(prompt)).await?;
                match plan.action {
                    Action::Pause => (Cmd::Pause, "paused".to_string()),
                    Action::Resume => (Cmd::Resume, "resumed".to_string()),
                    Action::Skip => (Cmd::Skip, "skipped".to_string()),
                    Action::None => return Ok("Tell me a mood, genre, artist or song.".into()),
                    action => {
                        let (uris, what) = self.find(prompt, &plan)?;
                        let n = uris.len();
                        if n == 0 {
                            return Ok(format!("No songs found for {what}"));
                        }
                        let queue = action == Action::Queue;
                        let verb = if queue { "Queued" } else { "Playing" };
                        let text = format!("{verb} {n} songs, {what}, in {:.1}s", started.elapsed().as_secs_f32());
                        (if queue { Cmd::Queue(uris) } else { Cmd::Play(uris) }, text)
                    }
                }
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
