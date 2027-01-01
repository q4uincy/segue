use crate::{models::Track, ollama::Ollama};
use std::time::Duration;
use tokio::sync::watch;
use anyhow::Result;
use rusqlite::{Connection, params};

/// (tagged, total), published after every batch.
pub static PROGRESS: std::sync::LazyLock<watch::Sender<(i64, i64)>> = std::sync::LazyLock::new(|| watch::Sender::new((0, 0)));

/// Random, nudged up by finished plays and down by skips.
const TASTE: &str = "LEFT JOIN history h USING(uri)
    ORDER BY abs(random() % 100) + min(ifnull(h.plays,0),5)*15 - min(ifnull(h.skips,0),5)*25 DESC";

pub struct Index(Connection);

/// Lowercase words only, so punctuation does not block a name match.
fn plain(s: &str) -> String {
    crate::smart::plain(s)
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
        db.execute_batch("CREATE TABLE IF NOT EXISTS entries(playlist TEXT, pos INTEGER, uri TEXT);
             CREATE TABLE IF NOT EXISTS history(uri TEXT PRIMARY KEY, plays INTEGER NOT NULL DEFAULT 0, skips INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS recent(uri TEXT PRIMARY KEY, seq INTEGER);
             CREATE TABLE IF NOT EXISTS found(uri TEXT PRIMARY KEY, title TEXT, artist TEXT, duration_ms INTEGER)")?;
        // Version 2 lets the model name genres freely, so everything is tagged again once.
        if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 2 {
            db.execute_batch("UPDATE tracks SET tagged=0; PRAGMA user_version=2;")?;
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

    /// (title, artist, duration in ms, first mood)
    pub fn row(&self, uri: &str) -> serde_json::Value {
        self.0.query_row("SELECT title, artist, duration_ms, moods, album FROM tracks WHERE uri=?1
             UNION ALL SELECT title, artist, duration_ms, '', '' FROM found WHERE uri=?1 LIMIT 1", [uri], |r| {
            Ok(serde_json::json!({ "title": r.get::<_, String>(0)?, "artist": r.get::<_, String>(1)?,
                "ms": r.get::<_, i64>(2)?, "album": r.get::<_, String>(4)?, "mood": r.get::<_, String>(3)?.split_whitespace().next().unwrap_or("") }))
        }).unwrap_or_else(|_| serde_json::json!({ "title": uri, "artist": "", "ms": 0, "mood": "" }))
    }

    pub fn progress(&self) -> Result<(i64, i64)> {
        Ok(self.0.query_row("SELECT COALESCE(SUM(tagged),0), COUNT(*) FROM tracks", [], |r| Ok((r.get(0)?, r.get(1)?)))?)
    }

    pub fn label(&self, uri: &str) -> String {
        self.0.query_row("SELECT title || ' - ' || artist FROM tracks WHERE uri=?1 UNION ALL SELECT title || ' - ' || artist FROM found WHERE uri=?1 LIMIT 1", [uri], |r| r.get(0))
            .unwrap_or_else(|_| uri.to_string())
    }

    /// Remembers every playlist a song is in.
    #[cfg(feature = "spotify")]
    pub fn add_tag(&self, uri: &str, tag: &str) -> Result<()> {
        self.0.execute(
            "UPDATE tracks SET tags = CASE WHEN tags='' THEN ?2 ELSE tags || '; ' || ?2 END
             WHERE uri=?1 AND instr('; ' || tags || '; ', '; ' || ?2 || '; ')=0", [uri, tag])?;
        Ok(())
    }

    #[cfg(feature = "spotify")]
    pub fn set_entries(&self, playlist: &str, uris: &[String]) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute("DELETE FROM entries WHERE playlist=?1", [playlist])?;
        for (pos, uri) in uris.iter().enumerate() {
            tx.execute("INSERT INTO entries VALUES(?1,?2,?3)", params![playlist, pos as i64, uri])?;
        }
        Ok(tx.commit()?)
    }

    fn strings(&self, sql: &str, arg: &[&str]) -> Result<Vec<String>> {
        let mut stmt = self.0.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(arg), |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn playlists(&self) -> Result<Vec<String>> {
        self.strings("SELECT DISTINCT playlist FROM entries", &[])
    }

    pub fn entries(&self, playlist: &str, shuffle: bool) -> Result<Vec<String>> {
        let order = if shuffle { "random()" } else { "e.pos" };
        self.strings(&format!("SELECT e.uri FROM entries e JOIN tracks t ON t.uri=e.uri WHERE playlist=?1 ORDER BY {order}"), &[playlist])
    }

    pub fn names_artist(&self, said: &str) -> Result<bool> {
        Ok(self.strings("SELECT DISTINCT artist FROM tracks", &[])?.iter()
            .flat_map(|a| a.split(',')).any(|a| { let a = plain(a); a.len() > 3 && said.contains(&format!(" {a} ")) }))
    }

    /// Random songs carrying every wanted tag. Titles never count: a song called "Pop" is not pop.
    pub fn by_vibe(&self, wanted: &[&str], limit: usize) -> Result<Vec<String>> {
        let mut stmt = self.0.prepare(&format!("SELECT uri,artist,tags,moods FROM tracks {TASTE}"))?;
        let all = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // An artist's genre carries over to their songs that are not tagged yet.
        let mut genre = std::collections::HashMap::new();
        for (_, artist, _, moods) in &all {
            if let Some(g) = moods.split_whitespace().next() {
                genre.insert(artist.clone(), g.to_string());
            }
        }
        Ok(all.iter().filter(|(_, artist, tags, moods)| {
            let own = if moods.is_empty() { genre.get(artist).map_or("", String::as_str) } else { moods };
            // Each tag separately, so "indie-pop" plus "chill" never joins into a false phrase.
            let labels: Vec<String> = own.split_whitespace().chain(tags.split(';')).map(crate::smart::plain).collect();
            // "drill" matches "uk drill"; "lofi" matches "lo-fi"; "rap" does not match "trap".
            let squash = |s: &str| s.replace(' ', "");
            wanted.iter().all(|w| labels.iter().any(|l| l.contains(&format!(" {w} ")) || squash(l) == squash(w)))
        }).take(limit).map(|x| x.0.clone()).collect())
    }

    #[cfg(any(feature = "spotify", test))]
    pub fn record(&self, uri: &str, finished: bool) -> Result<()> {
        self.0.execute(
            "INSERT INTO history VALUES(?1,?2,?3) ON CONFLICT(uri) DO UPDATE SET plays=plays+?2, skips=skips+?3",
            params![uri, finished, !finished])?;
        Ok(())
    }

    /// One of the least common genres that still has a few songs.
    pub fn rare_genre(&self) -> Result<Option<String>> {
        const MOODS: &str = " focus late-night workout chill energetic happy melancholy romantic ";
        let mut count = std::collections::HashMap::<String, usize>::new();
        for moods in self.strings("SELECT moods FROM tracks WHERE moods <> ''", &[])? {
            for g in moods.split_whitespace().filter(|g| !MOODS.contains(&format!(" {g} "))) {
                *count.entry(g.to_string()).or_default() += 1;
            }
        }
        let mut rare: Vec<(usize, String)> = count.into_iter().filter(|x| x.1 >= 3).map(|(g, n)| (n, g)).collect();
        rare.sort();
        rare.truncate(5);
        let pick = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.subsec_nanos() as usize);
        Ok(rare.get(pick % rare.len().max(1)).map(|x| x.1.clone()))
    }

    #[cfg(any(feature = "spotify", test))]
    pub fn played(&self, uri: &str) -> Result<()> {
        self.0.execute("INSERT OR REPLACE INTO recent VALUES(?1, (SELECT ifnull(max(seq),0)+1 FROM recent))", [uri])?;
        Ok(())
    }

    /// Newest first.
    pub fn recent(&self) -> Result<Vec<String>> {
        self.strings("SELECT uri FROM recent ORDER BY seq DESC LIMIT 30", &[])
    }

    pub fn forget(&self) -> Result<()> {
        self.0.execute_batch("DELETE FROM history; DELETE FROM recent;")?;
        Ok(())
    }

    pub fn add_found(&self, t: &Track) -> Result<()> {
        self.0.execute("INSERT OR REPLACE INTO found VALUES(?1,?2,?3,?4)", params![t.uri, t.title, t.artist, t.duration_ms])?;
        Ok(())
    }

    pub fn songs(&self) -> Result<Vec<crate::search::Song>> {
        let mut stmt = self.0.prepare("SELECT uri, title, artist FROM tracks")?;
        let rows = stmt.query_map([], |r| Ok(crate::search::Song { uri: r.get(0)?, title: r.get(1)?, artist: r.get(2)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Songs by an artist, or with exactly this title when `title` is set.
    pub fn by_name(&self, name: &str, title: bool, limit: usize) -> Result<Vec<String>> {
        let sql = format!("SELECT uri, {} FROM tracks {TASTE}", if title { "title" } else { "artist" });
        let mut stmt = self.0.prepare(&sql)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let wanted = plain(name);
        Ok(rows.into_iter()
            .filter(|(_, v)| if title { plain(v) == wanted } else { plain(v).contains(&wanted) })
            .take(limit).map(|x| x.0).collect())
    }

    pub fn any(&self, limit: usize) -> Result<Vec<String>> {
        self.strings(&format!("SELECT uri FROM tracks {TASTE} LIMIT {limit}"), &[])
    }
}

/// Tags in small batches while no live request is running; a new request aborts the batch.
pub async fn tag_worker(index: Index, llm: Ollama, mut busy: watch::Receiver<bool>) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        if busy.wait_for(|b| !*b).await.is_err() {
            return;
        }
        if busy.has_changed().unwrap_or(false) {
            busy.borrow_and_update();
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        }
        if let Ok(now) = index.progress() {
            PROGRESS.send_replace(now);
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
                        if let Ok(now) = index.progress() {
                            PROGRESS.send_replace(now);
                        }
                        4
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipped_songs_come_last() {
        let index = Index::open(std::path::Path::new(":memory:")).unwrap();
        for uri in ["a", "b"] {
            let t = Track { uri: uri.into(), title: "t".into(), artist: "x".into(), album: "a".into(), duration_ms: 1, tags: String::new() };
            index.upsert(&t).unwrap();
        }
        for _ in 0..5 { index.record("a", false).unwrap(); }
        assert_eq!(index.any(2).unwrap(), ["b", "a"]);
        for uri in ["a", "b", "a"] { index.played(uri).unwrap(); }
        assert_eq!(index.recent().unwrap(), ["a", "b"]);
        index.forget().unwrap();
        assert!(index.recent().unwrap().is_empty());
    }

    #[test]
    fn matches_genres_the_code_never_listed() {
        let index = Index::open(std::path::Path::new(":memory:")).unwrap();
        for (uri, labels) in [("1", "uk-drill energetic"), ("2", "trap"), ("3", "shoegaze melancholy"), ("4", "lo-fi chill"), ("5", "indie-pop")] {
            let t = Track { uri: uri.into(), title: "t".into(), artist: uri.into(), album: "a".into(), duration_ms: 1, tags: String::new() };
            index.upsert(&t).unwrap();
            index.set_moods(uri, &labels.split(' ').map(String::from).collect::<Vec<_>>()).unwrap();
        }
        let find = |w: &str| { let mut v = index.by_vibe(&[w], 10).unwrap(); v.sort(); v.join(",") };
        for (asked, want) in [("drill", "1"), ("uk drill", "1"), ("trap", "2"), ("rap", ""), ("shoegaze", "3"),
            ("lofi", "4"), ("pop", "5"), ("indie pop", "5"), ("afrobeats", "")] {
            assert_eq!(find(asked), want, "asked: {asked}");
        }
    }
}
