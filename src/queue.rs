//! Playback queue state machine.
//!
//! The queue is deliberately pure: it owns [`TrackInfo`] values and never
//! touches the engine or the network. This makes ordering, repeat and shuffle
//! behaviour easy to test. The player uses [`Queue::peek_next`] to resolve the
//! upcoming online track before the current one ends, and
//! [`Queue::advance_auto`] / [`Queue::next_manual`] when playback actually
//! moves on.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::types::TrackInfo;

/// What happens when playback reaches the end of the queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepeatMode {
    /// Stop at the last track.
    #[default]
    Off,
    /// Wrap around to the first track.
    All,
    /// Replay the current track.
    One,
}

/// An ordered playback queue with repeat and shuffle support.
///
/// `items` always contains the tracks in current playback order. `original`
/// keeps the unshuffled order so shuffle can be turned off without losing the
/// user's queue order. Parallel `ids` give each entry a stable identity, which
/// keeps `current_index` pointing at the same track across reorders (and also
/// handles duplicate tracks correctly).
#[derive(Clone, Debug, Default)]
pub struct Queue {
    items: Vec<TrackInfo>,
    ids: Vec<u64>,
    original: Vec<TrackInfo>,
    original_ids: Vec<u64>,
    current: Option<usize>,
    /// Set while the playing track is no longer in the queue (removed or
    /// cleared by the user): index of the entry that plays after it.
    resume_at: Option<usize>,
    repeat: RepeatMode,
    shuffle: bool,
    next_id: u64,
}

/// Queue contents to persist across restarts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueueSnapshot {
    /// Tracks in playback order.
    pub items: Vec<TrackInfo>,
    /// Unshuffled order, as indices into `items`.
    pub original_order: Vec<usize>,
    pub current: Option<usize>,
}

impl Queue {
    /// Creates an empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of tracks in the queue.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when the queue contains no tracks.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Tracks in current playback order.
    pub fn items(&self) -> &[TrackInfo] {
        &self.items
    }

    /// Position of the current track in playback order.
    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    /// The current track, if one has been selected.
    pub fn current(&self) -> Option<&TrackInfo> {
        self.current.and_then(|index| self.items.get(index))
    }

    /// Current repeat mode.
    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    /// Sets the repeat mode.
    pub fn set_repeat(&mut self, mode: RepeatMode) {
        self.repeat = mode;
    }

    /// Cycles `Off -> All -> One -> Off` and returns the new mode.
    pub fn cycle_repeat(&mut self) -> RepeatMode {
        self.repeat = match self.repeat {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        };
        self.repeat
    }

    /// Whether shuffle is enabled.
    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    /// Enables or disables shuffle using a time-based seed.
    pub fn set_shuffle(&mut self, enabled: bool) {
        self.set_shuffle_with_seed(enabled, system_seed());
    }

    /// Enables or disables shuffle with an explicit seed.
    ///
    /// Enabling moves the current track to the front and shuffles all the
    /// others after it, so that each of them still gets its turn. Disabling
    /// restores the original order around the same current track.
    pub fn set_shuffle_with_seed(&mut self, enabled: bool, seed: u64) {
        if enabled {
            if !self.shuffle {
                self.shuffle = true;
                self.shuffle_after_current(seed);
            }
            return;
        }

        if self.shuffle {
            let current_id = self.current.and_then(|index| self.ids.get(index).copied());
            let resume_id = self
                .resume_at
                .and_then(|index| self.ids.get(index).copied());
            self.items.clone_from(&self.original);
            self.ids.clone_from(&self.original_ids);
            self.current = current_id.and_then(|id| self.position_of(id));
            if let Some(id) = resume_id {
                self.resume_at = self.position_of(id);
            }
            self.shuffle = false;
        }
    }

