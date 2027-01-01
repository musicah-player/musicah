//! Playlists of other services: choosing their songs, and then looking for them
//! here, one at a time. YouTube Music refuses who asks for hundreds of songs at
//! once, so it goes on in the background, also the next time musicah opens.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::Error;
use crate::catalog::{FoundSong, MAX_SONGS, SharedPlaylist, SharedSong};
use crate::library::Import;
use crate::logging;

/// Between a search and the next.
const PACE: Duration = Duration::from_secs(2);
/// Without a connection, or after a search that failed.
const SHORT_PAUSE: Duration = Duration::from_secs(30);
/// After a refusal.
const REFUSED_PAUSE: Duration = Duration::from_secs(5 * 60);
/// The pauses get longer, each time twice as long.
const MAX_DOUBLINGS: u32 = 3;
/// Searches for the same song that may fail.
const MAX_ATTEMPTS: u32 = 4;

/// A playlist to import, and the songs to keep.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SongChoice {
    /// Of the playlist, on its service.
    pub id: String,
    pub name: String,
    pub songs: Vec<SharedSong>,
    /// For each song, whether to keep it.
    kept: Vec<bool>,
    /// Leave out the songs to come.
    from_none: bool,
    pub selected: usize,
    /// How many songs the playlist has, once it is known.
    pub total: Option<usize>,
    /// How many are on the page that is being read.
    pub here: usize,
    /// More songs may come.
    pub reading: bool,
    /// There is no browser to read the others.
    pub no_browser: bool,
    /// Import as soon as they are all here.
    pub confirmed: bool,
}

impl SongChoice {
    pub fn new(id: String) -> Self {
        Self {
            id,
            reading: true,
            ..Self::default()
        }
    }

    /// The first songs, which may be all of them.
    pub fn start(&mut self, playlist: SharedPlaylist) {
        self.name = playlist.name;
        self.kept = vec![true; playlist.songs.len()];
        self.songs = playlist.songs;
        self.total = playlist.total;
        self.reading = playlist.total.is_none();
    }

    /// The whole list, or nothing more than what there is.
    pub fn complete(&mut self, playlist: Option<SharedPlaylist>) {
        self.reading = false;
        match playlist {
            Some(playlist) if playlist.songs.len() >= self.songs.len() => {
                self.replace_songs(playlist.songs);
                self.total = playlist.total;
            }
            // Ask again, now that it is known what is missing.
            _ => {
                self.total = None;
                self.confirmed = false;
            }
        }
        if !self.any_chosen() {
            self.confirmed = false;
        }
    }

    /// Brings the choices made so far to the whole list. The first one may lack
    /// some songs, and its durations are more precise.
    fn replace_songs(&mut self, songs: Vec<SharedSong>) {
        let old = std::mem::replace(&mut self.songs, songs);
        let mut places: HashMap<_, VecDeque<usize>> = HashMap::new();
        for (index, song) in old.iter().enumerate() {
            let same = places.entry((&song.title, &song.artists)).or_default();
            same.push_back(index);
        }
        let kept = std::mem::take(&mut self.kept);
        let mut selected = self.selected;
        for (index, song) in self.songs.iter().enumerate() {
            let place = places.get_mut(&(&song.title, &song.artists));
            let place = place.and_then(VecDeque::pop_front);
            self.kept.push(place.map_or(!self.from_none, |i| kept[i]));
            if place == Some(self.selected) {
                selected = index;
            }
        }
        self.selected = selected;
    }

    pub fn is_chosen(&self, index: usize) -> bool {
        self.kept.get(index) == Some(&true)
    }

    pub fn any_chosen(&self) -> bool {
        self.kept.contains(&true)
    }

    pub fn chosen(&self) -> Vec<SharedSong> {
        let songs = self.songs.iter().zip(&self.kept);
        songs
            .filter(|(_, kept)| **kept)
            .map(|(song, _)| song.clone())
            .collect()
    }

    pub fn toggle(&mut self) {
        if let Some(kept) = self.kept.get_mut(self.selected) {
            *kept = !*kept;
        }
    }

    /// All the songs or none, also those to come.
    pub fn toggle_all(&mut self) {
        if self.songs.is_empty() {
            return;
        }
        self.from_none = !self.kept.contains(&false);
        self.kept.fill(!self.from_none);
    }

    pub fn move_by(&mut self, rows: isize) {
        let last = self.songs.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(rows).min(last);
    }

    /// The playlist has more songs than musicah takes.
    pub fn is_cut(&self) -> bool {
        self.total.is_some_and(|total| total > MAX_SONGS)
    }
}

/// When to look for the songs of the imports going on. What is found is kept by
/// the library.
#[derive(Default)]
pub struct Imports {
    list: Vec<Import>,
    /// An answer is on its way.
    asked: bool,
    due: Option<Instant>,
    /// Searches in a row that gave no answer.
    failures: u32,
    /// The last song was given up. If the next one fails too, it is not the song.
    gave_up: bool,
    paused: bool,
}

