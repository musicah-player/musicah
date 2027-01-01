//! Recognising, among the results of a search, a song known by its title,
//! artists and duration. What is not surely the same song is doubtful: the user
//! gets to check it.

use std::collections::BTreeSet;
use std::time::Duration;

use crate::types::TrackInfo;

use super::ranking::tokenize;
use super::spotify::SharedSong;

/// The same recording, give or take the silence at its ends.
const SAME_LENGTH: Duration = Duration::from_secs(5);
/// Close enough to recognise a song when its title or artist is written in
/// another way.
const EXACT_LENGTH: Duration = Duration::from_secs(2);

/// Words next to a title that say nothing about which recording it is.
const HARMLESS: &[&str] = &[
    "album",
    "anniversary",
    "audio",
    "bonus",
    "deluxe",
    "digital",
    "edition",
    "explicit",
    "hd",
    "lyric",
    "lyrics",
    "mono",
    "music",
    "official",
    "original",
    "remaster",
    "remastered",
    "single",
    "stereo",
    "track",
    "version",
    "video",
];

/// What comes before the names of the guests, in a title in lower case.
const GUESTS: &[&str] = &["feat. ", "feat ", "ft. ", "ft ", "featuring ", "with "];

/// A song found for another.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundSong {
    pub track: TrackInfo,
    /// It may be another version, or another song.
    pub doubtful: bool,
}

/// What to search for, the best query first.
pub(super) fn queries(song: &SharedSong) -> Vec<String> {
    let title = without_guests(&song.title);
    let mut queries = vec![format!("{} {title}", song.artists.join(" "))];
    let main_artist = song.artists.first().map_or("", String::as_str);
    let shorter = match song.title.find(['(', '[']).filter(|start| *start > 0) {
        Some(start) => song.title[..start].trim(),
        None => &song.title,
    };
    let shorter = shorter.split(" - ").next().unwrap_or(shorter);
    let shorter = format!("{main_artist} {shorter}");
    if shorter != queries[0] {
        queries.push(shorter);
    }
    queries
}

/// The result that is `song`, if there is one.
pub(super) fn pick(song: &SharedSong, results: &[TrackInfo]) -> Option<FoundSong> {
    results
        .iter()
        .filter_map(|track| Some((judge(song, track)?, track)))
        // The first of those that are equally good.
        .min_by_key(|(judgement, _)| *judgement)
        .map(|(judgement, track)| FoundSong {
            track: track.clone(),
            doubtful: judgement.is_doubtful(),
        })
}

/// What differs between a song and a track, the worst first: the smaller the
/// better.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Judgement {
    artist: bool,
    title: bool,
    version: bool,
    length: bool,
    gap: Duration,
}

impl Judgement {
    fn is_doubtful(&self) -> bool {
        self.artist || self.title || self.version || self.length
    }
}

/// `None` for another song.
fn judge(song: &SharedSong, track: &TrackInfo) -> Option<Judgement> {
    let (asked, here) = (Title::new(&song.title), Title::new(&track.title));
    let same_title = asked.name == here.name;
    let same_artist = same_artist(&song.artists, track.artist.as_deref().unwrap_or_default());
    let same_version = asked.is_same_version(&here);
    let gap = match (song.duration, track.duration) {
        (Some(a), Some(b)) => a.abs_diff(b),
        _ => Duration::MAX,
    };
    let exact = gap <= EXACT_LENGTH;
    let recognised = match (same_title, same_artist) {
        (true, true) => true,
        // Karaoke and the like have the same title and length.
        (true, false) => exact && same_version,
        (false, true) => exact && (asked.mentions(&here) || here.mentions(&asked)),
        (false, false) => false,
    };
    recognised.then_some(Judgement {
        artist: !same_artist,
        title: !same_title,
        version: !same_version,
        length: gap > SAME_LENGTH,
        gap,
    })
}

/// A title, apart from the many ways to write it: "Lantern - Remastered 2011",
/// "Lantern (2011 Remaster)", "Lantern feat. …".
struct Title {
    /// The words before brackets and dashes.
    name: Vec<String>,
    /// The words that tell which version it is.
    version: BTreeSet<String>,
    all: Vec<String>,
}

impl Title {
    fn new(title: &str) -> Self {
        let plain = plain(title);
        let plain = plain.trim();
        // A title may start with a bracket.
        let start = plain.chars().next().map_or(0, char::len_utf8);
        let end = [" (", "(", " [", "[", " - "]
            .iter()
            .chain(&[" feat. ", " feat ", " ft. ", " ft ", " featuring "])
            .filter_map(|mark| Some(start + plain[start..].find(mark)?))
            .min()
            .unwrap_or(plain.len());
        let (name, rest) = plain.split_at(end);
        let version = rest
            .replace(" - ", "(")
            .split(['(', ')', '[', ']'])
            .map(str::trim)
            .filter(|part| *part != "original mix")
            .filter(|part| !GUESTS.iter().any(|mark| part.starts_with(mark)))
            // "From" a film or a show.
            .filter(|part| !part.starts_with("from "))
            .flat_map(tokenize)
            .filter(|word| !HARMLESS.contains(&word.as_str()) && !is_year(word))
            .collect();
        Self {
            name: match tokenize(name) {
                // A title made of symbols.
                words if words.is_empty() => vec![name.trim().to_owned()],
                words => words,
            },
            version,
            all: tokenize(plain),
        }
    }

