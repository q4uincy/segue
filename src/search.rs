//! Name search over the library: partial names, typos, accents and chatty filler.

#[derive(Clone)]
pub struct Song { pub uri: String, pub title: String, pub artist: String }

#[derive(Debug, PartialEq, Clone)]
pub enum Hit { Artist(String), Song(usize) }

const LEAD: &[&str] = &["play", "queue", "add", "put", "some", "me", "a", "few", "please", "pls", "plz", "yo", "hey",
    "bro", "can", "you", "i", "want", "to", "hear", "listen", "on", "songs", "song", "by", "from", "of"];
const TAIL: &[&str] = &["lol", "lmao", "pls", "plz", "please", "bro", "songs", "song", "music", "tracks", "track",
    "now", "fr", "ong", "for", "me", "rn"];

pub fn words(s: &str) -> Vec<String> {
    let folded: String = s.to_lowercase().chars().filter(|c| !matches!(c, '\'' | '’')).map(|c| match c {
        'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' | 'ā' => 'a', 'è' | 'é' | 'ê' | 'ë' | 'ē' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i', 'ò' | 'ó' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' => 'u', 'ñ' => 'n', 'ç' => 'c', '$' => 's', c => c,
    }).collect();
    folded.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// The part of a request that names something.
pub fn core(request: &str) -> Vec<String> {
    let all = words(request);
    let start = all.iter().position(|w| !LEAD.contains(&w.as_str()) && w.parse::<u32>().is_err()).unwrap_or(all.len());
    let mut end = all.len();
    while end > start && TAIL.contains(&all[end - 1].as_str()) {
        end -= 1;
    }
    all[start..end].to_vec()
}

/// The name in "artists like X", "songs similar to X" and the like.
pub fn similar_to(request: &str) -> Option<String> {
    let said = format!(" {} ", words(request).join(" "));
    let rest = [" artists like ", " artist like ", " songs like ", " song like ", " music like ", " something like ", " stuff like ", " similar to "]
        .iter().find_map(|p| said.split_once(p).map(|x| x.1))?;
    let name = core(rest).join(" ");
    (!name.is_empty()).then_some(name)
}

/// "a genre people barely listen to", "something I don't usually play".
pub fn wants_rare(request: &str) -> bool {
    let said = words(request).join(" ");
    ["barely listen", "rarely listen", "rare genre", "underrated genre", "dont usually", "never listen", "barely heard",
        "hardly listen", "nobody listens", "something different"].iter().any(|p| said.contains(p))
}

/// Edit distance, counting two swapped letters as one mistake.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() { row[0] = i; }
    for j in 0..=b.len() { d[0][j] = j; }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

fn word_score(q: &str, n: &str, typing: bool) -> Option<usize> {
    let len = q.chars().count();
    if q == n { return Some(10); }
    if (len >= 3 || typing) && n.starts_with(q) { return Some(7); }
    let allowed = match len { 0..=3 => 0, 4..=7 => 1, _ => 2 };
    (allowed > 0 && distance(q, n) <= allowed).then_some(6)
}

/// 100 for the exact name, lower for partial or misspelt ones; every typed word must be found.
fn score(q: &[String], name: &[String], typing: bool) -> usize {
    if q.is_empty() || name.is_empty() { return 0; }
    if q == name || q.concat() == name.concat() { return 100; }
    let mut total = 0;
    for word in q {
        match name.iter().filter_map(|n| word_score(word, n, typing)).max() {
            Some(s) => total += s,
            None => return 0,
        }
    }
    total * 6 / q.len() + 30 * q.len().min(name.len()) / name.len()
}

/// Best matches first. Among equals, the artist with more songs saved wins.
pub fn find(songs: &[Song], query: &[String], typing: bool) -> Vec<(usize, Hit)> {
    let by = query.iter().position(|w| w == "by").filter(|&i| i > 0 && i + 1 < query.len());
    let mut saved = std::collections::HashMap::<&str, usize>::new();
    for s in songs {
        for a in s.artist.split(", ") { *saved.entry(a).or_default() += 1; }
    }
    let mut hits: Vec<(usize, usize, Hit)> = Vec::new();
    if by.is_none() {
        for (&name, &n) in &saved {
            let s = score(query, &words(name), typing);
            if s > 0 { hits.push((s * 10 + 5, n, Hit::Artist(name.to_string()))); }
        }
    }
    for (i, song) in songs.iter().enumerate() {
        // Drop "(feat. ...)" and "- Remastered" so the plain title still counts as exact.
        let short = song.title.split(" (").next().unwrap_or("").split(" - ").next().unwrap_or("");
        let best = |q: &[String]| score(q, &words(short), typing).max(score(q, &words(&song.title), typing) * 9 / 10);
        let s = match by {
            Some(at) if score(&query[at + 1..], &words(&song.artist), typing) > 0 => best(&query[..at]),
            Some(_) => 0,
            None => best(query),
        };
        let n = song.artist.split(", ").filter_map(|a| saved.get(a)).max().copied().unwrap_or(0);
        if s > 0 { hits.push((s * 10, n, Hit::Song(i))); }
    }
    hits.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    hits.into_iter().map(|h| (h.0 / 10, h.2)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> Vec<Song> {
        [("drivers license", "Olivia Rodrigo"), ("good 4 u", "Olivia Rodrigo"), ("vampire", "Olivia Rodrigo"),
         ("Dive", "Olivia Dean"), ("Halo", "Beyoncé"), ("Blinding Lights", "The Weeknd"), ("Work", "Rihanna, Drake"),
         ("Love Story (Taylor's Version)", "Taylor Swift"), ("back to friends", "sombr"), ("Story of My Life", "One Direction")]
            .iter().enumerate()
            .map(|(i, (t, a))| Song { uri: i.to_string(), title: (*t).into(), artist: (*a).into() }).collect()
    }

    fn top(q: &str) -> String {
        let songs = library();
        match find(&songs, &core(q), false).first() {
            Some((_, Hit::Artist(a))) => a.clone(),
            Some((_, Hit::Song(i))) => songs[*i].title.clone(),
            None => "-".into(),
        }
    }

    #[test]
    fn finds_what_people_type() {
        for (typed, want) in [
            ("olivia lol", "Olivia Rodrigo"), ("play me some Olivia Rodrigo", "Olivia Rodrigo"),
            ("olivia dean", "Olivia Dean"), ("play oliva rodrigo pls", "Olivia Rodrigo"), ("rodrigo", "Olivia Rodrigo"),
            ("beyonce", "Beyoncé"), ("play weeknd songs", "The Weeknd"), ("drake", "Drake"),
            ("drivers licence", "drivers license"), ("play love story", "Love Story (Taylor's Version)"),
            ("blinding lights by the weeknd", "Blinding Lights"), ("play work", "Work"), ("sombr", "sombr"),
            ("zzzz qqqq", "-"), ("play 3 songs", "-"),
        ] {
            assert_eq!(top(typed), want, "typed: {typed}");
        }
    }

    #[test]
    fn reads_similar_requests() {
        assert_eq!(similar_to("play artists like Deftones pls"), Some("deftones".into()));
        assert_eq!(similar_to("something similar to the weeknd"), Some("the weeknd".into()));
        assert_eq!(similar_to("artist like deftones"), Some("deftones".into()));
        assert_eq!(similar_to("play indie pop"), None);
        assert!(wants_rare("give me a genre people barely listen to"));
        assert!(!wants_rare("play barely breathing"));
    }

    #[test]
    fn suggests_while_typing() {
        let songs = library();
        let hits = find(&songs, &core("oli"), true);
        assert_eq!(hits[0].1, Hit::Artist("Olivia Rodrigo".into()));
    }
}
