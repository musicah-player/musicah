//! Looks for lyrics on LRCLIB, a free collection made by its users.

use std::sync::LazyLock;
use std::time::Duration;

use serde_json::Value;
use ureq::Agent;

use crate::json::{non_empty, text};
use crate::source::http::agent_with_timeout;
use crate::types::TrackInfo;

use super::Lyrics;

const API: &str = "https://lrclib.net/api";
const TIMEOUT: Duration = Duration::from_secs(10);
/// Further apart than this, two recordings are not the same.
const SAME_LENGTH: Duration = Duration::from_secs(3);

/// What a title adds to the name of the song, when it is in brackets.
const EXTRAS: [&str; 15] = [
    "feat",
    "ft",
    "with",
    "con",
    "prod",
    "official",
    "ufficiale",
    "video",
    "audio",
    "lyric",
    "lyrics",
    "visual",
    "visualizer",
    "remaster",
    "remastered",
];

/// The song to look for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Song {
    title: String,
    artist: String,
    album: String,
    duration: Option<Duration>,
}

impl Song {
    /// `None` when too little is known to find the right one.
    pub(super) fn new(track: &TrackInfo, duration: Option<Duration>) -> Option<Self> {
        if track.has_placeholder_title() {
            return None;
        }
        let split = track.title.split_once(" - ");
        let (artist, title) = match (&track.artist, split) {
            // A video called "Artist - Title".
            (Some(artist), Some((first, title)))
                if letters(first).starts_with(&letters(main_artist(artist))) =>
            {
                (artist.as_str(), title)
            }
            (Some(artist), _) => (artist.as_str(), track.title.as_str()),
            (None, Some((artist, title))) => (artist, title),
            (None, None) => return None,
        };
        Some(Self {
            title: song_name(title),
            artist: main_artist(artist).to_owned(),
            album: track.album.clone().unwrap_or_default(),
            duration,
        })
    }

    /// The same for the same song, wherever it comes from.
    pub(super) fn key(&self) -> String {
        let seconds = self.duration.unwrap_or_default().as_secs();
        format!(
            "{}\n{}\n{seconds}",
            letters(&self.artist),
            letters(&self.title)
        )
    }

    /// Whether an answer of the collection is about this very recording.
    fn is(&self, found: &Value) -> bool {
        let title = text(found, "trackName").unwrap_or_default();
        let artist = text(found, "artistName").unwrap_or_default();
        letters(&song_name(&title)) == letters(&self.title)
            && self.is_by(&artist)
            && self.distance(found).is_none_or(|by| by <= SAME_LENGTH)
    }

    /// A name made of symbols has to be the same.
    fn is_by(&self, artist: &str) -> bool {
        match letters(&self.artist) {
            own if own.is_empty() => artist.trim() == self.artist.trim(),
            own => letters(artist).contains(&own),
        }
    }

    fn distance(&self, found: &Value) -> Option<Duration> {
        let length = found.get("duration").and_then(Value::as_f64)?;
        let length = Duration::try_from_secs_f64(length).ok()?;
        Some(length.abs_diff(self.duration?))
    }

    /// The best text among the answers, first those with the right times.
    fn best_text(&self, answers: &[Value]) -> Option<String> {
        let mut answers: Vec<&Value> = answers.iter().filter(|found| self.is(found)).collect();
        answers.sort_by_key(|found| self.distance(found));
        let timed = |found: &&Value| text(found, "syncedLyrics").filter(|text| self.fits(text));
        let any = |found: &&Value| {
            text(found, "plainLyrics")
                .or_else(|| text(found, "syncedLyrics"))
                .and_then(|text| non_empty(&text))
        };
        let mut found = answers.iter().find_map(timed);
        if found.is_none() {
            found = answers.iter().find_map(any);
        }
        found
    }

    fn fits(&self, text: &str) -> bool {
        Lyrics::parse(text, self.duration).is_some_and(|lyrics| !lyrics.estimated)
    }
}

/// The text of a song, with its times if they are known.
pub(super) fn find(song: &Song) -> crate::Result<Option<String>> {
    let mut answers = Vec::new();
    if let Some(duration) = song.duration {
        let duration = duration.as_secs().to_string();
        let exact = ask(
            "get",
            &[
                ("track_name", &song.title),
                ("artist_name", &song.artist),
                ("album_name", &song.album),
                ("duration", &duration),
            ],
        )?;
        answers.extend(exact);
        let timed = answers
            .first()
            .and_then(|found| text(found, "syncedLyrics"))
            .filter(|text| song.fits(text));
        if timed.is_some() {
            return Ok(timed);
        }
    }
    let more = ask(
        "search",
        &[("track_name", &song.title), ("artist_name", &song.artist)],
    )?;
    if let Some(Value::Array(more)) = more {
        answers.extend(more);
    }
    Ok(song.best_text(&answers))
}

