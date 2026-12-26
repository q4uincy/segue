use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: i64,
    #[serde(default)]
    pub tags: String,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Action { Play, Queue, Pause, Resume, Skip, None }

#[derive(Debug, Deserialize)]
pub struct Plan {
    pub action: Action,
    /// Candidate numbers, not URIs: small models miscopy 22-character IDs.
    pub tracks: Vec<usize>,
    pub reply: String,
}
