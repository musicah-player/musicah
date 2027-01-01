//! One line of a list for each kind of item.

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem};

use crate::catalog::{SharedSong, is_soundcloud_preview};
use crate::i18n::Text;
use crate::library::AlbumInfo;
use crate::source::identify::is_audio_name;
use crate::types::{TrackInfo, TrackRef, format_duration};

use super::style::{ACCENT, MUTED, PLAYING, SECONDARY, bold};
use super::text::{format_count_short, text_width, truncate_chars};

/// Distinctive symbol shown on online tracks that have a verified offline copy
/// on disk (kept as a single constant so the glyph can be swapped easily).
pub const DOWNLOADED_SYMBOL: &str = "↓";

/// Narrower lists leave the room of the online plays to the titles.
const PLAYS_MIN_WIDTH: usize = 80;

/// Symbol shown while a track is queued or actively downloading.
pub const DOWNLOADING_SYMBOL: &str = "⇣";

/// Symbol of a song that is still to be found.
const PENDING_SYMBOL: &str = "◌";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DownloadMark {
    None,
    Pending,
    Downloaded,
}

/// What a track row says besides the track itself.
pub(super) struct TrackMarks {
    pub(super) favorite: bool,
    pub(super) download: DownloadMark,
    pub(super) playing: bool,
}

/// The mark before the selected row, also when its pane is not the focused one.
pub(super) fn selection_prefix(is_sel: bool, active: bool) -> Span<'static> {
    if is_sel && active {
        Span::styled("▎ ", ACCENT)
    } else if is_sel {
        Span::styled("▸ ", MUTED)
    } else {
        Span::raw("  ")
    }
}

/// Draws a list of `count` rows around the selected one. Only the rows that fit
/// are built, so the cost does not depend on how long the list is.
pub(super) fn draw_rows(
    frame: &mut Frame<'_>,
    area: Rect,
    count: usize,
    selected: usize,
    row: impl Fn(usize, bool) -> ListItem<'static>,
) {
    draw_rows_and_more(frame, area, count, 0, selected, row);
}

/// Like [`draw_rows`], with `more` rows after them that cannot be selected. Some
/// are in sight also from the last one that can.
pub(super) fn draw_rows_and_more(
    frame: &mut Frame<'_>,
    area: Rect,
    count: usize,
    more: usize,
    selected: usize,
    row: impl Fn(usize, bool) -> ListItem<'static>,
) {
    let selected = selected.min(count.saturating_sub(1));
    let height = usize::from(area.height);
    let last = selected + more.min(height / 2);
    let rows = visible_rows(count + more, last, height);
    let items = rows.map(|i| row(i, i == selected));
    frame.render_widget(List::new(items), area);
}

/// The rows to show so that the selected one is on screen: the first ones as
/// long as it is among them, then the ones that end with it.
fn visible_rows(count: usize, selected: usize, height: usize) -> Range<usize> {
    let first = (selected + 1).saturating_sub(height);
    first..(first + height).min(count)
}

/// A name with a dim right-aligned detail (artists, "Show all" rows).
pub(super) fn format_artist_row(
    name: &str,
    detail: &str,
    list_w: usize,
    is_sel: bool,
    active: bool,
) -> ListItem<'static> {
    let name_style = if is_sel && active {
        bold(ACCENT)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    };
    let detail_len = text_width(detail);
    let name_disp = truncate_chars(name, list_w.saturating_sub(detail_len + 6).max(4));
    let gap = list_w.saturating_sub(2 + text_width(&name_disp) + detail_len + 1);
    ListItem::new(Line::from(vec![
        selection_prefix(is_sel, active),
        Span::styled(name_disp, name_style),
        Span::raw(" ".repeat(gap)),
        Span::styled(detail.to_string(), MUTED),
        Span::raw(" "),
    ]))
}

