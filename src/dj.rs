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
    let mut dj = Dj { index, llm, player };
    tokio::spawn(async move {
        while let Some((input, reply)) = rx.recv().await {
            busy.send_replace(true);
            let out = dj.handle(input.trim()).await;
            busy.send_replace(false);
            let _ = reply.send(out);
        }
    });
    DjHandle(tx)
}

struct Dj { index: Index, llm: Ollama, player: mpsc::Sender<Cmd> }

impl Dj {
    // `&mut self` keeps this future Send: the SQLite connection is Send, not Sync.
    async fn handle(&mut self, input: &str) -> Result<String> {
        let (cmd, text) = match input {
            "pause" => (Cmd::Pause, "paused".to_string()),
            "resume" => (Cmd::Resume, "resumed".to_string()),
            "skip" => (Cmd::Skip, "skipped".to_string()),
            prompt => {
                let found = self.index.candidates(prompt, 60)?;
                let plan = self.llm.plan(prompt, &found).await?;
                let mut text = plan.reply;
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