impl Imports {
    /// What the library says now. Returns whether it changed.
    pub fn set(&mut self, list: Vec<Import>) -> bool {
        let changed = self.list != list;
        self.list = list;
        changed
    }

    /// The import of a playlist that still lacks some songs.
    pub fn pending(&self, playlist_id: i64) -> Option<&Import> {
        let mut list = self.list.iter();
        list.find(|import| import.playlist_id == playlist_id && !import.songs.is_empty())
    }

    /// The import of a playlist that has all its songs, until its report is read.
    pub fn finished(&self, playlist_id: i64) -> Option<&Import> {
        let mut list = self.list.iter();
        list.find(|import| import.playlist_id == playlist_id && import.songs.is_empty())
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Whether it is time to look for a song.
    pub fn is_due(&self, now: Instant) -> bool {
        !self.asked
            && self.due.is_none_or(|due| now >= due)
            && self.list.iter().any(|import| !import.songs.is_empty())
    }

    /// The song to look for now, with its playlist and its place there.
    pub fn next(&mut self, now: Instant) -> Option<(i64, i64, SharedSong)> {
        if !self.is_due(now) {
            return None;
        }
        let import = self.list.iter().find(|import| !import.songs.is_empty())?;
        let (position, song) = import.songs.front()?.clone();
        self.asked = true;
        self.due = Some(now + PACE);
        Some((import.playlist_id, position, song))
    }

    /// Takes the answer to [`Self::next`]. `None` if the same song has to be
    /// looked for again, later.
    pub fn answered(
        &mut self,
        answer: crate::Result<Option<FoundSong>>,
        now: Instant,
    ) -> Option<Option<FoundSong>> {
        self.asked = false;
        let error = match answer {
            Ok(found) => {
                self.paused = false;
                self.gave_up = false;
                self.failures = 0;
                return Some(found);
            }
            Err(error) => error,
        };
        logging::warn("import", &format!("a search failed: {error}"));
        self.failures += 1;
        let times = 1 << (self.failures - 1).min(MAX_DOUBLINGS);
        match error {
            Error::Offline(_) => self.pause(SHORT_PAUSE, now),
            Error::Limited(_) => self.pause(REFUSED_PAUSE * times, now),
            _ if self.failures >= MAX_ATTEMPTS && !self.gave_up => {
                self.gave_up = true;
                self.failures = 0;
                return Some(None);
            }
            _ => self.pause(SHORT_PAUSE * times, now),
        }
        None
    }

    /// The song could not be added: it stays to be looked for.
    pub fn not_saved(&mut self, now: Instant) {
        self.pause(SHORT_PAUSE, now);
    }

    fn pause(&mut self, pause: Duration, now: Instant) {
        self.paused = true;
        self.due = Some(now + pause);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{TrackInfo, TrackRef};

    fn songs(count: usize) -> Vec<SharedSong> {
        (0..count)
            .map(|number| SharedSong {
                title: format!("Song {number}"),
                artists: vec!["Vera Lune".into()],
                duration: Some(Duration::from_secs(170)),
            })
            .collect()
    }

    /// The first songs, whose durations are more precise.
    fn first_songs(count: usize) -> SharedPlaylist {
        let mut songs = songs(count);
        for song in &mut songs {
            song.duration = Some(Duration::from_millis(170_718));
        }
        playlist(songs, None)
    }

    fn playlist(songs: Vec<SharedSong>, total: Option<usize>) -> SharedPlaylist {
        SharedPlaylist {
            name: "Night bus".into(),
            songs,
            total,
        }
    }

    fn found(title: &str) -> crate::Result<Option<FoundSong>> {
        Ok(Some(FoundSong {
            track: TrackInfo::new(TrackRef::YouTube(title.into()), title),
            doubtful: false,
        }))
    }

    fn import(playlist_id: i64, first: usize, count: usize) -> Import {
        Import {
            playlist_id,
            total: count,
            songs: (0i64..).zip(songs(count)).skip(first).collect(),
            ..Import::default()
        }
    }

    #[test]
    fn nothing_is_left_out_before_the_first_songs_are_here() {
        let mut choice = SongChoice::new("id".into());
        choice.toggle_all();
        choice.start(first_songs(97));
        choice.complete(Some(playlist(songs(290), Some(290))));
        assert_eq!(choice.chosen().len(), 290);
    }

    #[test]
    fn what_was_left_out_stays_out_when_the_list_grows() {
        let mut choice = SongChoice::new("id".into());
        choice.start(first_songs(97));
        assert!(choice.reading);
        choice.move_by(3);
        choice.toggle();
        choice.confirmed = true;
        // The first list lacked a song.
        let mut whole = songs(290);
        whole.insert(1, songs(300).remove(299));
        choice.complete(Some(playlist(whole, Some(292))));
        assert!(choice.confirmed && !choice.reading && !choice.is_cut());
        assert_eq!(choice.chosen().len(), 290);
        assert!(!choice.is_chosen(4) && choice.is_chosen(1) && choice.is_chosen(200));
        assert_eq!(choice.songs[choice.selected].title, "Song 3");
        choice.toggle_all();
        assert_eq!(choice.chosen().len(), 291);
        choice.toggle_all();
        assert!(!choice.any_chosen());
        choice.move_by(1000);
        assert_eq!(choice.selected, 290);
        choice.total = Some(MAX_SONGS + 1);
        assert!(choice.is_cut());
    }

    #[test]
    fn with_none_chosen_the_songs_to_come_are_not_either() {
        let mut choice = SongChoice::new("id".into());
        choice.start(first_songs(97));
        choice.toggle_all();
        choice.toggle();
        choice.confirmed = true;
        choice.complete(Some(playlist(songs(290), Some(290))));
        assert!(choice.confirmed);
        assert_eq!(choice.chosen(), songs(1));
        choice.toggle_all();
        assert_eq!(choice.chosen().len(), 290);

        // With nothing left to import, the window stays.
        choice.start(first_songs(97));
        choice.toggle_all();
        choice.confirmed = true;
        choice.complete(Some(playlist(songs(290), Some(290))));
        assert!(!choice.confirmed && !choice.any_chosen());
    }

    #[test]
    fn a_song_that_is_there_twice_can_be_kept_once() {
        let mut choice = SongChoice::new("id".into());
        let twice = || vec![songs(1).remove(0), songs(2).remove(1), songs(1).remove(0)];
        choice.start(playlist(twice(), None));
        choice.toggle();
        assert_eq!(choice.chosen().len(), 2);
        choice.complete(Some(playlist(twice(), Some(3))));
        let kept = [0, 1, 2].map(|index| choice.is_chosen(index));
        assert_eq!(kept, [false, true, true]);
    }

    #[test]
    fn an_incomplete_list_asks_again() {
        let mut choice = SongChoice::new("id".into());
        choice.start(first_songs(97));
        choice.confirmed = true;
        choice.complete(None);
        assert!(!choice.confirmed && !choice.reading);
        assert_eq!((choice.songs.len(), choice.total), (97, None));
        // A short one needs nothing else.
        choice.start(playlist(songs(20), Some(20)));
        assert!(!choice.reading);
    }

    #[test]
    fn songs_are_looked_for_slowly_and_in_order() {
        let now = Instant::now();
        let mut imports = Imports::default();
        assert!(imports.next(now).is_none());
        assert!(imports.set(vec![import(7, 1, 3), import(8, 0, 1)]));
        assert!(!imports.set(vec![import(7, 1, 3), import(8, 0, 1)]));
        let (playlist, position, song) = imports.next(now).unwrap();
        assert_eq!((playlist, position, &*song.title), (7, 1, "Song 1"));
        assert!(!imports.is_due(now + PACE), "the answer has not come yet");
        assert!(imports.answered(found("a"), now).unwrap().is_some());
        imports.set(vec![import(7, 3, 3), import(8, 0, 1)]);
        assert!(imports.pending(7).is_none() && imports.finished(7).is_some());
        assert!(imports.next(now + PACE / 2).is_none(), "too soon");
        assert_eq!(imports.next(now + PACE).unwrap().0, 8);
        assert_eq!(imports.answered(Ok(None), now), Some(None));
        imports.set(Vec::new());
        assert!(!imports.is_due(now + PACE * 2));
    }

    #[test]
    fn a_refusal_stops_for_a_while_and_loses_nothing() {
        let mut now = Instant::now();
        let mut imports = Imports::default();
        imports.set(vec![import(7, 0, 2)]);
        for pause in [1, 2, 4, 8, 8] {
            assert_eq!(imports.next(now).unwrap().1, 0);
            let refused = Err(Error::Limited("too many".into()));
            assert!(imports.answered(refused, now).is_none());
            assert!(imports.is_paused());
            now += REFUSED_PAUSE * pause;
            assert!(!imports.is_due(now - PACE));
        }
        assert!(imports.next(now).is_some());
        assert!(imports.answered(found("a"), now).is_some());
        assert!(!imports.is_paused());
    }

    #[test]
    fn a_song_that_always_fails_is_given_up_but_not_all_of_them() {
        let mut now = Instant::now();
        let mut imports = Imports::default();
        imports.set(vec![import(7, 0, 3)]);
        let mut fail = |imports: &mut Imports| {
            now += REFUSED_PAUSE;
            assert!(imports.next(now).is_some());
            imports.answered(Err(Error::YtDlp("broken".into())), now)
        };
        for _ in 1..MAX_ATTEMPTS {
            assert_eq!(fail(&mut imports), None);
        }
        assert_eq!(fail(&mut imports), Some(None));
        // The next one fails too: something else is wrong, and it waits.
        for _ in 0..20 {
            assert_eq!(fail(&mut imports), None);
        }
        imports.next(now + REFUSED_PAUSE);
        assert!(imports.answered(found("a"), now).is_some());
        assert!(!imports.gave_up && imports.failures == 0);
    }
}
