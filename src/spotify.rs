#[derive(Debug)]
#[cfg_attr(not(feature = "spotify"), allow(dead_code))]
pub enum Cmd { Play(Vec<String>), Queue(Vec<String>), Pause, Resume, Skip, Stop, Clear, Volume(u8), Status(tokio::sync::oneshot::Sender<State>), Prev, Jump(usize), Seek(u32), Info(String, tokio::sync::oneshot::Sender<String>),
    Similar(String, String, tokio::sync::oneshot::Sender<Vec<crate::models::Track>>) }

#[derive(Debug, Default)]
pub struct State { pub now: Option<String>, pub queue: Vec<String>, pub paused: bool, pub cover: Option<String>, pub position: u32 }

#[cfg(not(feature = "spotify"))]
pub fn start_stub() -> tokio::sync::mpsc::Sender<Cmd> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        let mut q: Vec<String> = Vec::new();
        while let Some(c) = rx.recv().await {
            match c {
                Cmd::Status(r) => { let _ = r.send(State { now: q.first().cloned(), queue: q.iter().skip(1).cloned().collect(), ..State::default() }); continue; }
                Cmd::Play(ref u) => q = u.clone(),
                Cmd::Queue(ref u) => q.extend(u.clone()),
                Cmd::Clear => q.truncate(1),
                Cmd::Stop => q.clear(),
                Cmd::Jump(i) if i + 1 < q.len() => { q.drain(..=i); }
                _ => {}
            }
            println!("[stub player] {c:?}");
        }
    });
    tx
}

#[cfg(feature = "spotify")]
pub use real::*;

#[cfg(feature = "spotify")]
mod real {
    use super::{Cmd, State};
    use std::sync::{Arc, Mutex};
    use crate::{index::Index, models::Track};
    use anyhow::{Context, Result};
    use librespot::{
        core::{Session, SessionConfig, SpotifyUri, authentication::Credentials, cache::Cache},
        metadata::{Artist, Metadata, Playlist, Track as Meta},
        oauth::OAuthClientBuilder,
        playback::{audio_backend, config::{AudioFormat, Bitrate, PlayerConfig}, mixer::{Mixer, MixerConfig, softmixer::SoftMixer}, player::{Player, PlayerEvent}},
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
        let ids: Vec<&str> = root.contents.items.iter()
            .filter(|i| i.uri().contains(":playlist:"))
            .filter_map(|i| i.uri().rsplit(':').next())
            .collect();
        match liked(session).await {
            Ok(tracks) => added += add(session, index, &tracks, "Liked Songs").await?,
            Err(e) => eprintln!("could not read Liked Songs: {e:#}"),
        }
        for (n, id) in ids.iter().enumerate() {
            let uri = SpotifyUri::from_uri(&format!("spotify:playlist:{id}"))?;
            match Playlist::get(session, &uri).await {
                Ok(p) => {
                    println!("playlist {}/{}", n + 1, ids.len());
                    let tracks: Vec<SpotifyUri> = p.tracks().cloned().collect();
                    added += add(session, index, &tracks, &p.attributes.name).await?;
                }
                Err(e) => eprintln!("skipped playlist {id}: {e}"),
            }
        }
        Ok(added)
    }

    /// First-run sync: Liked Songs only, with progress for the setup screen.
    #[cfg(feature = "ui")]
    pub async fn sync_liked(session: &Session, index: &Index, progress: &dyn Fn(usize, usize)) -> Result<()> {
        let tracks = liked(session).await?;
        // `add` rewrites the playlist order each call, so store it once after the chunks.
        for (n, chunk) in tracks.chunks(20).enumerate() {
            progress(n * 20, tracks.len());
            add(session, index, chunk, "Liked Songs").await?;
        }
        index.set_entries("Liked Songs", &tracks.iter().filter_map(|t| t.to_uri().ok()).collect::<Vec<_>>())?;
        progress(tracks.len(), tracks.len());
        Ok(())
    }