/// `None` when the collection does not have it.
fn ask(what: &str, query: &[(&str, &str)]) -> crate::Result<Option<Value>> {
    static AGENT: LazyLock<Agent> = LazyLock::new(|| agent_with_timeout(TIMEOUT));

    let answer = AGENT
        .get(format!("{API}/{what}"))
        .query_pairs(query.iter().copied())
        .call()
        .and_then(|mut response| response.body_mut().read_to_string());
    match answer {
        Ok(body) => serde_json::from_str(&body)
            .map(Some)
            .map_err(|err| crate::Error::Media(format!("lyrics: {err}"))),
        Err(ureq::Error::StatusCode(404)) => Ok(None),
        Err(err) => Err(crate::Error::from_request("lyrics", err)),
    }
}

/// Collections write the names of who else sings in many ways.
fn main_artist(artist: &str) -> &str {
    [", ", " & ", " feat. ", " ft. ", " x ", " X "]
        .iter()
        .filter_map(|mark| artist.find(mark))
        .min()
        .map_or(artist, |end| &artist[..end])
        .trim()
}

/// A title without "(feat. …)", "[Official Video]" and the like. A live version
/// or a remix is another song, and keeps its name.
fn song_name(title: &str) -> String {
    let mut name = title.to_owned();
    for (open, close) in [('(', ')'), ('[', ']')] {
        let mut from = 0;
        while let Some(start) = name[from..].find(open).map(|at| from + at) {
            let Some(end) = name[start..].find(close).map(|at| start + at + 1) else {
                break;
            };
            let inside = name[start + 1..end - 1].to_lowercase();
            let mut words = inside.split(|c: char| !c.is_alphanumeric());
            if words.any(|word| EXTRAS.contains(&word)) {
                name.replace_range(start..end, "");
                from = start;
            } else {
                from = end;
            }
        }
    }
    // "Lantern - Remastered 2011", "Lantern - 2011 Remaster"
    if let Some((song, rest)) = name.rsplit_once(" - ")
        && rest
            .to_lowercase()
            .split(' ')
            .any(|word| word.starts_with("remaster"))
    {
        name = song.to_owned();
    }
    for mark in [" feat. ", " ft. "] {
        if let Some(end) = name.to_ascii_lowercase().find(mark) {
            name.truncate(end);
        }
    }
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Letters and digits only, to compare names written in different ways.
fn letters(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TrackRef;
    use serde_json::json;

    fn track(title: &str, artist: Option<&str>) -> TrackInfo {
        let mut track = TrackInfo::new(TrackRef::YouTube("lasttram001".into()), title);
        track.artist = artist.map(str::to_owned);
        track
    }

    fn song(title: &str, artist: Option<&str>) -> Option<(String, String)> {
        Song::new(&track(title, artist), None).map(|song| (song.title, song.artist))
    }

    #[test]
    fn names_are_reduced_to_song_and_main_artist() {
        let expected = Some(("Last Tram".to_owned(), "Vera Lune".to_owned()));
        for (title, artist) in [
            ("Last Tram", Some("Vera Lune")),
            ("Last Tram (feat. Nightbus)", Some("Vera Lune, Nightbus")),
            ("Last Tram [Official Video]", Some("Vera Lune & Nightbus")),
            ("Last Tram (2011 Remaster)", Some("Vera Lune")),
            ("Last Tram - Remastered 2011", Some("Vera Lune")),
            ("Vera Lune - Last Tram (Prod. Marlo)", Some("Vera Lune")),
            ("Vera Lune - Last Tram ft. Nightbus", None),
        ] {
            assert_eq!(song(title, artist), expected, "{title}");
        }
        assert_eq!(song("Last Tram", None), None);
        let live = song("Last Tram (Live)", Some("Vera Lune")).unwrap();
        assert_eq!(live.0, "Last Tram (Live)");
    }

    #[test]
    fn the_right_recording_is_chosen() {
        let song = Song::new(
            &track("Last Tram", Some("Vera Lune")),
            Some(Duration::from_secs(200)),
        )
        .unwrap();
        let answer = |title: &str, seconds: f64, timed: Option<&str>| {
            json!({
                "trackName": title, "artistName": "Vera Lune, Nightbus", "duration": seconds,
                "plainLyrics": "words", "syncedLyrics": timed,
            })
        };
        let (good, late) = ("[00:10.00] good", "[04:00.00] of a longer version");
        let other = answer("Last Tram (Live)", 200.0, Some("[00:01.00] live"));
        let long = answer("Last Tram", 260.0, Some("[00:01.00] long"));
        let plain = answer("LAST TRAM (feat. Nightbus)", 200.0, None);
        let wrong = answer("Last Tram", 200.0, Some(late));
        let timed = answer("Last Tram", 202.4, Some(good));
        let best = |answers: &[&Value]| {
            let answers: Vec<Value> = answers.iter().map(|&answer| answer.clone()).collect();
            song.best_text(&answers)
        };
        assert_eq!(best(&[&other, &long]), None);
        assert_eq!(best(&[&other, &plain]).as_deref(), Some("words"));
        assert_eq!(best(&[&wrong]).as_deref(), Some("words"));
        assert_eq!(best(&[&plain, &wrong, &timed]).as_deref(), Some(good));
    }
}
