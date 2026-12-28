//! One line of a list for each kind of item.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use crate::catalog::{is_lossless_local, is_soundcloud_preview};
use crate::i18n::Text;
use crate::library::AlbumInfo;
use crate::types::{TrackInfo, TrackRef};

use super::text::{format_mmss, text_width, truncate_chars};

/// Distinctive symbol shown on online tracks that have a verified offline copy
/// on disk (kept as a single constant so the glyph can be swapped easily).
pub const DOWNLOADED_SYMBOL: &str = "↓";

/// Symbol shown while a track is queued or actively downloading.
pub const DOWNLOADING_SYMBOL: &str = "⇣";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DownloadMark {
    None,
    Pending,
    Downloaded,
}

fn selection_prefix(is_sel: bool, active: bool) -> Span<'static> {
    if is_sel && active {
        Span::styled("▎ ", Style::default().fg(Color::Cyan))
    } else if is_sel {
        Span::styled("▸ ", Style::default().fg(Color::DarkGray))
    } else {
        Span::raw("  ")
    }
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
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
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
        Span::styled(detail.to_string(), Style::default().fg(Color::DarkGray)),
        Span::raw(" "),
    ]))
}

/// An album row: `★ Title — Artist          year · N tracks`.
pub(super) fn format_album_row(
    info: &AlbumInfo,
    track_count: Option<usize>,
    list_w: usize,
    is_sel: bool,
    active: bool,
    t: &Text,
) -> ListItem<'static> {
    let prefix = selection_prefix(is_sel, active);
    let star = if info.saved { "★ " } else { "  " };
    let artist = info.artist.as_deref().unwrap_or(t.unknown_artist);
    let right = match (info.year, track_count) {
        (Some(y), Some(n)) => format!("{y} · {}", t.tracks(n)),
        (Some(y), None) => y.to_string(),
        (None, Some(n)) => t.tracks(n),
        (None, None) => String::new(),
    };
    let title_style = if is_sel && active {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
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
        Span::styled(star, Style::default().fg(Color::Yellow)),
        Span::styled(t_disp, title_style),
        Span::styled(a_disp, Style::default().fg(Color::Gray)),
        Span::raw(" ".repeat(gap)),
        Span::styled(right, Style::default().fg(Color::DarkGray)),
        Span::raw(" "),
    ]))
}

pub(super) fn format_track_row_editorial(
    track: &TrackInfo,
    width: usize,
    is_fav: bool,
    dl_mark: DownloadMark,
    is_playing: bool,
    is_selected: bool,
    pane_active: bool,
) -> ListItem<'static> {
    let prefix = if is_selected && pane_active {
        Span::styled("▎ ", Style::default().fg(Color::Cyan))
    } else if is_selected {
        Span::styled("▸ ", Style::default().fg(Color::DarkGray))
    } else {
        Span::raw("  ")
    };

    let dur = track
        .duration
        .map(format_mmss)
        .unwrap_or_else(|| "--:--".to_string());
    let (badge, badge_color) = track_quality_badge(track);
    let fav_str = if is_fav { "♥ " } else { "  " };
    let dl_span = match dl_mark {
        DownloadMark::Downloaded => Span::styled(
            format!("{DOWNLOADED_SYMBOL} "),
            Style::default().fg(Color::Green),
        ),
        DownloadMark::Pending => Span::styled(
            format!("{DOWNLOADING_SYMBOL} "),
            Style::default().fg(Color::Yellow),
        ),
        DownloadMark::None => Span::raw("  "),
    };
    // Right cluster: "↓ ♥ 04:44    YTM " (fixed right-aligned column!)
    let right_len = 2 + 2 + dur.len() + 1 + 6 + 1;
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

    let title_style = if is_playing {
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD)
    } else if is_selected && pane_active {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else if is_selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };

    let dur_style = if is_selected && pane_active {
        Style::default().fg(Color::Gray)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let mut spans = vec![prefix, Span::styled(title_disp, title_style)];
    if !artist_disp.is_empty() {
        spans.push(Span::styled(artist_disp, Style::default().fg(Color::Gray)));
    }
    if !album_disp.is_empty() {
        spans.push(Span::styled(
            album_disp,
            Style::default().fg(Color::DarkGray),
        ));
    }
    spans.push(Span::raw(" ".repeat(gap)));
    spans.push(dl_span);
    spans.push(Span::styled(fav_str, Style::default().fg(Color::Red)));
    spans.push(Span::styled(format!("{dur} "), dur_style));
    spans.push(Span::styled(
        format!("{badge:>6}"),
        Style::default().fg(badge_color),
    ));
    spans.push(Span::raw(" "));

    ListItem::new(Line::from(spans))
}

pub(super) fn track_quality_badge(track: &TrackInfo) -> (&'static str, Color) {
    match &track.track_ref {
        TrackRef::Local(path) if is_lossless_local(path) => ("FLAC", Color::Green),
        TrackRef::Local(_) => ("LOC", Color::Green),
        TrackRef::YouTube(_) => ("YTM", Color::Cyan),
        TrackRef::SoundCloud(_) if is_soundcloud_preview(track) => ("SC 30s", Color::Yellow),
        TrackRef::SoundCloud(_) => ("SC", Color::Yellow),
        TrackRef::Http(_) => ("HTTP", Color::DarkGray),
    }
}
