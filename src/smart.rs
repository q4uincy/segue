//! Requests answered straight from the library: no model guessing.
use crate::index::Index;
use anyhow::Result;

/// Words people say -> tag stored by the tagger.
const VIBES: &[(&str, &str)] = &[
    ("indie pop", "indie pop"), ("indie rock", "indie rock"), ("pop", "pop"), ("rock", "rock"),
    ("alternative", "alternative"), ("hip hop", "hip hop"), ("rap", "hip hop"), ("rnb", "rnb"), ("r b", "rnb"),
    ("phonk", "phonk"), ("electronic", "electronic"), ("edm", "electronic"), ("lofi", "lofi"), ("lo fi", "lofi"),
    ("classical", "classical"), ("jazz", "jazz"), ("metal", "metal"), ("folk", "folk"), ("bollywood", "bollywood"),
    ("pakistani", "pakistani"), ("punjabi", "punjabi"), ("kpop", "k pop"), ("k pop", "k pop"), ("latin", "latin"),
    ("melancholic", "melancholy"), ("melancholy", "melancholy"), ("sad", "melancholy"), ("chill", "chill"),
    ("calm", "chill"), ("relaxing", "chill"), ("focus", "focus"), ("study", "focus"), ("coding", "focus"),
    ("workout", "workout"), ("gym", "workout"), ("energetic", "energetic"), ("upbeat", "energetic"),
    ("hype", "energetic"), ("happy", "happy"), ("romantic", "romantic"), ("love", "romantic"),
    ("late night", "late night"),
];

/// True when the words are only a genre or mood.
pub fn is_vibe(phrase: &str) -> bool {
    VIBES.iter().any(|v| v.0 == phrase)
}

pub fn plain(s: &str) -> String {
    let words: Vec<String> = s.to_lowercase().split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty()).map(String::from).collect();
    format!(" {} ", words.join(" "))
}

pub struct Pick { pub uris: Vec<String>, pub queue: bool, pub what: String }

/// `None` means the request is not about a playlist, genre or mood.
pub fn pick(index: &Index, prompt: &str) -> Result<Option<Pick>> {
    let said = plain(prompt);
    let queue = said.starts_with(" queue ") || said.starts_with(" add ");
    if !queue && !said.starts_with(" play ") && !said.starts_with(" put ") && !is_vibe(said.trim())
        && !said.contains(" playlist ") && !said.contains(" liked ") {
        return Ok(None);
    }
    let count = said.split_whitespace().find_map(|w| w.parse::<usize>().ok());
    let shuffle = said.contains(" shuffle");

    // Whole sentences ("I'm sad and at work...") need the model to understand them.
    if said.split_whitespace().count() > 6 && !said.contains(" playlist ") && !said.contains(" liked ") {
        return Ok(None);
    }

    // Playlists: "play my delusions playlist", "play liked songs".
    let liked = said.contains(" liked ") || said.contains(" lioked ");
    if liked || said.contains(" playlist ") {
        let name = index.playlists()?.into_iter()
            .filter(|p| if liked { p == "Liked Songs" } else { plain(p).trim() != "" && said.contains(&plain(p)) })
            .max_by_key(|p| p.len());
        let uris = match &name { Some(n) => index.entries(n, shuffle)?, None => Vec::new() };
        let mut pick = Pick { uris, queue, what: name.unwrap_or_else(|| "that playlist (sync may still be running)".into()) };
        pick.uris.truncate(count.unwrap_or(usize::MAX));
        return Ok(Some(pick));
    }

    let mut wanted: Vec<&str> = Vec::new();
    let mut rest = said.clone();
    // Longest phrases first, so "indie pop" is not also counted as "pop".
    let mut vibes = VIBES.to_vec();
    vibes.sort_by_key(|v| std::cmp::Reverse(v.0.len()));
    for (word, tag) in vibes {
        let word = format!(" {word} ");
        if rest.contains(&word) {
            rest = rest.replace(&word, " ");
            wanted.push(tag);
        }
    }
    // A named artist goes to the model path instead.
    if wanted.is_empty() || index.names_artist(&rest)? {
        return Ok(None);
    }
    let what = wanted.join(" + ");
    Ok(Some(Pick { uris: index.by_vibe(&wanted, count.unwrap_or(10))?, queue, what }))
}