    /// "Live" is less than "Live at the harbour", but not another thing.
    fn is_same_version(&self, other: &Title) -> bool {
        let (a, b) = (&self.version, &other.version);
        a == b || (!a.is_empty() && !b.is_empty() && (a.is_subset(b) || b.is_subset(a)))
    }

    /// Whether this title is in the other: "Lantern" and "灯 (Lantern)".
    fn mentions(&self, other: &Title) -> bool {
        self.name.iter().all(|word| other.all.contains(word))
    }
}

fn is_year(word: &str) -> bool {
    word.len() == 4 && (word.starts_with("19") || word.starts_with("20"))
}

/// In lower case, and without what people leave out when they write a name.
fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        let c = match c {
            // Accents written apart from their letter, and apostrophes.
            '\u{300}'..='\u{36f}' | '\'' | '’' | '‘' | '`' | '´' => continue,
            '&' => {
                plain.push_str("and");
                continue;
            }
            'æ' => {
                plain.push_str("ae");
                continue;
            }
            'œ' => {
                plain.push_str("oe");
                continue;
            }
            'ß' => {
                plain.push_str("ss");
                continue;
            }
            'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'ď' | 'đ' | 'ð' => 'd',
            'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
            'ğ' => 'g',
            'ì'..='ï' | 'ī' | 'į' | 'ı' => 'i',
            'ł' => 'l',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
            'ř' => 'r',
            'ś' | 'ş' | 'š' | 'ș' | '$' => 's',
            'ť' | 'ţ' | 'ț' => 't',
            'ù'..='ü' | 'ū' | 'ů' | 'ű' | 'ų' => 'u',
            'ý' | 'ÿ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            '（' => '(',
            '）' => ')',
            '【' => '[',
            '】' => ']',
            '‐'..='―' => '-',
            '\u{a0}' | '\u{3000}' => ' ',
            c => c,
        };
        plain.push(c);
    }
    plain
}

fn without_guests(title: &str) -> String {
    let lower = title.to_lowercase();
    let start = ["(feat", "[feat", "(ft.", "[ft.", "(with ", "[with "]
        .iter()
        .filter_map(|mark| lower.find(mark))
        .min();
    match start {
        // Some letters change length in lower case.
        Some(start) if title.is_char_boundary(start) => title[..start].trim().to_owned(),
        _ => title.to_owned(),
    }
}

/// Whether one of `artists` is among those of the credit line of a track, with
/// the whole name.
fn same_artist(artists: &[String], credit: &str) -> bool {
    let credit = names(credit);
    artists.iter().any(|artist| {
        // Also a band is split: "Ember & Frost".
        let artist = names(artist);
        !artist.is_empty() && credit.windows(artist.len()).any(|some| some == artist)
    })
}

