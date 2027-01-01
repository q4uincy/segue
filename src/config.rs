//! `config.json` in the OS app data folder (same place as Tauri's `app_data_dir()`).
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub spotify_client_id: Option<String>,
    pub use_builtin_client_id: bool,
    pub ollama_model: String,
    /// Set when Ollama was installed to a chosen drive.
    pub ollama_dir: Option<String>,
    pub onboarding_complete: bool,
    /// Last view used, so the window opens at the right size.
    pub widget: bool,
    /// Empty disables it. Older files call this `shortcut`.
    #[serde(alias = "shortcut")]
    pub global_shortcut: String,
}

impl Default for Config {
    fn default() -> Self {
        Self { spotify_client_id: None, use_builtin_client_id: true, ollama_model: String::new(), ollama_dir: None,
               onboarding_complete: false, widget: false, global_shortcut: "Alt+Shift+S".into() }
    }
}

fn path() -> Option<PathBuf> {
    let var = |k| std::env::var_os(k).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("APPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|h| h.join(".local/share")))
    };
    Some(base?.join("io.github.q4uincy.segue").join("config.json"))
}

impl Config {
    pub fn load() -> Self {
        path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let p = path().ok_or_else(|| anyhow::anyhow!("no app data folder"))?;
        std::fs::create_dir_all(p.parent().unwrap_or(&p))?;
        Ok(std::fs::write(p, serde_json::to_vec_pretty(self)?)?)
    }

    /// The personal client ID, if the user chose to use one.
    #[cfg(feature = "spotify")]
    pub fn client_id(&self) -> Option<String> {
        self.spotify_client_id.clone().filter(|id| !self.use_builtin_client_id && !id.is_empty())
    }
}