/// An album row: `★ Title — Artist          year · N tracks`.
pub(super) fn format_album_row(
    info: &AlbumInfo,
    list_w: usize,
    is_sel: bool,
    active: bool,
    t: &Text,
) -> ListItem<'static> {
    let prefix = selection_prefix(is_sel, active);
    let star = if info.saved { "★ " } else { "  " };
    let artist = info.artist.as_deref().unwrap_or(t.unknown_artist);
    let right = info.year.map(|year| year.to_string()).unwrap_or_default();
    let title_style = if is_sel && active {
        bold(ACCENT)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    };
    let avail = list_w.saturating_sub(text_width(&right) + 7);
    let combined_len = text_width(&info.title) + 3 + text_width(artist);
    let (t_disp, a_disp) = if combined_len <= avail {
        (info.title.clone(), format!(" — {artist}"))
    } else {
        let half = (avail * 55) / 100;
        let t_cut = truncate_chars(&info.title, half.max(6));
        let rem = avail.saturating_sub(text_width(&t_cut) + 3);
        let a_cut = if rem >= 4 {
            format!(" — {}", truncate_chars(artist, rem))
        } else {
            String::new()
        };
        (t_cut, a_cut)
    };
    let left_used = 4 + text_width(&t_disp) + text_width(&a_disp);
    let gap = list_w.saturating_sub(left_used + text_width(&right) + 1);
    ListItem::new(Line::from(vec![
        prefix,
        Span::styled(star, Color::Yellow),
        Span::styled(t_disp, title_style),
        Span::styled(a_disp, SECONDARY),
        Span::raw(" ".repeat(gap)),
        Span::styled(right, MUTED),
        Span::raw(" "),
    ]))
}

/// A song that is still to be found, for a playlist being imported.
pub(super) fn format_pending_row(song: &SharedSong, width: usize) -> ListItem<'static> {
    let right = format!(
        "{}  {PENDING_SYMBOL} ",
        song.duration.map(format_duration).unwrap_or_default()
    );
    let room = width.saturating_sub(text_width(&right) + 3);
    let name = truncate_chars(
        &format!("{} — {}", song.title, song.artists.join(", ")),
        room,
    );
    let gap = room.saturating_sub(text_width(&name)) + 1;
    let text = format!("  {name}{}{right}", " ".repeat(gap));
    ListItem::new(Line::styled(text, MUTED))
}