/// The names in a credit line.
fn names(credit: &str) -> Vec<Vec<String>> {
    let mut credit = plain(credit);
    for mark in [" and ", " x ", " feat. ", " ft. ", " featuring "] {
        credit = credit.replace(mark, ",");
    }
    let names = credit.split([',', ';', '•']).map(|name| {
        match tokenize(name) {
            // A name made of symbols.
            words if words.is_empty() && !name.trim().is_empty() => vec![name.trim().to_owned()],
            words => words,
        }
    });
    names.filter(|name| !name.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TrackRef;

    fn song(title: &str, artists: &[&str], secs: u64) -> SharedSong {
        SharedSong {
            title: title.into(),
            artists: artists.iter().map(ToString::to_string).collect(),
            duration: Some(Duration::from_secs(secs)),
        }
    }

    fn track(title: &str, artist: &str, secs: u64) -> TrackInfo {
        TrackInfo {
            artist: Some(artist.into()),
            duration: Some(Duration::from_secs(secs)),
            ..TrackInfo::new(TrackRef::YouTube(format!("{title}{artist}{secs}")), title)
        }
    }

    /// The position of what is picked, and whether it is doubtful.
    fn picked(song: &SharedSong, results: &[TrackInfo]) -> Option<(usize, bool)> {
        let found = pick(song, results)?;
        let position = results.iter().position(|track| *track == found.track);
        Some((position.unwrap(), found.doubtful))
    }

    #[test]
    fn the_same_song_is_recognised_however_it_is_written() {
        for (asked, found) in [
            ("Lantern - Remastered 2011", "Lantern (2011 Remaster)"),
            ("Lantern (feat. Nightbus)", "Lantern"),
            ("Lantern feat. Nightbus", "LANTERN (ft. Nightbus)"),
            ("Lantern - Live", "Lantern (Live at the Harbour)"),
            ("Lantern - Nightbus Remix", "Lantern (Nightbus Remix)"),
            ("Lantern – From \"Harbour\"", "Lantern"),
            ("Café Lantern", "Cafe\u{301} lantern (Official Video)"),
            ("Don't & Won't", "Dont and Won’t（Explicit）"),
            ("(No) Lantern", "(No) Lantern [Deluxe Edition]"),
            ("Lantern featuring Nightbus", "Lantern"),
            ("???", "??? - Single Version"),
        ] {
            let song = song(asked, &["Vera Lune", "Nightbus"], 200);
            let results = [track(found, "Vera Lune & Nightbus", 203)];
            assert_eq!(picked(&song, &results), Some((0, false)), "{asked}");
        }
    }

    #[test]
    fn the_right_version_wins_over_the_first_result() {
        let song = song("Lantern", &["Vera Lune"], 200);
        let live = track("Lantern (Live)", "Vera Lune", 200);
        let long = track("Lantern", "Vera Lune", 260);
        let right = track("Lantern", "Vera Lune", 201);
        let results = [live.clone(), long.clone(), right];
        assert_eq!(picked(&song, &results), Some((2, false)));
        // Without it, another version is better than nothing.
        assert_eq!(picked(&song, &[long]), Some((0, true)));
        assert_eq!(picked(&song, &[live]), Some((0, true)));
    }

    #[test]
    fn another_song_is_not_taken_for_it() {
        let song = song("Lantern", &["Vera Lune"], 200);
        for other in [
            track("Lantern (Karaoke Version)", "Sing Along", 200),
            track("Lantern", "Somebody Else", 240),
            track("Harbour", "Vera Lune", 200),
            track("Lantern", "Vera Lunette", 210),
        ] {
            assert_eq!(
                picked(&song, std::slice::from_ref(&other)),
                None,
                "{other:?}"
            );
        }
        // Written in another way, but of the same length.
        let results = [track("灯 (Lantern)", "Vera Lune", 201)];
        assert_eq!(picked(&song, &results), Some((0, true)));
    }

    #[test]
    fn another_version_is_always_doubtful() {
        for (asked, found) in [
            ("Lantern", "Lantern (Vera's Version)"),
            ("Lantern", "Lantern (Re-Recorded)"),
            ("Lantern", "Lantern (Dal vivo)"),
            ("Lantern", "Lantern (8D Audio)"),
            ("Lantern", "Lantern (Spanish Version)"),
            ("Lantern - Nightbus Remix", "Lantern (Tram Remix)"),
            ("Lantern, Pt. 1 (Part 1)", "Lantern, Pt. 1 (Part 2)"),
            ("Sonata No. 2 - I. Allegro", "Sonata No. 2 - II. Largo"),
        ] {
            let song = song(asked, &["Vera Lune"], 200);
            let results = [track(found, "Vera Lune", 200)];
            assert_eq!(picked(&song, &results), Some((0, true)), "{found}");
        }
        // Without a duration it cannot be known.
        let mut unknown = track("Lantern", "Vera Lune", 200);
        unknown.duration = None;
        let song = song("Lantern", &["Vera Lune"], 200);
        let results = [unknown, track("Lantern", "Vera Lune", 205)];
        assert_eq!(picked(&song, &results[..1]), Some((0, true)));
        assert_eq!(picked(&song, &results), Some((1, false)));
    }

    #[test]
    fn artists_are_compared_by_their_whole_name() {
        let same = |artist: &str, credit: &str| same_artist(&[artist.to_owned()], credit);
        for (artist, credit) in [
            ("Vera Lune", "Nightbus, VERA LUNE & Tram"),
            ("Béla", "Bela x Nightbus"),
            ("Ember & Frost", "Nightbus, Ember and Frost"),
            ("Ke$ha", "Kesha"),
            ("!!!", "!!!"),
        ] {
            assert!(same(artist, credit), "{artist}");
        }
        for (artist, credit) in [
            ("Vera Lune", "Vera Lune Tribute Band"),
            ("Vera Lune", "Karaoke Vera Lune"),
            ("Tram", "Tram Islands"),
            ("!!!", "Nightbus"),
            ("Tram", ""),
        ] {
            assert!(!same(artist, credit), "{credit}");
        }
    }

    #[test]
    fn the_right_artist_counts_more_than_the_version_and_the_length() {
        let song = song("Lantern", &["Vera Lune", "Nightbus"], 174);
        let results = [
            track("Lantern", "Cover Crew", 174),
            track("Lantern (Remix)", "Vera Lune", 174),
            track("Lantern (feat. Nightbus)", "Vera Lune", 181),
        ];
        assert_eq!(picked(&song, &results), Some((2, true)));
        assert_eq!(picked(&song, &results[..2]), Some((1, true)));
    }

    #[test]
    fn the_second_query_has_only_the_essential() {
        let asked = song(
            "Lantern (feat. Nightbus) - Live",
            &["Vera Lune", "Nightbus"],
            200,
        );
        assert_eq!(
            queries(&asked),
            ["Vera Lune Nightbus Lantern", "Vera Lune Lantern"]
        );
        assert_eq!(queries(&song("Lantern", &["Vera Lune"], 200)).len(), 1);
    }
}
