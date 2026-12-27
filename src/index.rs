use crate::{models::Track, ollama::Ollama};
use std::time::Duration;
use tokio::sync::watch;
use anyhow::Result;
use rusqlite::{Connection, params};

pub struct Index(Connection);

/// Lowercase words only, so punctuation does not block a name match.
fn plain(s: &str) -> String {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

impl Index {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS tracks(uri TEXT PRIMARY KEY, title TEXT, artist TEXT,
             album TEXT, duration_ms INTEGER, tags TEXT)",
        )?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // Migrates MVP databases; `tags` stays user-owned, `moods` is model-owned.
        let migrated: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('tracks') WHERE name='moods')", [], |r| r.get(0))?;
        if !migrated {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE tracks ADD COLUMN moods TEXT NOT NULL DEFAULT '';
                 ALTER TABLE tracks ADD COLUMN tagged INTEGER NOT NULL DEFAULT 0;
                 COMMIT;")?;
        }
        Ok(Self(db))
    }

    /// Existing tags survive a re-sync that brings none.
    pub fn upsert(&self, t: &Track) -> Result<()> {
        self.0.execute(
            "INSERT INTO tracks(uri,title,artist,album,duration_ms,tags) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(uri) DO UPDATE SET
             title=?2, artist=?3, album=?4, duration_ms=?5,
             tags=CASE WHEN ?6='' THEN tags ELSE ?6 END",
            params![t.uri, t.title, t.artist, t.album, t.duration_ms, t.tags],
        )?;
        Ok(())
    }

    #[cfg(feature = "spotify")]
    pub fn contains(&self, uri: &str) -> Result<bool> {
        Ok(self.0.query_row("SELECT EXISTS(SELECT 1 FROM tracks WHERE uri=?1)", [uri], |r| r.get(0))?)
    }

    /// Random order, so one batch the model keeps failing cannot block the rest.
    pub fn untagged(&self, limit: usize) -> Result<Vec<Track>> {
        let mut stmt = self.0.prepare(
            "SELECT uri,title,artist,album,duration_ms,tags FROM tracks WHERE tagged=0 ORDER BY random() LIMIT ?1")?;
        let rows = stmt.query_map([limit as i64], |r| {
            Ok(Track { uri: r.get(0)?, title: r.get(1)?, artist: r.get(2)?, album: r.get(3)?, duration_ms: r.get(4)?, tags: r.get(5)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_moods(&self, uri: &str, moods: &[String]) -> Result<()> {
        self.0.execute("UPDATE tracks SET moods=?2, tagged=1 WHERE uri=?1", params![uri, moods.join(" ")])?;
        Ok(())
    }

    pub fn label(&self, uri: &str) -> String {
        self.0.query_row("SELECT title || ' - ' || artist FROM tracks WHERE uri=?1", [uri], |r| r.get(0))
            .unwrap_or_else(|_| uri.to_string())
    }

    /// Keyword hits rank first; the rest is a random fill so vague prompts still get options.
    pub fn candidates(&self, prompt: &str, limit: usize) -> Result<Vec<Track>> {
        let words: Vec<String> = prompt
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 2 && !["play", "queue", "the", "from", "some", "track", "tracks", "song", "songs", "library"].contains(w))
            .map(String::from)
            .collect();
        let mut stmt = self.0.prepare("SELECT uri,title,artist,album,duration_ms,tags || ' ' || moods FROM tracks ORDER BY random()")?;
        let mut all = stmt
            .query_map([], |r| {
                Ok(Track { uri: r.get(0)?, title: r.get(1)?, artist: r.get(2)?, album: r.get(3)?, duration_ms: r.get(4)?, tags: r.get(5)? })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let said = format!(" {} ", plain(prompt));
        all.sort_by_cached_key(|t| {
            let hay = format!("{} {} {} {}", t.title, t.artist, t.album, t.tags).to_lowercase();
            // A named artist or title outranks any number of loose keyword hits.
            let named = t.artist.split(',').chain([t.title.as_str()]).any(|n| {
                let n = plain(n);
                n.len() > 2 && said.contains(&format!(" {n} "))
            });
            std::cmp::Reverse(words.iter().filter(|w| hay.contains(w.as_str())).count() + if named { 100 } else { 0 })
        });
        all.truncate(limit);
        Ok(all)
    }
}

/// Tags in small batches while no live request is running; a new request aborts the batch.
pub async fn tag_worker(index: Index, llm: Ollama, mut busy: watch::Receiver<bool>) {
    loop {
        if busy.wait_for(|b| !*b).await.is_err() {
            return;
        }
        let pause = match index.untagged(8) {
            Ok(batch) if !batch.is_empty() => {
                let result = tokio::select! {
                    r = llm.tag(&batch) => r,
                    // Dropping the request closes the connection to Ollama.
                    _ = async { let _ = busy.wait_for(|b| *b).await; } => continue,
                };
                match result {
                    Ok(items) => {
                        for (i, moods) in items {
                            if let Err(e) = index.set_moods(&batch[i].uri, &moods) {
                                eprintln!("tagger: {e:#}");
                            }
                        }
                        5
                    }
                    Err(e) => { eprintln!("tagger: {e:#}"); 60 }
                }
            }
            Ok(_) => 60,
            Err(e) => { eprintln!("tagger: {e:#}"); 60 }
        };
        tokio::time::sleep(Duration::from_secs(pause)).await;
    }
}