pub(super) fn format_track_row(
    track: &TrackInfo,
    width: usize,
    marks: &TrackMarks,
    is_selected: bool,
    pane_active: bool,
    t: &Text,
) -> ListItem<'static> {
    let prefix = selection_prefix(is_selected, pane_active);
    let plays = track
        .online_plays
        .filter(|_| width >= PLAYS_MIN_WIDTH)
        .map(|plays| format!("  {} ", format_count_short(plays, t)))
        .unwrap_or_default();

    let dur = track
        .duration
        .map(format_duration)
        .unwrap_or_else(|| "--:--".to_string());
    let (badge, badge_color) = track_quality_badge(track);
    let fav_str = if marks.favorite { "♥ " } else { "  " };
    let dl_span = match marks.download {
        DownloadMark::Downloaded => Span::styled(format!("{DOWNLOADED_SYMBOL} "), Color::Green),
        DownloadMark::Pending => Span::styled(format!("{DOWNLOADING_SYMBOL} "), Color::Yellow),
        DownloadMark::None => Span::raw("  "),
    };
    // Right cluster: "  1.2B ↓ ♥ 04:44    YTM " (fixed right-aligned columns!)
    let right_len = text_width(&plays) + 2 + 2 + dur.len() + 1 + 6 + 1;
    let avail_left = width.saturating_sub(right_len + 3);

    let artist = track.artist.as_deref().unwrap_or("");
    let album = track
        .album
        .as_deref()
        .filter(|al| !al.is_empty() && !al.eq_ignore_ascii_case(&track.title))
        .unwrap_or("");

    let mut remaining = avail_left;
    let title_disp = if artist.is_empty() {
        truncate_chars(&track.title, remaining)
    } else {
        let cap = (remaining * 52 / 100).max(12).min(remaining);
        truncate_chars(&track.title, cap)
    };
    remaining = remaining.saturating_sub(text_width(&title_disp));

    let artist_disp = if !artist.is_empty() && remaining >= 6 {
        let cap = if album.is_empty() {
            remaining.saturating_sub(3)
        } else {
            (remaining * 58 / 100).saturating_sub(3).max(6)
        };
        let cut = truncate_chars(artist, cap);
        let formatted = format!(" — {cut}");
        remaining = remaining.saturating_sub(text_width(&formatted));
        formatted
    } else {
        String::new()
    };

    let album_disp = if !album.is_empty() && remaining >= 6 {
        let cut = truncate_chars(album, remaining.saturating_sub(3));
        format!(" · {cut}")
    } else {
        String::new()
    };

    let left_used =
        2 + text_width(&title_disp) + text_width(&artist_disp) + text_width(&album_disp);
    let gap = width.saturating_sub(left_used + right_len);

    let title_style = if marks.playing {
        bold(PLAYING)
    } else if is_selected && pane_active {
        bold(ACCENT)
    } else if is_selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };

    let dur_style = if is_selected && pane_active {
        Style::default().fg(SECONDARY)
    } else {
        Style::default().fg(MUTED)
    };

    let mut spans = vec![prefix, Span::styled(title_disp, title_style)];
    if !artist_disp.is_empty() {
        spans.push(Span::styled(artist_disp, SECONDARY));
    }
    if !album_disp.is_empty() {
        spans.push(Span::styled(album_disp, MUTED));
    }
    spans.push(Span::raw(" ".repeat(gap)));
    spans.push(Span::styled(plays, MUTED));
    spans.push(dl_span);
    spans.push(Span::styled(fav_str, Color::Red));
    spans.push(Span::styled(format!("{dur} "), dur_style));
    spans.push(Span::styled(
        format!("{badge:>6}"),
        Style::default().fg(badge_color),
    ));
    spans.push(Span::raw(" "));

    ListItem::new(Line::from(spans))
}

pub(super) fn track_quality_badge(track: &TrackInfo) -> (Cow<'static, str>, Color) {
    let (badge, color) = match &track.track_ref {
        TrackRef::Local(path) => return (local_badge(path), Color::Green),
        TrackRef::YouTube(_) => ("YTM", Color::Cyan),
        TrackRef::SoundCloud(_) if is_soundcloud_preview(track) => ("SC 30s", Color::Yellow),
        TrackRef::SoundCloud(_) => ("SC", Color::Yellow),
        TrackRef::Http(_) => ("HTTP", Color::DarkGray),
    };
    (badge.into(), color)
}

/// The format, as the name of the file tells it.
fn local_badge(path: &Path) -> Cow<'static, str> {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if is_audio_name(path) && extension.len() <= 5 => {
            extension.to_uppercase().into()
        }
        _ => "LOC".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_rows_on_screen_are_built_and_the_selected_one_is_among_them() {
        assert_eq!(visible_rows(100, 0, 10), 0..10);
        assert_eq!(visible_rows(100, 9, 10), 0..10);
        assert_eq!(visible_rows(100, 10, 10), 1..11);
        assert_eq!(visible_rows(100, 99, 10), 90..100);
        assert_eq!(visible_rows(3, 2, 10), 0..3);
        assert!(visible_rows(3, 2, 0).is_empty());
        assert!(visible_rows(0, 0, 10).is_empty());
    }

    #[test]
    fn local_files_show_their_format() {
        assert_eq!(local_badge(Path::new("a/song.flac")), "FLAC");
        assert_eq!(local_badge(Path::new("a/song.Ape")), "APE");
        assert_eq!(local_badge(Path::new("a/song")), "LOC");
        assert_eq!(local_badge(Path::new("a/song.xyz")), "LOC");
    }
}
