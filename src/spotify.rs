#[derive(Debug)]
#[cfg_attr(not(feature = "spotify"), allow(dead_code))]
pub enum Cmd { Play(Vec<String>), Queue(Vec<String>), Pause, Resume, Skip, Stop }

#[cfg(not(feature = "spotify"))]
pub fn start_stub() -> tokio::sync::mpsc::Sender<Cmd> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        while let Some(c) = rx.recv().await {
            println!("[stub player] {c:?}");
        }
    });
    tx
}

#[cfg(feature = "spotify")]
pub use real::*;

#[cfg(feature = "spotify")]
mod real {
    use super::Cmd;
    use crate::{index::Index, models::Track};
    use anyhow::{Context, Result};
    use librespot::{
        core::{Session, SessionConfig, SpotifyUri, authentication::Credentials, cache::Cache},
        metadata::{Metadata, Playlist, Track as Meta},
        oauth::OAuthClientBuilder,
        playback::{audio_backend, config::{AudioFormat, PlayerConfig}, mixer::NoOpVolume, player::{Player, PlayerEvent}},
        protocol::playlist4_external::SelectedListContent,
    };
    use protobuf::Message;
    use std::{collections::VecDeque, path::Path};
    use tokio::sync::mpsc;

    pub async fn connect(dir: &Path, client_id: Option<String>) -> Result<Session> {
        let cache = Cache::new(Some(dir), None::<&Path>, None::<&Path>, None)?;
        let config = SessionConfig::default();
        let creds = match cache.credentials() {
            Some(c) => c,
            None => {
                let id = client_id.unwrap_or_else(|| config.client_id.clone());
                let token = OAuthClientBuilder::new(&id, "http://127.0.0.1:8898/login", vec!["streaming"])
                    .open_in_browser()
                    .build()?
                    .get_access_token_async()
                    .await?;
                Credentials::with_access_token(token.access_token)
            }
        };
        let session = Session::new(config, Some(cache));
        session.connect(creds, true).await?;
        Ok(session)
    }

    /// Indexes every track in the user's own playlist rootlist (Liked Songs is not in it).
    pub async fn sync(session: &Session, index: &Index) -> Result<usize> {
        let raw = session.spclient().get_rootlist(0, Some(500)).await?;
        let root = SelectedListContent::parse_from_bytes(&raw)?;
        let mut added = 0;
        for item in root.contents.items.iter().filter(|i| i.uri().contains(":playlist:")) {
            let id = item.uri().rsplit(':').next().context("bad playlist URI")?;
            let uri = SpotifyUri::from_uri(&format!("spotify:playlist:{id}"))?;
            let playlist = match Playlist::get(session, &uri).await {
                Ok(p) => p,
                Err(e) => { eprintln!("skipped playlist {id}: {e}"); continue; }
            };
            for track in playlist.tracks() {
                if !matches!(track, SpotifyUri::Track { .. }) { continue; }
                let key = track.to_uri()?;
                if index.contains(&key)? { continue; }
                let Ok(m) = Meta::get(session, track).await else { continue };
                index.upsert(&Track {
                    uri: key,
                    title: m.name,
                    artist: m.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "),
                    album: m.album.name,
                    duration_ms: m.duration.into(),
                    // No moods in Spotify metadata: seed tags with the playlist name.
                    tags: playlist.attributes.name.clone(),
                })?;
                added += 1;
            }
        }
        Ok(added)
    }

    /// One task owns the player and the queue; the rest of the app only sends commands.
    pub fn start(session: Session) -> Result<mpsc::Sender<Cmd>> {
        let backend = audio_backend::find(None).context("no audio backend")?;
        let player = Player::new(PlayerConfig::default(), session, Box::new(NoOpVolume), move || {
            backend(None, AudioFormat::default())
        });
        let mut events = player.get_player_event_channel();
        let (tx, mut rx) = mpsc::channel::<Cmd>(16);
        tokio::spawn(async move {
            let mut queue: VecDeque<String> = VecDeque::new();
            let mut current: Option<SpotifyUri> = None;
            loop {
                let advance = tokio::select! {
                    cmd = rx.recv() => match cmd {
                        None => break,
                        Some(Cmd::Play(uris)) => { queue = uris.into(); true }
                        Some(Cmd::Queue(uris)) => { queue.extend(uris); current.is_none() }
                        Some(Cmd::Pause) => { player.pause(); false }
                        Some(Cmd::Resume) => { player.play(); false }
                        Some(Cmd::Skip) => { player.stop(); true }
                        Some(Cmd::Stop) => { queue.clear(); current = None; player.stop(); false }
                    },
                    Some(ev) = events.recv() => match ev {
                        // Ignore late events for a track that was already replaced.
                        PlayerEvent::EndOfTrack { track_id, .. } | PlayerEvent::Unavailable { track_id, .. } =>
                            current.as_ref() == Some(&track_id),
                        _ => false,
                    },
                };
                if advance {
                    current = std::iter::from_fn(|| queue.pop_front()).find_map(|u| SpotifyUri::from_uri(&u).ok());
                    match &current {
                        Some(uri) => player.load(uri.clone(), true, 0),
                        None => player.stop(),
                    }
                }
            }
        });
        Ok(tx)
    }
}
