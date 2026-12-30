//! Lyrics: the lines of a song, and when each one is sung.

mod loader;
mod lrclib;

use std::time::Duration;

pub use loader::{LyricsLoaded, LyricsLoader};

/// Lyrics that go on for longer than the track belong to another version of it.
const END_TOLERANCE: Duration = Duration::from_secs(2);
/// Where the singing begins and ends, in a track nothing is known about.
const GUESSED_START: f64 = 0.05;
const GUESSED_END: f64 = 0.97;
/// Even a short line takes some time: as many letters as these.
const LINE_WEIGHT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub at: Duration,
    /// Empty where there is only music.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    /// The times are not known: the lines are spread over the track.
    pub estimated: bool,
}

impl Lyrics {
    /// Reads lyrics in the LRC format, `[01:23.45] line`, or without times.
    /// `None` when there is nothing to show.
    pub fn parse(text: &str, duration: Option<Duration>) -> Option<Self> {
        let mut lines = timed_lines(text);
        let fits = |end: Duration| duration.is_none_or(|all| end <= all + END_TOLERANCE);
        if lines.last().is_some_and(|last| fits(last.at)) {
            return Some(Self {
                lines,
                estimated: false,
            });
        }
        if lines.is_empty() {
            lines = plain_lines(text);
        }
        lines.retain(|line| !line.text.is_empty());
        spread(&mut lines, duration?);
        (!lines.is_empty()).then_some(Self {
            lines,
            estimated: true,
        })
    }

    /// The line being sung, `None` before the first one.
    pub fn line_at(&self, position: Duration) -> Option<usize> {
        self.lines
            .partition_point(|line| line.at <= position)
            .checked_sub(1)
    }

    /// How long until the next line.
    pub fn until_next(&self, position: Duration) -> Option<Duration> {
        let next = self.lines.partition_point(|line| line.at <= position);
        Some(self.lines.get(next)?.at - position)
    }
}

/// The lines that have a time, in order. A line sung more than once may be
/// written only once, with all its times in front.
fn timed_lines(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for mut rest in text.lines().map(str::trim) {
        let mut times = Vec::new();
        while let Some((tag, after)) = rest
            .strip_prefix('[')
            .and_then(|tagged| tagged.split_once(']'))
            && let Some(time) = parse_time(tag)
        {
            times.push(time);
            rest = after.trim_start();
        }
        lines.extend(times.into_iter().map(|at| Line {
            at,
            text: clean(rest),
        }));
    }
    lines.sort_by_key(|line| line.at);
    lines.dedup_by(|b, a| a.text.is_empty() && b.text.is_empty());
    while lines.last().is_some_and(|line| line.text.is_empty()) {
        lines.pop();
    }
    lines
}

/// `01:23.45`, also without the fraction.
fn parse_time(tag: &str) -> Option<Duration> {
    let (minutes, seconds) = tag.split_once(':')?;
    let minutes: u32 = minutes.trim().parse().ok()?;
    let seconds: f64 = seconds.trim().parse().ok()?;
    let seconds = f64::from(minutes) * 60.0 + seconds;
    Duration::try_from_secs_f64(seconds).ok()
}

/// Without headings such as `[Chorus]`.
fn plain_lines(text: &str) -> Vec<Line> {
    text.lines()
        .map(clean)
        .filter(|line| !(line.starts_with('[') && line.ends_with(']')))
        .map(|text| Line {
            at: Duration::ZERO,
            text,
        })
        .collect()
}

/// They come from the network, and go to the terminal.
fn clean(line: &str) -> String {
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    line.trim().to_owned()
}

/// Gives each line a part of the track, longer for a longer line.
fn spread(lines: &mut [Line], duration: Duration) {
    let weight = |line: &Line| line.text.chars().count() + LINE_WEIGHT;
    let total: usize = lines.iter().map(weight).sum();
    let mut before = 0;
    for line in lines {
        let done = before as f64 / total as f64;
        line.at = duration.mul_f64(GUESSED_START + (GUESSED_END - GUESSED_START) * done);
        before += weight(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn texts(lyrics: &Lyrics) -> Vec<&str> {
        lyrics.lines.iter().map(|line| &*line.text).collect()
    }

    #[test]
    fn timed_lyrics_follow_the_position() {
        let text = "[ar: Vera Lune]\n[00:10.50] The rain draws a map\n[00:14]\n\
                    [00:15.00]\n[01:02.00][00:20.00] Last tram\n[01:10.00] \n";
        let lyrics = Lyrics::parse(text, Some(90 * SECOND)).unwrap();
        assert!(!lyrics.estimated);
        assert_eq!(
            texts(&lyrics),
            ["The rain draws a map", "", "Last tram", "Last tram"]
        );
        assert_eq!(lyrics.line_at(10 * SECOND), None);
        assert_eq!(lyrics.until_next(10 * SECOND), Some(SECOND / 2));
        assert_eq!(lyrics.line_at(11 * SECOND), Some(0));
        assert_eq!(lyrics.line_at(80 * SECOND), Some(3));
        assert_eq!(lyrics.until_next(80 * SECOND), None);
    }

    #[test]
    fn lines_without_times_are_spread_over_the_track() {
        let text = "[Verse 1]\nShort\n\nA line that takes a lot longer to sing\nEnd\n";
        let lyrics = Lyrics::parse(text, Some(100 * SECOND)).unwrap();
        assert!(lyrics.estimated);
        assert_eq!(lyrics.lines.len(), 3);
        let at = |i: usize| lyrics.lines[i].at;
        assert_eq!(at(0), 5 * SECOND);
        assert!(at(2) - at(1) > at(1) - at(0));
        assert!(at(2) < 97 * SECOND);
        assert_eq!(Lyrics::parse(text, None), None, "nothing to spread over");
        assert_eq!(Lyrics::parse(" \n", Some(SECOND)), None);
    }

    #[test]
    fn times_of_a_longer_version_are_not_used() {
        let text = "[00:05.00] One\n[02:00.00] Two";
        assert!(!Lyrics::parse(text, Some(119 * SECOND)).unwrap().estimated);
        let lyrics = Lyrics::parse(text, Some(60 * SECOND)).unwrap();
        assert!(lyrics.estimated);
        assert_eq!(texts(&lyrics), ["One", "Two"]);
        assert!(lyrics.lines[1].at < 60 * SECOND);
    }

    #[test]
    fn escape_sequences_do_not_reach_the_terminal() {
        let lyrics = Lyrics::parse("[00:01.00] a\u{1b}[31mb", None).unwrap();
        assert_eq!(texts(&lyrics), ["a[31mb"]);
    }
}
