use serde::{Deserialize, Serialize};
use std::path::Path;

/// Saved in the data folder. Empty text means "use the command-line value".
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub volume: u8,
    pub bitrate: u16,
    pub normalise: bool,
    pub auto_game: String,
    pub game_process: String,
    pub model: String,
    pub tagging: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { volume: 100, bitrate: 160, normalise: false, auto_game: String::new(),
               game_process: String::new(), model: String::new(), tagging: true }
    }
}

impl Settings {
    pub fn load(dir: &Path) -> Self {
        std::fs::read(dir.join("settings.json")).ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    #[cfg(feature = "ui")]
    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        Ok(std::fs::write(dir.join("settings.json"), serde_json::to_vec_pretty(self)?)?)
    }
}
