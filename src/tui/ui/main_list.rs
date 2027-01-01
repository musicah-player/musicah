//! The list in the middle.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};

use crate::catalog::SharedSong;
use crate::engine::Status;
use crate::i18n::Text;
use crate::tui::sort::SortKey;
use crate::tui::state::{
    AlbumListKind, AppState, ArtistEntry, ArtistListKind, ArtistSection, MainView, Pane,
    TrackListKind,
};
use crate::types::{TrackInfo, TrackRef};

use super::meters::{MeterState, draw_meter_bar};
use super::now_playing::draw_now_playing;
use super::rows::{
    DownloadMark, TrackMarks, draw_rows, draw_rows_and_more, format_album_row, format_artist_row,
    format_pending_row, format_track_row,
};
use super::style::{MUTED, NOTICE, bold};
use super::text::truncate_chars;
use super::{draw_hrule, draw_section_header};

pub(super) fn draw_center_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    meters: &MeterState,
    t: &Text,
) {
    let show_meters = state.show_meters && area.height >= 12;
    let meter_rows = |rows| Constraint::Length(if show_meters { rows } else { 0 });
    let [playing, rule, list, meter_rule, meter] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(1),
        Constraint::Min(4),
        meter_rows(1),
        meter_rows(2),
    ])
    .areas(area);

    draw_now_playing(frame, playing, state, status, t);
    draw_hrule(frame, rule);
    draw_main_list(frame, list, state, status, t);
    if show_meters {
        draw_hrule(frame, meter_rule);
        draw_meter_bar(frame, meter, status, meters);
    }
}

fn draw_main_list(frame: &mut Frame<'_>, area: Rect, state: &AppState, status: &Status, t: &Text) {
    let [heading, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(2)]).areas(area);

    // Searches and page loads are announced where their result will show up.
    if let Some(busy) = state.busy_message() {
        let text = truncate_chars(&format!(" ⏳ {busy}"), heading.width as usize);
        frame.render_widget(Paragraph::new(Line::styled(text, bold(NOTICE))), heading);
    } else {
        let (title, right) = view_heading(state, t);
        let active = state.pane == Pane::Main;
        draw_section_header(frame, heading, &title.to_uppercase(), &right, active);
    }
    if state.main_view.is_empty() && pending_songs(state).is_empty() {
        let message = state.keymap.fill(&empty_view_message(state, t), t);
        draw_empty_message(frame, list, &message);
    } else {
        draw_main_rows(frame, list, state, status, t);
    }
}

fn download_mark(state: &AppState, track_ref: &TrackRef) -> DownloadMark {
    if state.is_downloading(track_ref) {
        DownloadMark::Pending
    } else if state.is_downloaded(track_ref) {
        DownloadMark::Downloaded
    } else {
        DownloadMark::None
    }
}

/// Title of the current main view, and the details on the right of it.
fn view_heading<'a>(state: &'a AppState, t: &Text) -> (&'a str, String) {
    match &state.main_view {
        MainView::TrackList {
            title, kind, rows, ..
        } => {
            let right = match kind {
                TrackListKind::Album(album) if album.saved => t.album_saved_badge.to_string(),
                TrackListKind::Album(_) => state.keymap.fill(t.album_save_hint, t),
                // The only news that comes to a list by itself.
                _ if matches!(&state.awaiting_soundcloud, Some((_, of)) if of == title) => {
                    format!("{} · SoundCloud…", rows.len())
                }
                TrackListKind::Playlist { id } => match state.imports.pending(*id) {
                    Some(import) => {
                        let done = import.total - import.songs.len();
                        let what = match state.imports.is_paused() {
                            true => t.import_paused,
                            false => t.import_going_on,
                        };
                        format!("{done}/{} · {what}", import.total)
                    }
                    None => rows.len().to_string(),
                },
                _ => rows.len().to_string(),
            };
            (title, format_view_meta_right(state, &right, true, t))
        }
        MainView::AlbumList { title, .. } | MainView::ArtistList { title, .. } => {
            let count = state.main_len().to_string();
            (title, format_view_meta_right(state, &count, false, t))
        }
        MainView::Artist { page, .. } => {
            let mut right = page.artist.subtitle.clone().unwrap_or_default();
            if state.offline_only {
                right = format!("{} · {right}", t.offline_only_badge);
            }
            (&page.artist.name, right)
        }
    }
}

/// The songs of the playlist on screen that are still to be found. They come after
/// the others, as they are looked for in order.
fn pending_songs(state: &AppState) -> Vec<&SharedSong> {
    let whole = state.view_filter.trim().is_empty() && !state.offline_only;
    state
        .current_playlist_id()
        .filter(|_| whole)
        .and_then(|id| state.imports.pending(id))
        .map(|import| import.songs.iter().map(|(_, song)| song).collect())
        .unwrap_or_default()
}