    /// Replaces the queue and selects `start_index` when it is valid.
    ///
    /// Shuffle is reset because the new track list defines a fresh original
    /// order.
    pub fn set_tracks(&mut self, tracks: Vec<TrackInfo>, start_index: usize) -> Option<&TrackInfo> {
        let ids: Vec<u64> = (0..tracks.len()).map(|_| self.allocate_id()).collect();

        self.original = tracks.clone();
        self.original_ids = ids.clone();
        self.items = tracks;
        self.ids = ids;
        self.current = (start_index < self.items.len()).then_some(start_index);
        self.resume_at = None;
        self.shuffle = false;
        self.current()
    }

    /// Replaces the queue, picks a random starting track and enables shuffle.
    pub fn set_tracks_shuffled(&mut self, tracks: Vec<TrackInfo>) -> Option<&TrackInfo> {
        self.set_tracks_shuffled_with_seed(tracks, system_seed())
    }

    /// Deterministic version of [`Self::set_tracks_shuffled`] for unit tests.
    pub fn set_tracks_shuffled_with_seed(
        &mut self,
        tracks: Vec<TrackInfo>,
        seed: u64,
    ) -> Option<&TrackInfo> {
        if tracks.is_empty() {
            return self.set_tracks(tracks, 0);
        }
        let start = (seed as usize) % tracks.len();
        self.set_tracks(tracks, start);
        self.set_shuffle_with_seed(
            true,
            seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1),
        );
        self.current()
    }

    /// Appends a track to the end of the queue without changing the current
    /// selection.
    pub fn push(&mut self, track: TrackInfo) {
        let id = self.allocate_id();
        self.items.push(track.clone());
        self.ids.push(id);
        self.original.push(track);
        self.original_ids.push(id);
    }

    /// Inserts a track immediately after the current track.
    ///
    /// With no current track the new track becomes the first entry (or takes
    /// the place of the playing track that was removed from the queue).
    pub fn push_next(&mut self, track: TrackInfo) {
        let insert_at = match self.current {
            Some(index) if index < self.items.len() => index + 1,
            _ => self.resume_at.unwrap_or(0),
        };
        self.insert_entry(insert_at, track);
    }

    /// Inserts `track` at `index`, right after its predecessor in the
    /// unshuffled order too. Does not touch `current` / `resume_at`.
    fn insert_entry(&mut self, index: usize, track: TrackInfo) -> usize {
        let index = index.min(self.items.len());
        let original_index = match index.checked_sub(1) {
            Some(previous) => {
                let previous_id = self.ids[previous];
                self.original_ids
                    .iter()
                    .position(|&item| item == previous_id)
                    .map_or(self.original.len(), |position| position + 1)
            }
            None => 0,
        };
        let id = self.allocate_id();
        self.items.insert(index, track.clone());
        self.ids.insert(index, id);
        self.original.insert(original_index, track);
        self.original_ids.insert(original_index, id);
        index
    }

    /// Puts back an entry taken out by [`Self::remove_keep_playing`]. With
    /// `was_current`, it becomes the current track again if nothing else has
    /// started in the meantime.
    pub fn restore_removed(&mut self, index: usize, track: TrackInfo, was_current: bool) -> usize {
        let index = self.insert_entry(index, track);
        if let Some(current) = self.current {
            if index <= current {
                self.current = Some(current + 1);
            }
        } else if was_current {
            self.current = Some(index);
            self.resume_at = None;
        } else if let Some(next) = self.resume_at
            && index < next
        {
            self.resume_at = Some(next + 1);
        }
        index
    }

    /// Selects the track at `index`, returning it when the index is valid.
    pub fn select(&mut self, index: usize) -> Option<&TrackInfo> {
        if index < self.items.len() {
            self.set_current(index)
        } else {
            None
        }
    }

    fn set_current(&mut self, index: usize) -> Option<&TrackInfo> {
        self.current = Some(index);
        self.resume_at = None;
        self.current()
    }

    /// The track that [`Queue::advance_auto`] would play next, without
    /// changing the queue.
    pub fn peek_next(&self) -> Option<&TrackInfo> {
        self.auto_next_index()
            .and_then(|index| self.items.get(index))
    }

    /// Advances after a track ended naturally, respecting the repeat mode.
    pub fn advance_auto(&mut self) -> Option<&TrackInfo> {
        let next = self.auto_next_index()?;
        self.set_current(next)
    }

    /// Skips to the next track on an explicit user action.
    ///
    /// Unlike [`Queue::advance_auto`], this ignores [`RepeatMode::One`] and
    /// only wraps around in [`RepeatMode::All`].
    pub fn next_manual(&mut self) -> Option<&TrackInfo> {
        let Some(current) = self.current else {
            let next = self.next_after_removed()?;
            return self.set_current(next);
        };
        if current + 1 < self.items.len() {
            self.current = Some(current + 1);
            self.current()
        } else if self.repeat == RepeatMode::All && !self.items.is_empty() {
            self.current = Some(0);
            self.current()
        } else {
            None
        }
    }

    /// Moves to the previous track on an explicit user action.
    ///
    /// Wraps to the last track in [`RepeatMode::All`]; at the start of the
    /// queue in other modes the selection stays put and `None` is returned.
    pub fn prev(&mut self) -> Option<&TrackInfo> {
        let Some(current) = self.current else {
            let previous = self.resume_at?.checked_sub(1)?;
            return self.select(previous);
        };
        if current > 0 {
            self.current = Some(current - 1);
            self.current()
        } else if self.repeat == RepeatMode::All && !self.items.is_empty() {
            self.current = Some(self.items.len() - 1);
            self.current()
        } else {
            None
        }
    }

    /// Removes the track at `index`, adjusting the current selection.
    ///
    /// When the current track is removed the next track becomes current; if it
    /// was the last entry, the previous track is selected instead. Removing
    /// the only track clears the current selection.
    pub fn remove(&mut self, index: usize) -> Option<TrackInfo> {
        if index >= self.items.len() {
            return None;
        }

        let track = self.items.remove(index);
        let removed_id = self.ids.remove(index);
        if let Some(position) = self
            .original_ids
            .iter()
            .position(|&item| item == removed_id)
        {
            self.original_ids.remove(position);
            self.original.remove(position);
        }

        if let Some(current) = self.current {
            if index < current {
                self.current = Some(current - 1);
            } else if index == current {
                self.current = if self.items.is_empty() {
                    None
                } else {
                    Some(index.min(self.items.len() - 1))
                };
            }
        }

        Some(track)
    }

    /// Like [`Self::remove`], but removing the current track leaves the queue
    /// without one: the track keeps playing and the entry that followed it is
    /// what comes next. Returns the track and whether it was the current one.
    pub fn remove_keep_playing(&mut self, index: usize) -> Option<(TrackInfo, bool)> {
        let was_current = self.current == Some(index);
        let track = self.remove(index)?;
        if was_current {
            self.current = None;
            self.resume_at = Some(index);
        } else if let Some(next) = self.resume_at
            && index < next
        {
            self.resume_at = Some(next - 1);
        }
        Some((track, was_current))
    }

    /// Moves the entry at `from` to `to`, keeping the current track selected.
    ///
    /// Returns `false` when either index is out of bounds.
    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        if from >= self.items.len() || to >= self.items.len() {
            return false;
        }
        if from == to {
            return true;
        }

        let current_id = self.current.and_then(|index| self.ids.get(index).copied());
        let track = self.items.remove(from);
        let id = self.ids.remove(from);
        self.items.insert(to, track);
        self.ids.insert(to, id);

        if !self.shuffle {
            let original_track = self.original.remove(from);
            let original_id = self.original_ids.remove(from);
            self.original.insert(to, original_track);
            self.original_ids.insert(to, original_id);
        }

        if let Some(id) = current_id {
            self.current = self.ids.iter().position(|&item| item == id);
        }

        true
    }

    /// Empties the queue while its current track keeps playing: tracks added
    /// afterwards play once it ends.
    pub fn clear_keep_playing(&mut self) {
        let was_playing = self.current.is_some() || self.resume_at.is_some();
        self.clear();
        self.resume_at = was_playing.then_some(0);
    }

    /// Undoes [`Self::clear_keep_playing`]: `cleared` comes back, followed by
    /// whatever was queued since. A track started since stays the current one.
    pub fn restore_cleared(&mut self, mut cleared: Queue) {
        let offset = cleared.len();
        let started_since = self.current.map(|index| offset + index);
        for track in std::mem::take(&mut self.items) {
            cleared.push(track);
        }
        if let Some(index) = started_since {
            cleared.set_current(index);
        }
        cleared.repeat = self.repeat;
        *self = cleared;
    }

    /// Contents to save for the next session.
    pub fn snapshot(&self) -> QueueSnapshot {
        QueueSnapshot {
            items: self.items.clone(),
            original_order: self
                .original_ids
                .iter()
                .filter_map(|id| self.ids.iter().position(|item| item == id))
                .collect(),
            current: self.current,
        }
    }

    /// Restores a saved queue; repeat stays as set. An inconsistent
    /// `original_order` falls back to the playback order.
    pub fn restore(&mut self, snapshot: QueueSnapshot, shuffle: bool) {
        let QueueSnapshot {
            items,
            original_order,
            current,
        } = snapshot;
        self.set_tracks(items, 0);
        self.current = current.filter(|&index| index < self.items.len());
        let mut sorted = original_order.clone();
        sorted.sort_unstable();
        if shuffle && sorted.iter().copied().eq(0..self.items.len()) {
            self.original = original_order
                .iter()
                .map(|&i| self.items[i].clone())
                .collect();
            self.original_ids = original_order.iter().map(|&i| self.ids[i]).collect();
        }
        self.shuffle = shuffle;
    }

    /// Removes every track from the queue.
    pub fn clear(&mut self) {
        self.resume_at = None;
        self.items.clear();
        self.ids.clear();
        self.original.clear();
        self.original_ids.clear();
        self.current = None;
    }

    /// Index that natural playback should move to next, if any.
    fn auto_next_index(&self) -> Option<usize> {
        let Some(current) = self.current else {
            return self.next_after_removed();
        };
        match self.repeat {
            RepeatMode::One => Some(current),
            RepeatMode::All => {
                if current + 1 < self.items.len() {
                    Some(current + 1)
                } else if self.items.is_empty() {
                    None
                } else {
                    Some(0)
                }
            }
            RepeatMode::Off => {
                if current + 1 < self.items.len() {
                    Some(current + 1)
                } else {
                    None
                }
            }
        }
    }

    /// What follows a playing track that is no longer in the queue.
    fn next_after_removed(&self) -> Option<usize> {
        let next = self.resume_at?;
        if next < self.items.len() {
            Some(next)
        } else {
            (self.repeat == RepeatMode::All && !self.items.is_empty()).then_some(0)
        }
    }

    fn position_of(&self, id: u64) -> Option<usize> {
        self.ids.iter().position(|&item| item == id)
    }

    fn allocate_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    /// Moves the current track to the front and shuffles the rest behind it.
    fn shuffle_after_current(&mut self, seed: u64) {
        let mut rest = 0;
        if let Some(current) = self.current.filter(|&index| index < self.items.len()) {
            self.items[..=current].rotate_right(1);
            self.ids[..=current].rotate_right(1);
            self.current = Some(0);
            rest = 1;
        } else if self.resume_at.is_some() {
            self.resume_at = Some(0);
        }

        let before = self.ids[rest..].to_vec();
        // The same seed gives the same permutation, so ids follow their items.
        shuffle_slice(&mut self.items[rest..], seed);
        shuffle_slice(&mut self.ids[rest..], seed);

        // In a tiny queue the shuffle may change nothing: rotate, so that
        // turning it on always has a visible effect.
        if before.len() > 1 && self.ids[rest..] == before {
            self.items[rest..].rotate_left(1);
            self.ids[rest..].rotate_left(1);
        }
    }
}

