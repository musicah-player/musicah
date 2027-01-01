//! The list of songs of a public Spotify playlist, without an account. Only names
//! and durations: the music comes from elsewhere.
//!
//! The page that Spotify makes for other websites has them in its code, but never
//! more than a hundred. The true page has them all, once its scripts have run:
//! that takes a browser, and some seconds.

use std::time::{Duration, Instant};
use std::{fmt, io, thread};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::browser::{self, Page};
use crate::error::{Error, Result};
use crate::json::text;
use crate::source::http::agent_with_timeout;

const TIMEOUT: Duration = Duration::from_secs(15);

/// The quick page shows no more than a hundred songs, may leave some out, and
/// does not say how many they are: with fewer than these it has them all.
const SURELY_ALL: usize = 80;

/// Longer playlists are cut here: looking for the songs takes minutes.
pub const MAX_SONGS: usize = 400;

/// As tall as the longest list, so that the page draws all of it at once.
const PAGE_HEIGHT: u32 = MAX_SONGS as u32 * 56 + 4000;
/// When to scroll a page that does not go on.
const STILL: Duration = Duration::from_millis(1000);
/// How long the page may go without a new song. In LibreWolf it stops for about
/// 15 seconds, then goes on.
const PATIENCE: Duration = Duration::from_secs(30);

/// Collects the rows drawn so far, and says how many they are and how many there
/// will be. The heading of the table counts as a row. Songs that cannot be named
/// here go away at the end, and the others change number.
const COLLECT: &str = "(() => {
  const size = grid => Number(grid.getAttribute('aria-rowcount')) || 0;
  const grids = [...document.querySelectorAll('[role=grid]')];
  const grid = grids.sort((a, b) => size(b) - size(a))[0];
  if (!grid || size(grid) < 2) return null;
  const total = size(grid) - 1;
  const rows = [...grid.querySelectorAll('[data-testid=tracklist-row]')];
  let all = window.musicah;
  if (all?.total !== total) all = window.musicah = { total, songs: new Map() };
  all.grid = grid;
  for (const row of rows) {
    const number = Number(row.closest('[aria-rowindex]')?.getAttribute('aria-rowindex'));
    if (number) all.songs.set(number, [
      row.querySelector('[data-testid=internal-track-link]')?.textContent || '',
      [...row.querySelectorAll('a[href^=\"/artist/\"]')].map(a => a.textContent),
      [...row.querySelectorAll('[role=gridcell]')].pop()?.textContent || '',
    ]);
  }
  return [all.songs.size, total];
})()";

/// Where the window cannot be as tall as the list: goes on from the last row that
/// is drawn, and from the last one of all back to the first.
const SCROLL: &str = "(() => {
  const { grid, total } = window.musicah;
  const last = [...grid.querySelectorAll('[aria-rowindex]')].at(-1);
  const end = Number(last?.getAttribute('aria-rowindex')) > total;
  (end ? grid : last)?.scrollIntoView({ block: 'start' });
})()";

const SONGS: &str = "[...window.musicah.songs].sort((a, b) => a[0] - b[0]).map(song => song[1])";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedPlaylist {
    pub name: String,
    pub songs: Vec<SharedSong>,
    /// How many songs the original has, if it is known. Some may not be here.
    pub total: Option<usize>,
}

/// What is known of a song, to look for it here.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct SharedSong {
    pub title: String,
    /// The main one first.
    pub artists: Vec<String>,
    pub duration: Option<Duration>,
}

impl fmt::Display for SharedSong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} · {}", self.title, self.artists.join(", "))
    }
}

/// The first songs, in half a second. `total` is known if they are all.
pub fn fetch_playlist(id: &str) -> Result<SharedPlaylist> {
    let page = agent_with_timeout(TIMEOUT)
        .get(format!("https://open.spotify.com/embed/playlist/{id}"))
        .header("User-Agent", "musicah")
        .call()
        .and_then(|mut response| response.body_mut().read_to_string())
        .map_err(|err| match err {
            ureq::Error::StatusCode(404) => not_found(),
            err => Error::from_request("spotify", err),
        })?;
    parse_page(&page)
}