/// The rows of the current main view.
fn draw_main_rows(frame: &mut Frame<'_>, area: Rect, state: &AppState, status: &Status, t: &Text) {
    let active = state.pane == Pane::Main;
    let width = area.width as usize;
    let playing = status.track.as_ref().map(|track| &track.track_ref);
    let track_row = |track: &TrackInfo, selected| {
        let marks = TrackMarks {
            favorite: state.is_favorite(&track.track_ref),
            download: download_mark(state, &track.track_ref),
            playing: playing == Some(&track.track_ref),
        };
        format_track_row(track, width, &marks, selected, active, t)
    };
    match &state.main_view {
        MainView::TrackList { rows, .. } => {
            let pending = pending_songs(state);
            draw_rows_and_more(
                frame,
                area,
                rows.len(),
                pending.len(),
                state.main_selected,
                |i, selected| match rows.get(i) {
                    Some(row) => track_row(&row.info, selected),
                    None => format_pending_row(pending[i - rows.len()], width),
                },
            );
        }
        MainView::AlbumList { albums, .. } => {
            draw_rows(
                frame,
                area,
                albums.len(),
                state.main_selected,
                |i, selected| format_album_row(&albums[i], width, selected, active, t),
            );
        }
        MainView::ArtistList { artists, .. } => {
            draw_rows(
                frame,
                area,
                artists.len(),
                state.main_selected,
                |i, selected| {
                    let detail = artists[i].subtitle.as_deref().unwrap_or("");
                    format_artist_row(&artists[i].name, detail, width, selected, active)
                },
            );
        }
        MainView::Artist {
            entries, loading, ..
        } => {
            let mut items: Vec<ListItem<'_>> = Vec::with_capacity(entries.len() + 5);
            let mut selected_item = None;
            let mut current_section = None;
            for (i, entry) in entries.iter().enumerate() {
                let section = entry.section();
                if current_section != Some(section) {
                    if current_section.is_some() {
                        items.push(ListItem::new(Line::raw("")));
                    }
                    current_section = Some(section);
                    items.push(artist_section_heading(section, t));
                }
                let selected = i == state.main_selected.min(entries.len() - 1);
                if selected {
                    selected_item = Some(items.len());
                }
                items.push(match entry {
                    ArtistEntry::Song(track) => track_row(track, selected),
                    ArtistEntry::Album { info, .. } => {
                        format_album_row(info, width, selected, active, t)
                    }
                    ArtistEntry::ShowAll(section) => {
                        let label = if *loading == Some(*section) {
                            t.artist_loading
                        } else {
                            t.artist_show_all
                        };
                        format_artist_row(&format!("{label} →"), "", width, selected, active)
                    }
                });
            }
            let mut list_state = ListState::default().with_selected(selected_item);
            frame.render_stateful_widget(List::new(items), area, &mut list_state);
        }
    }
}

/// Why the current view is empty and what to do about it.
fn empty_view_message(state: &AppState, t: &Text) -> String {
    if !state.view_filter.trim().is_empty() {
        return t.empty_filtered.to_string();
    }
    match &state.main_view {
        MainView::TrackList { all_rows, .. } if !all_rows.is_empty() => t.empty_offline,
        MainView::Artist { .. } if state.offline_only => t.empty_offline,
        MainView::TrackList { kind, .. } => match kind {
            TrackListKind::Favorites => t.empty_favorites,
            TrackListKind::LocalFiles => {
                return t.empty_local.replace("{dir}", &state.music_dir);
            }
            TrackListKind::RecentlyPlayed | TrackListKind::MostPlayed => t.empty_history,
            TrackListKind::Playlist { .. } => t.empty_playlist,
            TrackListKind::Album(_) | TrackListKind::Results => t.empty_results,
        },
        MainView::AlbumList {
            kind: AlbumListKind::Saved,
            ..
        } => t.empty_albums,
        MainView::ArtistList {
            kind: ArtistListKind::Library,
            ..
        } => t.empty_artists,
        MainView::AlbumList { .. } | MainView::ArtistList { .. } | MainView::Artist { .. } => {
            t.empty_results
        }
    }
    .to_string()
}

pub(super) fn draw_empty_message(frame: &mut Frame<'_>, area: Rect, message: &str) {
    let padded = Rect::new(
        area.x.saturating_add(2),
        area.y,
        area.width.saturating_sub(4),
        area.height,
    );
    frame.render_widget(
        Paragraph::new(Line::styled(message.to_string(), MUTED)).wrap(Wrap { trim: true }),
        padded,
    );
}

/// Dim, letter-spaced section heading inside an artist page (not selectable).
fn artist_section_heading(section: ArtistSection, t: &Text) -> ListItem<'static> {
    let label = match section {
        ArtistSection::TopSongs => t.artist_top_songs,
        ArtistSection::Albums => t.artist_albums,
        ArtistSection::Singles => t.artist_singles,
    };
    ListItem::new(Line::from(vec![
        Span::raw("  "),
        Span::styled(label.to_uppercase(), bold(MUTED)),
    ]))
}

fn format_view_meta_right(state: &AppState, base: &str, include_offline: bool, t: &Text) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(spec) = state.current_sort()
        && spec.key != SortKey::Default
    {
        let is_album_list = matches!(state.main_view, MainView::AlbumList { .. });
        parts.push(format!(
            "{} {}",
            spec.key.label(is_album_list, t),
            spec.dir.arrow()
        ));
    }
    if include_offline && state.offline_only {
        parts.push(t.offline_only_badge.to_string());
    }
    let filter = state.view_filter.trim();
    if !filter.is_empty() {
        parts.push(format!(
            "{}: \"{}\"",
            t.filter_label,
            truncate_chars(filter, 16)
        ));
    }
    if !base.is_empty() {
        parts.push(base.to_string());
    }
    parts.join(" · ")
}