/// Time-based seed for [`Queue::set_shuffle`].
fn system_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64 ^ duration.as_secs().rotate_left(32))
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
}

/// Fisher-Yates shuffle driven by splitmix64.
fn shuffle_slice<T>(items: &mut [T], seed: u64) {
    let mut state = seed;
    for index in (1..items.len()).rev() {
        let bound = index as u64 + 1;
        let other = (splitmix64(&mut state) % bound) as usize;
        items.swap(index, other);
    }
}

/// One splitmix64 step.
fn splitmix64(state: &mut u64) -> u64 {
    *state = (*state).wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TrackRef;

    fn track(title: &str) -> TrackInfo {
        TrackInfo::new(TrackRef::YouTube(title.to_string()), title)
    }

    fn tracks(titles: &[&str]) -> Vec<TrackInfo> {
        titles.iter().map(|title| track(title)).collect()
    }

    fn assert_titles(queue: &Queue, expected: &[&str]) {
        let actual: Vec<&str> = queue
            .items()
            .iter()
            .map(|track| track.title.as_str())
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn set_tracks_advance_auto_and_peek_next_respect_repeat_modes() {
        let mut queue = Queue::new();
        assert!(queue.set_tracks(tracks(&["a", "b", "c"]), 0).is_some());
        assert_eq!(queue.current().unwrap().title, "a");
        assert_eq!(queue.current_index(), Some(0));

        // Off: play through and stop at the end.
        assert_eq!(queue.peek_next().unwrap().title, "b");
        assert_eq!(queue.advance_auto().unwrap().title, "b");
        assert_eq!(queue.peek_next().unwrap().title, "c");
        assert_eq!(queue.advance_auto().unwrap().title, "c");
        assert_eq!(queue.peek_next(), None);
        assert_eq!(queue.advance_auto(), None);
        assert_eq!(queue.current().unwrap().title, "c");

        // All: wrap from the last track to the first.
        queue.set_repeat(RepeatMode::All);
        assert_eq!(queue.peek_next().unwrap().title, "a");
        assert_eq!(queue.advance_auto().unwrap().title, "a");
        assert_eq!(queue.current_index(), Some(0));

        // One: keep returning the current track, even at the end.
        queue.select(2).unwrap();
        queue.set_repeat(RepeatMode::One);
        assert_eq!(queue.peek_next().unwrap().title, "c");
        assert_eq!(queue.advance_auto().unwrap().title, "c");
        assert_eq!(queue.current_index(), Some(2));
    }

    #[test]
    fn next_manual_skips_current_track_even_in_repeat_one() {
        let mut queue = Queue::new();
        queue.set_tracks(tracks(&["a", "b", "c"]), 1);
        queue.set_repeat(RepeatMode::One);

        assert_eq!(queue.next_manual().unwrap().title, "c");
        assert_eq!(queue.current_index(), Some(2));

        // At the end, One does not wrap on a manual skip.
        assert_eq!(queue.next_manual(), None);
        assert_eq!(queue.current().unwrap().title, "c");

        // All wraps on a manual skip.
        queue.set_repeat(RepeatMode::All);
        assert_eq!(queue.next_manual().unwrap().title, "a");
        assert_eq!(queue.current_index(), Some(0));
    }

    #[test]
    fn prev_wraps_only_in_repeat_all() {
        let mut queue = Queue::new();
        queue.set_tracks(tracks(&["a", "b", "c"]), 1);

        // Off: move back normally, then stay at the first track.
        assert_eq!(queue.prev().unwrap().title, "a");
        assert_eq!(queue.current_index(), Some(0));
        assert_eq!(queue.prev(), None);
        assert_eq!(queue.current().unwrap().title, "a");

        // All: wrap from the first track to the last.
        queue.set_repeat(RepeatMode::All);
        assert_eq!(queue.prev().unwrap().title, "c");
        assert_eq!(queue.current_index(), Some(2));
        assert_eq!(queue.prev().unwrap().title, "b");

        // One behaves like Off for manual previous.
        queue.select(0).unwrap();
        queue.set_repeat(RepeatMode::One);
        assert_eq!(queue.prev(), None);
        assert_eq!(queue.current().unwrap().title, "a");
    }

    #[test]
    fn push_and_push_next_keep_current_and_insert_immediately_after_it() {
        let mut queue = Queue::new();
        queue.set_tracks(tracks(&["a", "b"]), 0);

        queue.push(track("c"));
        assert_eq!(queue.current().unwrap().title, "a");
        assert_titles(&queue, &["a", "b", "c"]);

        queue.push_next(track("d"));
        assert_eq!(queue.current().unwrap().title, "a");
        assert_eq!(queue.peek_next().unwrap().title, "d");
        assert_titles(&queue, &["a", "d", "b", "c"]);

        queue.select(2).unwrap();
        queue.push_next(track("e"));
        assert_eq!(queue.current().unwrap().title, "b");
        assert_eq!(queue.peek_next().unwrap().title, "e");
        assert_titles(&queue, &["a", "d", "b", "e", "c"]);
    }

    #[test]
    fn push_does_not_auto_start_an_empty_queue() {
        let mut queue = Queue::new();
        queue.push(track("a"));
        assert_eq!(queue.current(), None);
        assert_eq!(queue.current_index(), None);

        queue.push_next(track("b"));
        assert_eq!(queue.current(), None);
        assert_titles(&queue, &["b", "a"]);

        assert_eq!(queue.select(0).unwrap().title, "b");
        assert_eq!(queue.current_index(), Some(0));
    }

    #[test]
    fn seeded_shuffle_preserves_current_and_restores_original_order() {
        let original = tracks(&["a", "b", "c", "d", "e"]);
        let mut queue = Queue::new();
        queue.set_tracks(original.clone(), 2);
        let playing = queue.current().unwrap().clone();

        queue.set_shuffle_with_seed(true, 42);
        assert!(queue.shuffle());
        assert_eq!(queue.current().unwrap(), &playing);
        assert_eq!(queue.current_index(), Some(0));
        assert_ne!(queue.items(), original.as_slice());

        // The same seed produces the same order.
        let mut other = Queue::new();
        other.set_tracks(original.clone(), 2);
        other.set_shuffle_with_seed(true, 42);
        assert_eq!(queue.items(), other.items());

        queue.set_shuffle_with_seed(false, 42);
        assert!(!queue.shuffle());
        assert_eq!(queue.items(), original.as_slice());
        assert_eq!(queue.current().unwrap(), &playing);
        assert_eq!(queue.current_index(), Some(2));
    }

    #[test]
    fn remove_adjusts_current_before_at_after_and_last_remaining() {
        let mut queue = Queue::new();
        queue.set_tracks(tracks(&["a", "b", "c", "d"]), 1);
        assert_eq!(queue.current().unwrap().title, "b");

        // After the current track: current is unchanged.
        assert_eq!(queue.remove(2).unwrap().title, "c");
        assert_eq!(queue.current().unwrap().title, "b");
        assert_eq!(queue.current_index(), Some(1));

        // Before the current track: current shifts left but stays the same.
        assert_eq!(queue.remove(0).unwrap().title, "a");
        assert_eq!(queue.current().unwrap().title, "b");
        assert_eq!(queue.current_index(), Some(0));

        // At the current track: the next track becomes current.
        assert_eq!(queue.remove(0).unwrap().title, "b");
        assert_eq!(queue.current().unwrap().title, "d");
        assert_eq!(queue.current_index(), Some(0));

        // Last remaining item: the queue is empty and has no current track.
        assert_eq!(queue.remove(0).unwrap().title, "d");
        assert!(queue.is_empty());
        assert_eq!(queue.current(), None);
        assert_eq!(queue.current_index(), None);
        assert_eq!(queue.remove(0), None);
    }

    #[test]
    fn removing_current_last_track_selects_previous() {
        let mut queue = Queue::new();
        queue.set_tracks(tracks(&["a", "b"]), 1);

        assert_eq!(queue.remove(1).unwrap().title, "b");
        assert_eq!(queue.current().unwrap().title, "a");
        assert_eq!(queue.current_index(), Some(0));
    }

    #[test]
    fn move_item_keeps_current_track_selected_in_both_directions() {
        let mut queue = Queue::new();
        queue.set_tracks(tracks(&["a", "b", "c", "d"]), 1);
        assert_eq!(queue.current().unwrap().title, "b");

        // Move forward.
        assert!(queue.move_item(1, 3));
        assert_titles(&queue, &["a", "c", "d", "b"]);
        assert_eq!(queue.current().unwrap().title, "b");
        assert_eq!(queue.current_index(), Some(3));

        // Move backward.
        assert!(queue.move_item(3, 0));
        assert_titles(&queue, &["b", "a", "c", "d"]);
        assert_eq!(queue.current().unwrap().title, "b");
        assert_eq!(queue.current_index(), Some(0));

        // Out-of-bounds moves are rejected without changing anything.
        assert!(!queue.move_item(0, 9));
        assert_titles(&queue, &["b", "a", "c", "d"]);
    }

    #[test]
    fn cycle_repeat_and_clear() {
        let mut queue = Queue::new();
        assert_eq!(queue.repeat(), RepeatMode::Off);
        assert_eq!(queue.cycle_repeat(), RepeatMode::All);
        assert_eq!(queue.cycle_repeat(), RepeatMode::One);
        assert_eq!(queue.cycle_repeat(), RepeatMode::Off);

        queue.set_tracks(tracks(&["a", "b"]), 0);
        queue.clear();
        assert!(queue.is_empty());
        assert_eq!(queue.current(), None);
        assert_eq!(queue.items(), &[]);
    }

    #[test]
    fn set_tracks_shuffled_enables_shuffle_and_preserves_original_order() {
        let mut queue = Queue::new();
        let list = tracks(&["a", "b", "c", "d", "e"]);
        let picked = queue
            .set_tracks_shuffled_with_seed(list, 42)
            .expect("picked track")
            .title
            .clone();
        assert!(queue.shuffle());
        assert_eq!(queue.len(), 5);
        assert_eq!(queue.current().unwrap().title, picked);

        // Turning shuffle off restores original order while staying on the same track.
        queue.set_shuffle(false);
        assert_titles(&queue, &["a", "b", "c", "d", "e"]);
        assert_eq!(queue.current().unwrap().title, picked);
    }

    fn named(titles: &[&str]) -> Vec<TrackInfo> {
        titles
            .iter()
            .map(|t| TrackInfo::new(crate::types::TrackRef::YouTube((*t).into()), *t))
            .collect()
    }

    fn titles(queue: &Queue) -> Vec<&str> {
        queue.items().iter().map(|t| t.title.as_str()).collect()
    }

    #[test]
    fn removing_the_playing_track_does_not_skip_the_following_one() {
        let mut queue = Queue::new();
        queue.set_tracks(named(&["a", "b", "c"]), 0);
        let (removed, was_current) = queue.remove_keep_playing(0).unwrap();
        assert!(was_current && removed.title == "a");
        assert_eq!(queue.current_index(), None);
        assert_eq!(queue.peek_next().unwrap().title, "b");
        assert_eq!(queue.next_manual().unwrap().title, "b");
        assert_eq!(queue.advance_auto().unwrap().title, "c");

        // Undo while "a" is still playing makes it current again.
        queue.set_tracks(named(&["a", "b", "c"]), 1);
        queue.remove_keep_playing(1);
        queue.push_next(named(&["x"]).remove(0));
        assert_eq!(titles(&queue), ["a", "x", "c"]);
        assert_eq!(queue.restore_removed(1, named(&["b"]).remove(0), true), 1);
        assert_eq!(titles(&queue), ["a", "b", "x", "c"]);
        assert_eq!(queue.current().unwrap().title, "b");

        // Undo after moving on keeps the new current track.
        queue.remove_keep_playing(0);
        queue.next_manual();
        queue.restore_removed(0, named(&["a"]).remove(0), false);
        assert_eq!(queue.current().unwrap().title, "x");
    }

    #[test]
    fn cleared_queue_plays_later_additions_and_can_be_restored() {
        let mut queue = Queue::new();
        queue.set_tracks(named(&["a", "b"]), 0);
        let before = queue.clone();
        queue.clear_keep_playing();
        assert_eq!(queue.peek_next(), None);
        queue.push(named(&["new"]).remove(0));
        assert_eq!(queue.peek_next().unwrap().title, "new");

        let mut untouched = queue.clone();
        untouched.restore_cleared(before.clone());
        assert_eq!(titles(&untouched), ["a", "b", "new"]);
        assert_eq!(untouched.current().unwrap().title, "a");

        queue.next_manual();
        queue.restore_cleared(before);
        assert_eq!(queue.current().unwrap().title, "new");
    }

    #[test]
    fn snapshot_round_trip_keeps_shuffle_reversible() {
        let mut queue = Queue::new();
        queue.set_tracks(named(&["a", "b", "c", "d"]), 1);
        queue.set_shuffle_with_seed(true, 7);
        let shuffled: Vec<String> = titles(&queue).iter().map(|t| t.to_string()).collect();

        let mut restored = Queue::new();
        restored.restore(queue.snapshot(), queue.shuffle());
        assert_eq!(titles(&restored), shuffled);
        assert_eq!(restored.current().unwrap().title, "b");
        restored.set_shuffle(false);
        assert_eq!(titles(&restored), ["a", "b", "c", "d"]);
        assert_eq!(restored.current().unwrap().title, "b");

        let mut bad = queue.snapshot();
        bad.original_order = vec![0, 0, 9];
        bad.current = Some(99);
        restored.restore(bad, true);
        assert_eq!(restored.current(), None);
        restored.set_shuffle(false);
        assert_eq!(restored.len(), 4);
    }

    /// Plays the queue to its end and returns the titles in playback order.
    fn play_through(queue: &mut Queue) -> Vec<String> {
        let mut played: Vec<String> = queue
            .current()
            .map(|t| t.title.clone())
            .into_iter()
            .collect();
        while let Some(next) = queue.advance_auto() {
            played.push(next.title.clone());
        }
        played
    }

    #[test]
    fn shuffled_queue_plays_every_track_once() {
        let names = ["a", "b", "c", "d", "e", "f", "g"];
        for seed in 0..50 {
            let mut queue = Queue::new();
            queue.set_tracks_shuffled_with_seed(tracks(&names), seed);
            let mut played = play_through(&mut queue);
            played.sort();
            assert_eq!(played, names, "seed {seed}");
        }
    }

    #[test]
    fn enabling_shuffle_midway_still_reaches_the_other_tracks() {
        let names = ["a", "b", "c", "d", "e"];
        let mut queue = Queue::new();
        queue.set_tracks(tracks(&names), 3);
        queue.set_shuffle_with_seed(true, 7);
        let mut played = play_through(&mut queue);
        assert_eq!(played[0], "d", "the playing track is not interrupted");
        played.sort();
        assert_eq!(played, names);
    }

    #[test]
    fn shuffle_off_after_removing_the_playing_track_keeps_what_comes_next() {
        let mut queue = Queue::new();
        queue.set_tracks(tracks(&["a", "b", "c", "d", "e"]), 0);
        queue.set_shuffle_with_seed(true, 3);
        queue.remove_keep_playing(0);
        let next = queue.peek_next().unwrap().title.clone();
        queue.set_shuffle(false);
        assert_eq!(queue.peek_next().unwrap().title, next);
    }
}