/// All the songs, up to [`MAX_SONGS`], in about ten seconds. `progress` gets how
/// many are here and how many there are, and says whether to go on.
pub fn read_playlist(
    id: &str,
    mut progress: impl FnMut(usize, usize) -> bool,
) -> Result<SharedPlaylist> {
    let url = format!("https://open.spotify.com/playlist/{id}");
    browser::read(&url, PAGE_HEIGHT, |page| {
        let total = collect(page, &mut progress)?;
        Ok(SharedPlaylist {
            name: String::new(),
            songs: parse_rows(&page.eval(SONGS)?),
            total: Some(total),
        })
    })
}

/// Waits for all the rows, or as many as we take. Returns how many songs there are.
fn collect(page: &mut Page, progress: &mut impl FnMut(usize, usize) -> bool) -> Result<usize> {
    let mut last = (0, 0);
    let mut changed_at = Instant::now();
    let mut moved_at = changed_at;
    loop {
        let (here, total) = parse_count(&page.eval(COLLECT)?).unwrap_or_default();
        if (here, total) != last {
            last = (here, total);
            changed_at = Instant::now();
            moved_at = changed_at;
        }
        if !progress(here, total) {
            return Err(io::Error::from(io::ErrorKind::Interrupted).into());
        }
        if total > 0 && here >= total.min(MAX_SONGS) {
            return Ok(total);
        }
        if changed_at.elapsed() > PATIENCE {
            let message = format!("the page of Spotify stopped at {here} songs of {total}");
            return Err(Error::Media(message));
        }
        if here > 0 && moved_at.elapsed() > STILL {
            moved_at = Instant::now();
            page.eval(SCROLL)?;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn parse_count(count: &Value) -> Option<(usize, usize)> {
    let number = |i: usize| usize::try_from(count.get(i)?.as_u64()?).ok();
    Some((number(0)?, number(1)?))
}

fn parse_rows(rows: &Value) -> Vec<SharedSong> {
    let text = |value: &Value| clean(value.as_str().unwrap_or_default());
    let rows = rows.as_array().map(Vec::as_slice).unwrap_or_default();
    rows.iter()
        .take(MAX_SONGS)
        .map(|row| SharedSong {
            title: text(&row[0]),
            artists: row[1].as_array().into_iter().flatten().map(text).collect(),
            duration: parse_duration(&text(&row[2])),
        })
        .filter(|song| !song.title.is_empty())
        .collect()
}

/// "3:13", "1:02:03". Songs that cannot be played have "-:--".
fn parse_duration(text: &str) -> Option<Duration> {
    let seconds = text.split(':').try_fold(0u64, |total, part| {
        total.checked_mul(60)?.checked_add(part.parse().ok()?)
    })?;
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

fn not_found() -> Error {
    Error::Unavailable("spotify: no such public playlist".into())
}

fn parse_page(page: &str) -> Result<SharedPlaylist> {
    let changed = || Error::Media("the page of Spotify has changed".into());
    let data = page_data(page).ok_or_else(changed)?;
    let props = &data["props"]["pageProps"];
    if props["status"].as_u64() == Some(404) {
        return Err(not_found());
    }
    let playlist = &props["state"]["data"]["entity"];
    let songs = playlist["trackList"].as_array().ok_or_else(changed)?;
    Ok(SharedPlaylist {
        name: clean_text(playlist, "name").unwrap_or_else(|| "Spotify".into()),
        songs: songs.iter().filter_map(parse_song).collect(),
        total: (songs.len() < SURELY_ALL).then_some(songs.len()),
    })
}

/// The JSON that the page is made from.
fn page_data(page: &str) -> Option<Value> {
    let (_, rest) = page.split_once("id=\"__NEXT_DATA__\"")?;
    let (_, rest) = rest.split_once('>')?;
    let (json, _) = rest.split_once("</script>")?;
    serde_json::from_str(json).ok()
}

fn parse_song(song: &Value) -> Option<SharedSong> {
    // The comma between two artists has a special space after it, unlike the one
    // in "Earth, Wind & Fire".
    let artists = song["subtitle"].as_str().unwrap_or_default();
    let artists = artists.split(",\u{a0}").map(clean);
    Some(SharedSong {
        title: clean_text(song, "title")?,
        artists: artists.filter(|name| !name.is_empty()).collect(),
        duration: song["duration"]
            .as_u64()
            .filter(|millis| *millis > 0)
            .map(Duration::from_millis),
    })
}

fn clean_text(value: &Value, key: &str) -> Option<String> {
    text(value, key)
        .map(|text| clean(&text))
        .filter(|text| !text.is_empty())
}

/// It comes from the network, and goes to the terminal.
fn clean(text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(props: &str) -> String {
        format!(
            r#"<html><script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{props}}}}}</script></html>"#
        )
    }

    #[test]
    fn a_page_gives_the_songs_of_the_playlist() {
        let songs = r#"{"state":{"data":{"entity":{"name":"Night\u001b bus","trackList":[
            {"title":"Lantern - Remastered 2011","subtitle":"Vera Lune,\u00a0Nightbus","duration":170718},
            {"title":"Paper, Rain & Co","subtitle":"Paper, Rain & Co","duration":0},
            {"title":"","subtitle":"Nobody"}]}}}}"#;
        let playlist = parse_page(&page(songs)).unwrap();
        assert_eq!(playlist.name, "Night bus");
        assert_eq!(playlist.total, Some(3));
        let [first, second] = &playlist.songs[..] else {
            panic!("{playlist:?}");
        };
        assert_eq!(first.artists, ["Vera Lune", "Nightbus"]);
        assert_eq!(first.duration, Some(Duration::from_millis(170_718)));
        assert_eq!(second.artists, ["Paper, Rain & Co"]);
        assert_eq!(second.duration, None);
    }

    #[test]
    fn a_long_list_may_have_more_songs() {
        let song = r#"{"title":"Lantern","subtitle":"Vera Lune"}"#;
        let total = |count: usize| {
            let songs = vec![song; count].join(",");
            let props = format!(r#"{{"state":{{"data":{{"entity":{{"trackList":[{songs}]}}}}}}}}"#);
            parse_page(&page(&props)).unwrap().total
        };
        assert_eq!(total(79), Some(79));
        assert_eq!(total(80), None);
    }

    #[test]
    fn rows_give_the_songs_of_the_page() {
        let rows = serde_json::json!([
            ["Lantern", ["Vera Lune", "Nightbus"], "3:13"],
            ["", [], "-:--"],
            ["Harbour", ["Nightbus"], "1:02:03"],
        ]);
        let songs = parse_rows(&rows);
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[0].artists, ["Vera Lune", "Nightbus"]);
        assert_eq!(songs[0].duration, Some(Duration::from_secs(193)));
        assert_eq!(songs[1].duration, Some(Duration::from_secs(3723)));
        assert_eq!(parse_duration("-:--"), None);
        assert_eq!(parse_count(&serde_json::json!([24, 290])), Some((24, 290)));
        assert_eq!(parse_count(&Value::Null), None);
    }

    #[test]
    fn a_page_without_songs_says_why() {
        let missing = parse_page(&page(r#"{"status":404,"title":"Page not found"}"#));
        assert!(matches!(missing, Err(Error::Unavailable(_))), "{missing:?}");
        for other in [page(r#"{"state":{}}"#), "<html></html>".into()] {
            let changed = parse_page(&other);
            assert!(matches!(changed, Err(Error::Media(_))), "{changed:?}");
        }
    }
}
