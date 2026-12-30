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

    /// The model only says what is wanted; the code picks the songs.
    pub async fn intent(&self, prompt: &str) -> Result<Plan> {
        let list = |items: &[&str]| json!({"type": "array", "maxItems": 2, "items": {"type": "string", "enum": items}});
        let schema = json!({"type": "object",
            "required": ["action", "moods", "genres", "artist", "title", "count"],
            "properties": {
                "action": {"type": "string", "enum": ["play", "queue", "pause", "resume", "skip", "none"]},
                "moods": list(&MOODS),
                "genres": {"type": "array", "maxItems": 2, "items": {"type": "string"}},
                "artist": {"type": "string"}, "title": {"type": "string"},
                "count": {"type": "integer", "minimum": 1, "maximum": 50}
            }});
        self.chat(json!({
            "model": self.model, "stream": false, "format": schema, "keep_alive": "15m",
            "options": {"temperature": 0.0, "num_ctx": 4096, "num_predict": 200},
            "messages": [
                {"role": "system", "content": "Turn a music request into search filters. Read feelings and situations as moods: sad or heartbroken is melancholy; working, at work or studying is focus; tired or relaxing is chill; gym is workout. List the feeling first. genres only if asked for: any style the person names, however niche, spelled the usual way (hip hop rather than rap). If you do not recognise the words, leave every field empty. artist and title only if the person names a specific artist or song, otherwise empty: words like work, home or night describe their situation, they are not titles. count is 10 unless stated."},
                {"role": "user", "content": prompt}
            ]
        })).await
    }


    pub async fn running(&self) -> bool {
        self.http.get(format!("{}/api/version", self.url)).timeout(Duration::from_secs(1)).send().await.is_ok()
    }

    /// Closes every local Ollama process, including ones other apps are using.
    pub fn model(&self) -> &str {
        &self.model
    }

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

    /// A fresh install is not on this process's PATH yet, so look in the install folder first.
    pub fn exe() -> std::path::PathBuf {
        let chosen = crate::config::Config::load().ollama_dir.map(|d| std::path::PathBuf::from(d).join("ollama.exe"));
        let usual = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("Programs/Ollama/ollama.exe"));
        chosen.into_iter().chain(usual).find(|p| p.exists())
            .unwrap_or_else(|| "ollama".into())
    }

    pub async fn start(&self) -> Result<()> {
        if self.running().await {
            return Ok(());
        }
        let mut cmd = Command::new(Self::exe());
        // This process may be older than the variable the installer saved.
        if let Some(dir) = crate::config::Config::load().ollama_dir {
            cmd.env("OLLAMA_MODELS", std::path::Path::new(&dir).join("models"));
        }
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

    /// Fallback when Spotify has no related artists: the model's own guess.
    pub async fn similar(&self, artist: &str) -> Result<Vec<String>> {
        #[derive(serde::Deserialize)]
        struct Names { artists: Vec<String> }
        let names: Names = self.chat(json!({
            "model": self.model, "stream": false, "keep_alive": "15m",
            "format": {"type": "object", "required": ["artists"], "properties": {"artists": {"type": "array", "maxItems": 12, "items": {"type": "string"}}}},
            "options": {"temperature": 0.2, "num_ctx": 4096, "num_predict": 250},
            "messages": [{"role": "user", "content": format!("Name up to 12 artists who sound like {artist}.")}]
        })).await?;
        Ok(names.artists)
    }

    /// Returns (position in `tracks`, moods). Unanswered tracks are omitted.
    pub async fn tag(&self, tracks: &[Track]) -> Result<Vec<(usize, Vec<String>)>> {
        #[derive(serde::Deserialize)]
        struct Item { id: usize, genres: Vec<String>, moods: Vec<String> }
        #[derive(serde::Deserialize)]
        struct Batch { items: Vec<Item> }

        let list: String = tracks.iter().enumerate()
            .map(|(i, t)| format!("{i}: {} - {} [{}] {}\n", t.title, t.artist, t.album, t.tags))
            .collect();
        let schema = json!({"type": "object", "required": ["items"], "properties": {"items": {
            "type": "array", "minItems": tracks.len(), "maxItems": tracks.len(),
            "items": {"type": "object", "required": ["id", "genres", "moods"], "properties": {
                "genres": {"type": "array", "minItems": 1, "maxItems": 3, "items": {"type": "string"}},
                "id": {"type": "integer"},
                "moods": {"type": "array", "minItems": 1, "maxItems": 3,
                          "items": {"type": "string", "enum": MOODS}}
            }}
        }}});
        let batch: Batch = self.chat(json!({
            "model": self.model, "stream": false, "format": schema,
            "keep_alive": "15m",
            "options": {"temperature": 0.0, "num_ctx": 4096},
            "messages": [
                {"role": "system", "content": "For every numbered song, give 1 to 3 genres or styles, main one first, and 1 to 3 moods. Be specific where you know the artist (for example indie pop, shoegaze, uk drill, afrobeats, qawwali). Playlist names are hints."},
                {"role": "user", "content": list}
            ]
        })).await?;
        Ok(batch.items.into_iter()
            .filter(|x| x.id < tracks.len())
            .map(|mut x| { x.moods.retain(|m| MOODS.contains(&m.as_str())); // One word per label: "uk drill" is stored as "uk-drill".
                let mut labels: Vec<String> = x.genres.iter().map(|g| crate::smart::plain(g).trim().replace(' ', "-"))
                    .filter(|g| !g.is_empty() && g.len() <= 30).collect();
                labels.extend(x.moods);
                (x.id, labels) })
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

/// Installed model names, with a short timeout so the UI never hangs.
#[cfg(feature = "ui")]
pub async fn models(url: &str) -> Result<Vec<String>> {
    let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(2)).build()?;
    let res: Value = http.get(format!("{url}/api/tags")).send().await
        .context("Ollama is offline. Start it, then Refresh")?.error_for_status()?.json().await?;
    Ok(res["models"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str().map(String::from)).collect())
}
