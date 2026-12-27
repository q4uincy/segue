use crate::models::{Plan, Track};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{process::{Command, Stdio}, time::Duration};

const MOODS: [&str; 8] = ["focus", "late-night", "workout", "chill", "energetic", "happy", "melancholy", "romantic"];

#[derive(Clone)]
pub struct Ollama { http: reqwest::Client, url: String, model: String }

impl Ollama {
    pub fn new(url: String, model: String) -> Result<Self> {
        // no_proxy: HTTP_PROXY must never capture loopback traffic.
        let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(180)).build()?;
        Ok(Self { http, url, model })
    }

    pub async fn plan(&self, prompt: &str, tracks: &[Track]) -> Result<Plan> {
        let list: String = tracks
            .iter()
            .enumerate()
            .map(|(i, t)| format!("{i}: {} - {} [{}] tags: {}\n", t.title, t.artist, t.album, t.tags))
            .collect();
        let schema = json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["play", "queue", "pause", "resume", "skip", "none"]},
                "tracks": {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": tracks.len().saturating_sub(1)}}
            },
            "required": ["action", "tracks"]
        });
        let body = json!({
            "model": self.model,
            "stream": false,
            "format": schema,
            "options": {"temperature": 0.2, "num_ctx": 8192},
            "messages": [
                {"role": "system", "content": "You are a DJ. Choose only from the numbered candidates. Honor the requested count. For pause, resume, skip or none, tracks is []."},
                {"role": "user", "content": format!("Candidates:\n{list}\nRequest: {prompt}")}
            ]
        });
        let mut plan: Plan = self.chat(body).await?;
        // The schema is not a guarantee: drop out-of-range and repeated picks.
        let mut seen = std::collections::HashSet::new();
        plan.tracks.retain(|&i| i < tracks.len() && seen.insert(i));
        Ok(plan)
    }

    async fn running(&self) -> bool {
        self.http.get(format!("{}/api/version", self.url)).timeout(Duration::from_secs(1)).send().await.is_ok()
    }

    /// Closes every local Ollama process, including ones other apps are using.
    pub async fn shutdown(&self) -> Result<()> {
        // The Windows tray app goes first so it cannot restart the server.
        let (tool, targets): (&str, &[&[&str]]) = if cfg!(windows) {
            ("taskkill", &[&["/F", "/T", "/IM", "ollama app.exe"], &["/F", "/T", "/IM", "ollama.exe"]])
        } else {
            ("pkill", &[&["-ix", "ollama"]])
        };
        for args in targets {
            // Fails harmlessly when that process is not running.
            let mut cmd = Command::new(tool);
            cmd.args(*args).stdout(Stdio::null()).stderr(Stdio::null());
            // Without this, a console window would flash over the game.
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
            let _ = cmd.status();
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        anyhow::ensure!(!self.running().await, "Ollama is still running; close it manually (tagger stays off)");
        Ok(())
    }

    pub async fn start(&self) -> Result<()> {
        if self.running().await {
            return Ok(());
        }
        let mut cmd = Command::new("ollama");
        cmd.arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
        cmd.spawn().context("could not start `ollama serve`")?;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if self.running().await {
                return Ok(());
            }
        }
        anyhow::bail!("Ollama did not start")
    }

    /// Returns (position in `tracks`, moods). Unanswered tracks are omitted.
    pub async fn tag(&self, tracks: &[Track]) -> Result<Vec<(usize, Vec<String>)>> {
        #[derive(serde::Deserialize)]
        struct Item { id: usize, moods: Vec<String> }
        #[derive(serde::Deserialize)]
        struct Batch { items: Vec<Item> }

        let list: String = tracks.iter().enumerate()
            .map(|(i, t)| format!("{i}: {} - {} [{}] {}\n", t.title, t.artist, t.album, t.tags))
            .collect();
        let schema = json!({"type": "object", "required": ["items"], "properties": {"items": {
            "type": "array", "minItems": tracks.len(), "maxItems": tracks.len(),
            "items": {"type": "object", "required": ["id", "moods"], "properties": {
                "id": {"type": "integer"},
                "moods": {"type": "array", "minItems": 1, "maxItems": 3,
                          "items": {"type": "string", "enum": MOODS}}
            }}
        }}});
        let batch: Batch = self.chat(json!({
            "model": self.model, "stream": false, "format": schema,
            "options": {"temperature": 0.0},
            "messages": [
                {"role": "system", "content": "Classify the mood of every numbered song, using 1 to 3 of the allowed moods."},
                {"role": "user", "content": list}
            ]
        })).await?;
        Ok(batch.items.into_iter()
            .filter(|x| x.id < tracks.len())
            .map(|mut x| { x.moods.retain(|m| MOODS.contains(&m.as_str())); (x.id, x.moods) })
            .filter(|(_, m)| !m.is_empty())
            .collect())
    }

    async fn chat<T: serde::de::DeserializeOwned>(&self, body: Value) -> Result<T> {
        let res: Value = self.http.post(format!("{}/api/chat", self.url)).json(&body).send().await
            .context("is `ollama serve` running?")?
            .error_for_status()?
            .json().await?;
        let content = res["message"]["content"].as_str().context("no content in reply")?;
        serde_json::from_str(content).context("model returned invalid JSON")
    }
}