    /// Details and lyrics for one song, as JSON. Lyrics come from Spotify and may be missing.
    async fn info(session: &Session, uri: &str) -> Result<String> {
        let uri = SpotifyUri::from_uri(uri)?;
        let meta = Meta::get(session, &uri).await?;
        let SpotifyUri::Track { id } = &uri else { anyhow::bail!("not a track") };
        let lyrics = session.spclient().get_lyrics(id).await.ok()
            .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
            .map(|json| json["lyrics"]["lines"].as_array().into_iter().flatten()
                .filter_map(|l| Some((l["startTimeMs"].as_str().and_then(|t| t.parse::<u32>().ok()).unwrap_or(0), l["words"].as_str()?.to_string())))
                .collect::<Vec<_>>());
        let artists: Vec<_> = meta.artists.iter()
            .map(|a| serde_json::json!({ "name": a.name, "id": a.id.to_id().unwrap_or_default() })).collect();
        Ok(serde_json::json!({
            "id": uri.to_id()?, "title": meta.name, "album": meta.album.name, "year": meta.album.date.year(),
            "artists": artists, "lyrics": lyrics,
            "cover": meta.album.covers.first().and_then(|c| c.id.to_base16().ok()).map(|c| format!("https://i.scdn.co/image/{c}")),
        }).to_string())
    }

    /// Top songs of the artists Spotify relates to `name`, found through one of their songs.
    async fn similar(session: &Session, seed: &str, name: &str) -> Result<Vec<Track>> {
        let song = Meta::get(session, &SpotifyUri::from_uri(seed)?).await?;
        let id = song.artists.iter().find(|a| a.name.eq_ignore_ascii_case(name)).or_else(|| song.artists.first())
            .context("no artist")?.id.clone();
        let country = session.country();
        let mut found = Vec::new();
        for related in Artist::get(session, &id).await?.related.iter().take(8) {
            let Ok(artist) = Artist::get(session, &related.id).await else { continue };
            for uri in artist.top_tracks.for_country(&country).iter().take(3) {
                let Ok(m) = Meta::get(session, uri).await else { continue };
                found.push(Track {
                    uri: uri.to_uri()?, title: m.name,
                    artist: m.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "),
                    album: m.album.name, duration_ms: m.duration.into(), tags: String::new(),
                });
            }
        }
        Ok(found)
    }

    async fn liked(session: &Session) -> Result<Vec<SpotifyUri>> {
        let context = session.spclient()
            .get_context(&format!("spotify:user:{}:collection", session.username()))
            .await?;
        let mut uris = Vec::new();
        for page in context.pages {
            uris.extend(page.tracks.iter().map(|t| t.uri().to_string()));
            // Long collections arrive in pages; an empty page only carries its own URL.
            let mut next = if page.tracks.is_empty() { page.page_url().to_string() } else { page.next_page_url().to_string() };
            while !next.is_empty() {
                let raw = session.spclient().get_next_page(&next).await?;
                let json: serde_json::Value = serde_json::from_slice(&raw)?;
                let tracks = json["tracks"].as_array().cloned().unwrap_or_default();
                if tracks.is_empty() { break; }
                uris.extend(tracks.iter().filter_map(|t| t["uri"].as_str().map(String::from)));
                next = json["next_page_url"].as_str().or(json["nextPageUrl"].as_str()).unwrap_or("").to_string();
            }
        }
        Ok(uris.iter().filter_map(|u| SpotifyUri::from_uri(u).ok()).collect())
    }

    async fn add(session: &Session, index: &Index, tracks: &[SpotifyUri], tag: &str) -> Result<usize> {
        let mut added = 0;
        println!("{tag}: checking {} tracks", tracks.len());
        index.set_entries(tag, &tracks.iter().filter_map(|t| t.to_uri().ok()).collect::<Vec<_>>())?;
        for (n, track) in tracks.iter().enumerate() {
            if n > 0 && n % 100 == 0 { println!("  {n}/{}", tracks.len()); }
            if !matches!(track, SpotifyUri::Track { .. }) { continue; }
            let key = track.to_uri()?;
            if index.contains(&key)? { index.add_tag(&key, tag)?; continue; }
            let Ok(m) = Meta::get(session, track).await else { continue };
            index.upsert(&Track {
                uri: key,
                title: m.name,
                artist: m.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "),
                album: m.album.name,
                duration_ms: m.duration.into(),
                // No moods in Spotify metadata: seed tags with the playlist name.
                tags: tag.to_string(),
            })?;
            added += 1;
        }
        Ok(added)
    }

