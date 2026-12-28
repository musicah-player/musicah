//! The list in the middle.

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::engine::Status;
use crate::i18n::Text;
use crate::tui::sort::SortKey;
use crate::tui::state::{
    AlbumListKind, AppState, ArtistEntry, ArtistListKind, ArtistSection, MainView, Pane,
    TrackListKind,
};
use crate::types::TrackRef;

use super::meters::{MeterState, draw_meter_bar};
use super::now_playing::draw_now_playing;
use super::rows::{DownloadMark, format_album_row, format_artist_row, format_track_row_editorial};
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
    let constraints = if show_meters {
        vec![
            Constraint::Length(3), // Editorial Now Playing (no box)
            Constraint::Length(1), // Hairline divider
            Constraint::Min(4),    // Main track/album list
            Constraint::Length(1), // Hairline divider
            Constraint::Length(2), // Stereo VU + rolling loudness sparkline
        ]
    } else {
        vec![
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Min(4),
        ]
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    draw_now_playing(frame, chunks[0], state, status, t);
    draw_hrule(frame, chunks[1]);
    draw_main_list(frame, chunks[2], state, status, t);
    if show_meters {
        draw_hrule(frame, chunks[3]);
        draw_meter_bar(frame, chunks[4], status, meters);
    }
}

fn draw_main_list(frame: &mut Frame<'_>, area: Rect, state: &AppState, status: &Status, t: &Text) {
    let active = state.pane == Pane::Main;
    let playing_ref = status.track.as_ref().map(|tr| &tr.track_ref);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(2)])
        .split(area);

    let list_w = layout[1].width as usize;

    draw_main_rows(frame, &layout, list_w, state, playing_ref, active, t);
    // Searches and page loads are announced where their result will show up.
    if let Some(busy) = state.busy_message() {
        let text = truncate_chars(&format!(" ⏳ {busy}"), layout[0].width as usize);
        frame.render_widget(Clear, layout[0]);
        frame.render_widget(
            Paragraph::new(Line::styled(
                text,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
            layout[0],
        );
    }
}

/// The heading and rows of the current main view.
fn draw_main_rows(
    frame: &mut Frame<'_>,
    layout: &[Rect],
    list_w: usize,
    state: &AppState,
    playing_ref: Option<&TrackRef>,
    active: bool,
    t: &Text,
) {
    match &state.main_view {
        MainView::TrackList {
            title,
            kind,
            rows: track_rows,
            ..
        } => {
            let base_right = if let TrackListKind::Album(al) = kind {
                if al.saved {
                    t.album_saved_badge.to_string()
                } else {
                    t.album_save_hint.to_string()
                }
            } else {
                track_rows.len().to_string()
            };
            let right_hdr = format_view_meta_right(state, &base_right, true, t);
            draw_section_header(frame, layout[0], &title.to_uppercase(), &right_hdr, active);

            if track_rows.is_empty() {
                draw_empty_message(frame, layout[1], &empty_view_message(state, t));
                return;
            }
            let items: Vec<ListItem<'_>> = {
                let sel_idx = state.main_selected.min(track_rows.len() - 1);
                track_rows
                    .iter()
                    .map(|row| &row.info)
                    .enumerate()
                    .map(|(i, track)| {
                        let dl_mark = if state.is_downloading(&track.track_ref) {
                            DownloadMark::Pending
                        } else if state.is_downloaded(&track.track_ref) {
                            DownloadMark::Downloaded
                        } else {
                            DownloadMark::None
                        };
                        format_track_row_editorial(
                            track,
                            list_w,
                            state.is_favorite(&track.track_ref),
                            dl_mark,
                            playing_ref == Some(&track.track_ref),
                            i == sel_idx,
                            active,
                        )
                    })
                    .collect()
            };

            let list = List::new(items);
            let mut list_state = ListState::default();
            list_state.select(Some(state.main_selected.min(track_rows.len() - 1)));
            frame.render_stateful_widget(list, layout[1], &mut list_state);
        }
        MainView::AlbumList { title, albums, .. } => {
            let right_hdr = format_view_meta_right(state, &albums.len().to_string(), false, t);
            draw_section_header(frame, layout[0], &title.to_uppercase(), &right_hdr, active);

            if albums.is_empty() {
                draw_empty_message(frame, layout[1], &empty_view_message(state, t));
                return;
            }
            let items: Vec<ListItem<'_>> = {
                let sel_idx = state.main_selected.min(albums.len() - 1);
                albums
                    .iter()
                    .enumerate()
                    .map(|(i, al)| {
                        format_album_row(
                            &al.info,
                            al.tracks.as_ref().map(Vec::len),
                            list_w,
                            i == sel_idx,
                            active,
                            t,
                        )
                    })
                    .collect()
            };

            let list = List::new(items);
            let mut list_state = ListState::default();
            list_state.select(Some(state.main_selected.min(albums.len() - 1)));
            frame.render_stateful_widget(list, layout[1], &mut list_state);
        }
        MainView::ArtistList { title, artists, .. } => {
            let right_hdr = format_view_meta_right(state, &artists.len().to_string(), false, t);
            draw_section_header(frame, layout[0], &title.to_uppercase(), &right_hdr, active);
            if artists.is_empty() {
                draw_empty_message(frame, layout[1], &empty_view_message(state, t));
                return;
            }
            let items: Vec<ListItem<'_>> = {
                let sel_idx = state.main_selected.min(artists.len() - 1);
                artists
                    .iter()
                    .enumerate()
                    .map(|(i, ar)| {
                        format_artist_row(
                            &ar.name,
                            ar.subtitle.as_deref().unwrap_or(""),
                            list_w,
                            i == sel_idx,
                            active,
                        )
                    })
                    .collect()
            };
            let mut list_state = ListState::default();
            list_state.select(Some(state.main_selected.min(artists.len() - 1)));
            frame.render_stateful_widget(List::new(items), layout[1], &mut list_state);
        }
        MainView::Artist {
            page,
            entries,
            loading,
        } => {
            let mut right = page.artist.subtitle.clone().unwrap_or_default();
            if state.offline_only {
                right = format!("{} · {right}", t.offline_only_badge);
            }
            draw_section_header(
                frame,
                layout[0],
                &page.artist.name.to_uppercase(),
                &right,
                active,
            );
            let sel_idx = state.main_selected.min(entries.len().saturating_sub(1));
            let mut items: Vec<ListItem<'_>> = Vec::with_capacity(entries.len() + 3);
            let mut selected_display = None;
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
                let is_sel = i == sel_idx;
                if is_sel {
                    selected_display = Some(items.len());
                }
                let item = match entry {
                    ArtistEntry::Song(track) => {
                        let dl_mark = if state.is_downloading(&track.track_ref) {
                            DownloadMark::Pending
                        } else if state.is_downloaded(&track.track_ref) {
                            DownloadMark::Downloaded
                        } else {
                            DownloadMark::None
                        };
                        format_track_row_editorial(
                            track,
                            list_w,
                            state.is_favorite(&track.track_ref),
                            dl_mark,
                            playing_ref == Some(&track.track_ref),
                            is_sel,
                            active,
                        )
                    }
                    ArtistEntry::Album { info, .. } => {
                        format_album_row(info, None, list_w, is_sel, active, t)
                    }
                    ArtistEntry::ShowAll(s) => {
                        let label = if *loading == Some(*s) {
                            t.artist_loading
                        } else {
                            t.artist_show_all
                        };
                        format_artist_row(&format!("{label} →"), "", list_w, is_sel, active)
                    }
                };
                items.push(item);
            }
            if entries.is_empty() {
                draw_empty_message(frame, layout[1], &empty_view_message(state, t));
                return;
            }
            let mut list_state = ListState::default();
            list_state.select(selected_display);
            frame.render_stateful_widget(List::new(items), layout[1], &mut list_state);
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
        Paragraph::new(Line::styled(
            message.to_string(),
            Style::default().fg(Color::DarkGray),
        ))
        .wrap(Wrap { trim: true }),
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
        Span::styled(
            label.to_uppercase(),
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        ),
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