    /// Cached credentials only: a background task must never open a login page.
    async fn reconnect(dir: &Path) -> Result<Session> {
        let cache = Cache::new(Some(dir), None::<&Path>, None::<&Path>, None)?;
        let creds = cache.credentials().context("no saved login")?;
        let session = Session::new(SessionConfig::default(), Some(cache));
        session.connect(creds, true).await?;
        Ok(session)
    }

    /// What was playing, so the next start can carry on from there.
    #[derive(Default, serde::Serialize, serde::Deserialize)]
    struct Saved { current: Option<String>, position: u32, queue: VecDeque<String>, history: Vec<String> }

    /// One task owns the player and the queue; the rest of the app only sends commands.
    pub fn start(mut session: Session, dir: std::path::PathBuf, prefs: &crate::settings::Settings) -> Result<mpsc::Sender<Cmd>> {
        let backend = audio_backend::find(None).context("no audio backend")?;
        let mixer = SoftMixer::open(MixerConfig::default())?;
        let level = |percent: u8| (u32::from(percent.min(100)) * u32::from(u16::MAX) / 100) as u16;
        mixer.set_volume(level(prefs.volume));
        let config = PlayerConfig {
            bitrate: match prefs.bitrate { 96 => Bitrate::Bitrate96, 320 => Bitrate::Bitrate320, _ => Bitrate::Bitrate160 },
            normalisation: prefs.normalise,
            ..PlayerConfig::default()
        };
        let player = Player::new(config, session.clone(), mixer.get_soft_volume(), move || {
            backend(None, AudioFormat::default())
        });
        let mut events = player.get_player_event_channel();
        let (tx, mut rx) = mpsc::channel::<Cmd>(16);
        let taste = Index::open(&dir.join("library.db"))?;
        tokio::spawn(async move {
            let mut queue: VecDeque<String> = VecDeque::new();
            let mut current: Option<SpotifyUri> = None;
            let mut history: Vec<String> = Vec::new();
            let mut paused = false;
            // Last position the player reported, and when.
            let mut clock = (0u32, std::time::Instant::now());
            // (uri, cover URL), filled in the background so status replies never wait.
            let art: Arc<Mutex<(String, Option<String>)>> = Arc::default();
            let file = dir.join("session.json");
            let before: Saved = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            queue = before.queue;
            history = before.history;
            if let Some(uri) = before.current.and_then(|u| SpotifyUri::from_uri(&u).ok()) {
                // Loaded paused: nothing makes a sound until the person presses play.
                player.load(uri.clone(), false, before.position);
                current = Some(uri);
                paused = true;
                clock = (before.position, std::time::Instant::now());
            }
            let mut written = String::new();
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                let position = clock.0 + if paused { 0 } else { clock.1.elapsed().as_millis() as u32 };
                let saved = Saved { current: current.as_ref().and_then(|u| u.to_uri().ok()), position, queue: queue.clone(),
                    history: history[history.len().saturating_sub(50)..].to_vec() };
                if let Ok(json) = serde_json::to_string(&saved) && json != written {
                    let _ = std::fs::write(&file, &json);
                    written = json;
                }
                let mut dropped = session.is_invalid();
                if dropped {
                    match reconnect(&dir).await {
                        Ok(new) => { player.set_session(new.clone()); session = new; println!("reconnected to Spotify"); }
                        Err(e) => eprintln!("Spotify reconnect failed, retrying: {e:#}"),
                    }
                }
                let advance = tokio::select! {
                    _ = tick.tick() => false,
                    cmd = rx.recv() => match cmd {
                        None => break,
                        Some(Cmd::Volume(v)) => { mixer.set_volume(level(v)); false }
                        Some(Cmd::Clear) => { queue.clear(); false }
                        Some(Cmd::Status(reply)) => {
                            let now = current.as_ref().and_then(|u| u.to_uri().ok());
                            let mut slot = art.lock().unwrap();
                            if let (Some(uri), Some(key)) = (current.clone(), now.clone()) && slot.0 != key {
                                *slot = (key.clone(), None);
                                let (art, session) = (art.clone(), session.clone());
                                tokio::spawn(async move {
                                    let Ok(meta) = Meta::get(&session, &uri).await else { return };
                                    let Some(id) = meta.album.covers.first().and_then(|c| c.id.to_base16().ok()) else { return };
                                    let mut slot = art.lock().unwrap();
                                    if slot.0 == key { slot.1 = Some(format!("https://i.scdn.co/image/{id}")); }
                                });
                            }
                            let cover = slot.1.clone().filter(|_| now.is_some());
                            let _ = reply.send(State {
                                position: clock.0 + if paused { 0 } else { clock.1.elapsed().as_millis() as u32 },
                                now, queue: queue.iter().cloned().collect(), paused, cover });
                            false
                        }
                        Some(Cmd::Play(uris)) => { history.extend(current.as_ref().and_then(|u| u.to_uri().ok())); queue = uris.into(); true }
                        Some(Cmd::Prev) => match history.pop() {
                            Some(previous) => {
                                if let Some(uri) = current.take().and_then(|u| u.to_uri().ok()) { queue.push_front(uri); }
                                queue.push_front(previous);
                                true
                            }
                            None => { player.seek(0); false }
                        },
                        Some(Cmd::Jump(i)) if i < queue.len() => {
                            history.extend(current.take().and_then(|u| u.to_uri().ok()));
                            if let Some(chosen) = queue.remove(i) { queue.push_front(chosen); }
                            true
                        }
                        Some(Cmd::Jump(_)) => false,
                        Some(Cmd::Info(uri, reply)) => {
                            let session = session.clone();
                            tokio::spawn(async move {
                                if let Ok(info) = info(&session, &uri).await {
                                    let _ = reply.send(info);
                                }
                            });
                            false
                        }
                        Some(Cmd::Similar(seed, name, reply)) => {
                            let session = session.clone();
                            tokio::spawn(async move {
                                match similar(&session, &seed, &name).await {
                                    Ok(tracks) => { let _ = reply.send(tracks); }
                                    Err(e) => eprintln!("related artists: {e:#}"),
                                }
                            });
                            false
                        }
                        Some(Cmd::Seek(ms)) => { player.seek(ms); clock = (ms, std::time::Instant::now()); false }
                        Some(Cmd::Queue(uris)) => { queue.extend(uris); current.is_none() }
                        Some(Cmd::Pause) => { player.pause(); paused = true; false }
                        Some(Cmd::Resume) => { player.play(); paused = false; false }
                        Some(Cmd::Skip) => {
                            // Skipped in the first half minute means "not this one".
                            let early = clock.0 + if paused { 0 } else { clock.1.elapsed().as_millis() as u32 } < 30_000;
                            if let Some(uri) = current.as_ref().and_then(|u| u.to_uri().ok()) { let _ = taste.record(&uri, !early); }
                            history.extend(current.as_ref().and_then(|u| u.to_uri().ok())); player.stop(); true }
                        Some(Cmd::Stop) => { queue.clear(); current = None; player.stop(); false }
                    },
                    Some(ev) = events.recv() => match ev {
                        // Ignore late events for a track that was already replaced.
                        PlayerEvent::EndOfTrack { track_id, .. } => {
                            let done = current.as_ref() == Some(&track_id);
                            if done {
                                history.extend(track_id.to_uri().ok());
                                if let Ok(uri) = track_id.to_uri() { let _ = taste.record(&uri, true); }
                            }
                            done
                        }
                        PlayerEvent::Unavailable { track_id, .. } => {
                            dropped |= session.is_invalid();
                            if dropped && current.as_ref() == Some(&track_id) {
                                if !session.is_invalid() { player.load(track_id, true, 0); }
                                false
                            } else {
                                current.as_ref() == Some(&track_id)
                            }
                        }
                        PlayerEvent::Playing { position_ms, .. } | PlayerEvent::Paused { position_ms, .. }
                        | PlayerEvent::Seeked { position_ms, .. } | PlayerEvent::PositionCorrection { position_ms, .. } => {
                            clock = (position_ms, std::time::Instant::now());
                            false
                        }
                        _ => false,
                    },
                };
                if advance {
                    paused = false;
                    clock = (0, std::time::Instant::now());
                    current = std::iter::from_fn(|| queue.pop_front()).find_map(|u| SpotifyUri::from_uri(&u).ok());
                    match &current {
                        Some(uri) => {
                            if let Ok(u) = uri.to_uri() { let _ = taste.played(&u); }
                            player.load(uri.clone(), true, 0)
                        }
                        None => player.stop(),
                    }
                }
            }
        });
        Ok(tx)
    }
}
