use std::path::PathBuf;

use super::activity::ActivityKind;
use super::help::find_commands;
use super::navigation::MAX_NAV_DEPTH;
use super::overlay::Overlay;
use super::search::{MAX_SEARCH_HISTORY, SearchMode};
use super::selection::PreviewTarget;
use super::view::{
    AlbumListKind, ArtistEntry, ArtistSection, MainView, TrackListKind, TrackRow, artist_entries,
};
use super::*;
use crate::catalog::{ArtistPage, ArtistSummary};
use crate::config::SearchSource;
use crate::i18n;
use crate::i18n::{HelpScope, Language};
use crate::keymap::Action;
use crate::library::{AlbumInfo, PlaylistSummary};
use crate::tui::sort::{SortDir, SortKey, SortSpec};
use crate::types::{TrackInfo, TrackRef};

fn track(id: &str, title: &str) -> TrackInfo {
    TrackInfo::new(TrackRef::YouTube(id.to_string()), title)
}

#[test]
fn pane_and_search_mode_cycle_cleanly() {
    assert_eq!(Pane::Library.next(), Pane::Main);
    assert_eq!(Pane::Main.next(), Pane::Queue);
    assert_eq!(Pane::Queue.next(), Pane::Library);
    assert_eq!(Pane::Library.prev(), Pane::Queue);

    let mut mode = SearchMode::BestAll;
    let mut seen = Vec::new();
    for _ in 0..7 {
        seen.push(mode);
        mode = mode.next();
    }
    assert_eq!(mode, SearchMode::BestAll);
    assert_eq!(seen.len(), 7);
}

#[test]
fn album_drill_down_and_leave_restores_selection() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let a1 = AlbumInfo {
        id: "ytm:A1".into(),
        title: "Under the Rain".into(),
        artist: Some("Nightbus".into()),
        year: Some(1997),
        cover: None,
        saved: false,
    };
    let a2 = AlbumInfo {
        id: "ytm:A2".into(),
        title: "Slow Ferry".into(),
        artist: Some("Nightbus".into()),
        year: Some(2000),
        cover: None,
        saved: false,
    };
    state.show_albums("Albums", AlbumListKind::Results, vec![a1, a2.clone()]);
    state.pane = Pane::Main;
    state.move_selection(1);
    assert_eq!(state.main_selected, 1);

    state.enter_album(a2, vec![track("lantern0001", "Lantern")]);
    assert!(matches!(
        state.main_view,
        MainView::TrackList {
            kind: TrackListKind::Album(_),
            ..
        }
    ));
    assert_eq!(state.selected_track().unwrap().title, "Lantern");
    assert!(state.can_go_back());

    assert!(state.pop_view());
    assert!(matches!(state.main_view, MainView::AlbumList { .. }));
    assert_eq!(state.main_selected, 1);
    assert!(!state.pop_view(), "already at root");
}

fn rows(titles: &[&str]) -> Vec<TrackRow> {
    titles
        .iter()
        .enumerate()
        .map(|(i, title)| TrackRow::new(track(&format!("id{i:09}"), title)))
        .collect()
}

#[test]
fn nav_stack_supports_multiple_levels_and_root_views_reset_it() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.pane = Pane::Main;
    state.show_tracks("Results", TrackListKind::Results, rows(&["a", "b", "c"]));
    state.move_selection(2);

    state.push_view(MainView::track_list(
        "Level 1",
        TrackListKind::Results,
        rows(&["x", "y"]),
    ));
    state.move_selection(1);
    state.push_view(MainView::album_list(
        "Level 2",
        AlbumListKind::Results,
        Vec::new(),
    ));
    assert_eq!(state.nav_stack.len(), 2);
    assert_eq!(state.main_selected, 0);

    assert!(state.pop_view());
    assert_eq!(state.selected_track().unwrap().title, "y");
    assert!(state.pop_view());
    assert_eq!(state.selected_track().unwrap().title, "c");
    assert!(!state.pop_view());

    // A root view (e.g. opening Favorites) discards the history.
    state.push_view(MainView::track_list(
        "Deep",
        TrackListKind::Results,
        rows(&["z"]),
    ));
    state.show_tracks("Favorites", TrackListKind::Favorites, rows(&["f"]));
    assert!(!state.can_go_back());
}

#[test]
fn nav_stack_is_bounded() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    for i in 0..(MAX_NAV_DEPTH + 10) {
        state.push_view(MainView::track_list(
            format!("v{i}"),
            TrackListKind::Results,
            Vec::new(),
        ));
    }
    assert_eq!(state.nav_stack.len(), MAX_NAV_DEPTH);
}

#[test]
fn refresh_view_keeps_history_and_clamps_selection() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.pane = Pane::Main;
    state.show_tracks("Root", TrackListKind::Results, rows(&["r"]));
    state.push_view(MainView::track_list(
        "Playlist",
        TrackListKind::Playlist { id: 7 },
        rows(&["a", "b", "c"]),
    ));
    state.move_selection(2);
    state.refresh_view(MainView::track_list(
        "Playlist",
        TrackListKind::Playlist { id: 7 },
        rows(&["a", "b"]),
    ));
    assert_eq!(state.main_selected, 1);
    assert!(state.can_go_back());
    assert_eq!(state.current_playlist_id(), Some(7));
}

#[test]
fn selected_row_exposes_real_playlist_position() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.pane = Pane::Main;
    // Rows deliberately out of stored order (as after an in-memory sort).
    let mut r = rows(&["third", "first"]);
    r[0].playlist_position = Some(2);
    r[1].playlist_position = Some(0);
    state.show_tracks("☰ Mix", TrackListKind::Playlist { id: 1 }, r);
    assert_eq!(state.selected_row().unwrap().playlist_position, Some(2));
    state.move_selection(1);
    assert_eq!(state.selected_row().unwrap().playlist_position, Some(0));
    state.pane = Pane::Library;
    assert!(state.selected_row().is_none());
}

#[test]
fn language_switch_retitles_standard_views_on_the_stack_too() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.show_albums("Saved Albums", AlbumListKind::Saved, Vec::new());
    state.push_view(MainView::track_list(
        "Album · X",
        TrackListKind::Results,
        Vec::new(),
    ));
    state.language = Language::It;
    state.retitle_standard_views();
    let MainView::AlbumList { title, .. } = &state.nav_stack[0].view else {
        panic!("expected album list on the stack");
    };
    assert_eq!(title, i18n::text(Language::It).nav_saved_albums);
    let MainView::TrackList { title, .. } = &state.main_view else {
        panic!("expected track list");
    };
    assert_eq!(title, "Album · X", "non-standard titles are untouched");
}

#[test]
fn search_modes_cycle_both_ways_and_have_pills() {
    for mode in SearchMode::ALL {
        assert_eq!(mode.next().prev(), mode);
        for t in [Language::En, Language::It].map(i18n::text) {
            assert!(!mode.pill(t).is_empty());
            assert!(!mode.label(t).is_empty());
        }
    }
    assert_eq!(SearchMode::BestAll.prev(), SearchMode::Library);
    assert_eq!(
        SearchMode::YouTubeMusicAlbums.next(),
        SearchMode::YouTubeMusicArtists
    );
}

#[test]
fn search_history_dedups_and_browses_with_arrows() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.remember_search("nightbus");
    state.remember_search("vetro");
    state.remember_search("nightbus");
    state.remember_search("   ");
    assert_eq!(state.search_history, ["vetro", "nightbus"]);

    state.open_search();
    let query = |s: &AppState| match &s.overlay {
        Overlay::Search { query, mode, .. } => (query.clone(), *mode),
        _ => panic!("search closed"),
    };
    // The modal always opens on the default source.
    assert_eq!(query(&state).1, state.default_search_mode);
    state.browse_search_history(true);
    assert_eq!(query(&state).0, "nightbus");
    state.browse_search_history(true);
    assert_eq!(query(&state).0, "vetro");
    state.browse_search_history(true);
    assert_eq!(query(&state).0, "vetro", "stops at the oldest entry");
    state.browse_search_history(false);
    assert_eq!(query(&state).0, "nightbus");
    state.browse_search_history(false);
    assert_eq!(
        query(&state).0,
        "",
        "past the newest entry clears the field"
    );
}

#[test]
fn search_history_is_bounded() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    for i in 0..(MAX_SEARCH_HISTORY + 5) {
        state.remember_search(&format!("q{i}"));
    }
    assert_eq!(state.search_history.len(), MAX_SEARCH_HISTORY);
    assert_eq!(state.search_history[0], "q5");
}

fn page() -> ArtistPage {
    use crate::catalog::ArtistMoreRef;
    let album = |id: &str| AlbumInfo {
        id: id.into(),
        title: id.into(),
        artist: Some("Nightbus".into()),
        year: None,
        cover: None,
        saved: false,
    };
    ArtistPage {
        artist: ArtistSummary {
            id: "ytm:UC1".into(),
            name: "Nightbus".into(),
            subtitle: None,
            cover: None,
        },
        top_songs: vec![
            track("aaaaaaaaaaa", "Lantern"),
            track("bbbbbbbbbbb", "Be Quiet"),
        ],
        albums: vec![album("ytm:A1")],
        singles: vec![album("ytm:S1")],
        more_songs: Some(ArtistMoreRef {
            browse_id: "VL1".into(),
            params: None,
        }),
        more_albums: None,
        more_singles: Some(ArtistMoreRef {
            browse_id: "MPAD1".into(),
            params: Some("p".into()),
        }),
    }
}

#[test]
fn artist_page_flattens_sections_with_show_all_rows() {
    let entries = artist_entries(&page());
    let sections: Vec<ArtistSection> = entries.iter().map(ArtistEntry::section).collect();
    assert_eq!(
        sections,
        [
            ArtistSection::TopSongs,
            ArtistSection::TopSongs,
            ArtistSection::TopSongs,
            ArtistSection::Albums,
            ArtistSection::Singles,
            ArtistSection::Singles,
        ]
    );
    assert_eq!(entries[2], ArtistEntry::ShowAll(ArtistSection::TopSongs));
    assert_eq!(entries[5], ArtistEntry::ShowAll(ArtistSection::Singles));
}

#[test]
fn artist_page_selection_queue_and_expansion() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.pane = Pane::Main;
    state.push_view(MainView::artist(page()));
    assert_eq!(state.selected_track().unwrap().title, "Lantern");
    assert_eq!(state.current_track_infos().len(), 2);

    state.main_selected = 2; // "Show all" row
    expand(&mut state);
    assert!(state.selected_track().is_none());
    state.update_artist_page("ytm:UC1", ArtistSection::TopSongs, |p| {
        p.top_songs.push(track("ccccccccccc", "Salt Window"));
        p.more_songs = None;
    });
    // The row under the cursor is now the first newly revealed song.
    assert_eq!(state.selected_track().unwrap().title, "Salt Window");
    assert_eq!(state.current_track_infos().len(), 3);

    // Results for another artist are ignored.
    expand(&mut state);
    let section = ArtistSection::TopSongs;
    state.update_artist_page("ytm:other", section, |p| p.top_songs.clear());
    assert_eq!(state.current_track_infos().len(), 3);
}

/// As `Enter` on "Show all" does.
fn expand(state: &mut AppState) {
    let MainView::Artist { loading, .. } = &mut state.main_view else {
        panic!("not an artist page");
    };
    *loading = Some(ArtistSection::TopSongs);
}

#[test]
fn show_all_completes_while_another_view_is_open() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.push_view(MainView::artist(page()));
    expand(&mut state);
    state.push_view(MainView::album_list(
        "Albums",
        AlbumListKind::Results,
        Vec::new(),
    ));
    state.update_artist_page("ytm:UC1", ArtistSection::TopSongs, |p| {
        p.top_songs.push(track("ccccccccccc", "Salt Window"));
    });
    assert!(state.pop_view());
    assert_eq!(state.current_track_infos().len(), 3);
    assert!(matches!(
        state.main_view,
        MainView::Artist { loading: None, .. }
    ));
}

#[test]
fn moving_elsewhere_gives_up_on_pages_but_not_on_library_changes() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let old = state.begin_activity(ActivityKind::Page, "first search".into());
    let new = state.begin_activity(ActivityKind::Page, "second search".into());
    assert_eq!(
        state.finish_activity(old),
        None,
        "replaced by the second one"
    );
    assert_eq!(state.busy_message(), Some("second search"));

    state.push_view(MainView::artist(page()));
    assert_eq!(state.finish_activity(new), None);
    assert_eq!(state.busy_message(), None);

    let scan = state.begin_activity(ActivityKind::Library, "scan".into());
    state.pop_view();
    assert_eq!(state.busy_message(), Some("scan"), "still running");
    assert_eq!(state.finish_activity(scan), Some(ActivityKind::Background));

    let import = state.begin_activity(ActivityKind::Library, "import".into());
    assert_eq!(state.finish_activity(import), Some(ActivityKind::Library));
}

#[test]
fn sidebar_keeps_its_playlist_when_the_order_changes() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let playlist = |id, name: &str| PlaylistSummary {
        id,
        name: name.into(),
        track_count: 0,
    };
    state.set_playlists(vec![playlist(1, "A"), playlist(2, "B")]);
    state.nav_selected = state.nav_items.len() - 2;
    state.set_playlists(vec![playlist(2, "B"), playlist(1, "Z")]);
    let selected = &state.nav_items[state.nav_selected];
    assert!(matches!(selected, NavItem::Playlist(p) if p.id == 1));
}

#[test]
fn commands_are_found_by_word_and_by_key() {
    let keymap = Keymap::default();
    for lang in [Language::En, Language::It] {
        let find = |filter| find_commands(&keymap, filter, Pane::Main, i18n::text(lang));
        assert_eq!(find("").len(), Action::ALL.len());
        assert!(find("album").len() >= 2);
        assert!(find("+").contains(&Action::VolumeUp));
        assert!(find("ctrl").contains(&Action::PageDown));
        assert!(find("zzzz-none").is_empty());
    }
}

#[test]
fn sort_filter_and_offline_only_transform_rows_while_preserving_original_positions() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.pane = Pane::Main;

    let mut t1 = track("aaaaaaaaaaa", "Zulu");
    t1.artist = Some("Beta".into());
    let mut r1 = TrackRow::new(t1);
    r1.playlist_position = Some(0);
    r1.play_count = 1;

    let mut t2 = TrackInfo::new(TrackRef::Local(PathBuf::from("/music/a.flac")), "Alpha");
    t2.artist = Some("Gamma".into());
    let mut r2 = TrackRow::new(t2);
    r2.playlist_position = Some(1);
    r2.play_count = 10;

    let mut t3 = track("ccccccccccc", "Middle");
    t3.artist = Some("Alpha Band".into());
    let mut r3 = TrackRow::new(t3);
    r3.playlist_position = Some(2);
    r3.play_count = 5;

    state.show_tracks("☰ Mix", TrackListKind::Playlist { id: 1 }, vec![r1, r2, r3]);
    assert!(state.is_natural_playlist_order());

    // Cycle to Title Asc.
    let spec = state.cycle_sort().unwrap();
    assert_eq!(spec.key, SortKey::Title);
    assert_eq!(spec.dir, SortDir::Asc);
    assert!(!state.is_natural_playlist_order());
    let titles: Vec<String> = state
        .current_track_infos()
        .into_iter()
        .map(|t| t.title)
        .collect();
    assert_eq!(titles, ["Alpha", "Middle", "Zulu"]);
    // Selection stays on "Zulu" (moved to index 2) and keeps its real SQL position.
    assert_eq!(state.main_selected, 2);
    assert_eq!(state.selected_row().unwrap().playlist_position, Some(0));
    // Jumping to top selects "Alpha", whose real SQL position is 1.
    state.jump_top();
    assert_eq!(state.selected_row().unwrap().playlist_position, Some(1));

    // Invert to Title Desc.
    let inv = state.invert_sort().unwrap();
    assert_eq!(inv.dir, SortDir::Desc);
    let titles: Vec<String> = state
        .current_track_infos()
        .into_iter()
        .map(|t| t.title)
        .collect();
    assert_eq!(titles, ["Zulu", "Middle", "Alpha"]);

    // Live filter narrows rows.
    state.set_view_filter("alpha".into());
    assert_eq!(state.main_len(), 2); // "Alpha" title + "Alpha Band" artist
    assert!(state.clear_view_filter());
    assert_eq!(state.main_len(), 3);

    // Offline-only keeps only Local or downloaded online refs.
    assert!(state.toggle_offline_only());
    assert_eq!(state.main_len(), 1);
    assert_eq!(state.selected_track().unwrap().title, "Alpha");
    assert!(!state.toggle_offline_only());
    assert_eq!(state.main_len(), 3);
}

#[test]
fn opening_and_refreshing_sorted_view_keeps_selection_accurate() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.pane = Pane::Main;
    state.view_sorts.insert(
        "favorites".into(),
        SortSpec {
            key: SortKey::Title,
            dir: SortDir::Asc,
        },
    );

    // Opening a view with an active sort must land on visual row 0 ("Alpha"),
    // not jump to where source row 0 ("Zulu") landed after sorting.
    state.show_tracks(
        "♥ Favorites",
        TrackListKind::Favorites,
        rows(&["Zulu", "Alpha", "Mike"]),
    );
    assert_eq!(state.main_selected, 0);
    assert_eq!(state.selected_track().unwrap().title, "Alpha");

    // Removing the selected top row ("Alpha") and refreshing must keep the
    // cursor at visual row 0 ("Mike"), not jump to the bottom ("Zulu").
    state.refresh_view(MainView::track_list(
        "♥ Favorites",
        TrackListKind::Favorites,
        rows(&["Zulu", "Mike"]),
    ));
    assert_eq!(state.main_selected, 0);
    assert_eq!(state.selected_track().unwrap().title, "Mike");

    // Refreshing when the highlighted row ("Mike") still exists keeps it anchored.
    state.main_selected = 1; // "Zulu"
    state.refresh_view(MainView::track_list(
        "♥ Favorites",
        TrackListKind::Favorites,
        rows(&["Zulu", "Bravo", "Mike"]),
    ));
    assert_eq!(state.selected_track().unwrap().title, "Zulu");
    assert_eq!(state.main_selected, 2);
}

#[test]
fn commands_start_with_the_focused_pane() {
    let t = i18n::text(Language::En);
    for (pane, scope) in [
        (Pane::Library, HelpScope::Navigation),
        (Pane::Main, HelpScope::Track),
        (Pane::Queue, HelpScope::Queue),
    ] {
        let commands = find_commands(&Keymap::default(), "", pane, t);
        assert_eq!(commands[0].scope(), scope);
        assert_eq!(commands.len(), Action::ALL.len());
    }
}

#[test]
fn sidebar_follows_the_view_and_searches_start_unsorted() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let kind = TrackListKind::Results;
    state
        .view_sorts
        .insert(kind.sort_bucket().to_string(), Default::default());
    let bucket = kind.sort_bucket();
    state.show_tracks("Results", kind, Vec::new());
    assert!(!state.view_sorts.contains_key(bucket));
    assert!(matches!(state.selected_nav(), Some(NavItem::Search)));
    state.show_tracks("Local", TrackListKind::LocalFiles, Vec::new());
    assert!(matches!(state.selected_nav(), Some(NavItem::LocalFiles)));
}

#[test]
fn cover_belongs_to_the_playing_track() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let track = |id: &str| TrackInfo::new(TrackRef::YouTube(id.into()), id);
    state.queue.push(track("queued"));
    state.pane = Pane::Queue;
    let key = |target: Option<PreviewTarget>| target.unwrap().key();
    let playing = track("playing");
    assert_eq!(
        key(state.preview_target(Some(&playing))),
        PreviewTarget::Track(Box::new(playing.clone())).key()
    );
    assert_eq!(
        key(state.preview_target(None)),
        PreviewTarget::Track(Box::new(track("queued"))).key()
    );
}

#[test]
fn choosing_a_track_gives_up_on_the_album_to_shuffle() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let tracks = || vec![TrackInfo::new(TrackRef::YouTube("a".into()), "A")];
    let album = state.begin_activity(ActivityKind::Play, "album".into());
    state.abandon_page();
    assert_eq!(
        state.finish_activity(album),
        Some(ActivityKind::Play),
        "only the view changed"
    );
    let album = state.begin_activity(ActivityKind::Play, "album".into());
    state.replace_queue(tracks(), 0);
    assert_eq!(state.finish_activity(album), None);
}

#[test]
fn a_new_playlist_does_not_move_the_choice() {
    let playlist = |id, name: &str| PlaylistSummary {
        id,
        name: name.into(),
        track_count: 0,
    };
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.set_playlists(vec![playlist(1, "B"), playlist(2, "C")]);
    let mut choose = |row: usize, playlists| {
        state.overlay = Overlay::AddToPlaylist {
            track: Box::new(TrackInfo::new(TrackRef::YouTube("a".into()), "A")),
            selected: row,
            existing_playlists: Default::default(),
        };
        state.set_playlists(playlists);
        match &state.overlay {
            Overlay::AddToPlaylist { selected, .. } => *selected,
            _ => unreachable!(),
        }
    };
    let more = || vec![playlist(3, "A"), playlist(1, "B"), playlist(2, "C")];
    assert_eq!(choose(1, more()), 2);
    assert_eq!(choose(3, more()), 3, "the row for a new playlist");
}

#[test]
fn late_results_go_to_the_end_of_their_own_list() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let rows = |ids: &[&str]| TrackRow::from_infos(ids.iter().map(|id| track(id, id)).collect());
    let shown = |state: &AppState| -> Vec<String> {
        let tracks = state.current_track_infos();
        tracks.into_iter().map(|track| track.title).collect()
    };
    let search = |state: &mut AppState, number| {
        state.show_tracks("Best — song", TrackListKind::Results, rows(&["a", "b"]));
        state.pane = Pane::Main;
        state.awaiting_soundcloud = Some((number, "Best — song".into()));
    };
    search(&mut state, 1);
    state.main_selected = 1;
    state.extend_results(1, rows(&["c"]));
    assert_eq!(shown(&state), ["a", "b", "c"]);
    assert_eq!(state.main_selected, 1);
    assert_eq!(state.awaiting_soundcloud, None);

    // The same search twice: only the second answer counts, and only once.
    search(&mut state, 2);
    search(&mut state, 3);
    for number in [2, 3, 3] {
        state.extend_results(number, rows(&["c"]));
    }
    assert_eq!(shown(&state), ["a", "b", "c"]);

    // The list is behind something opened from it, where nothing moves.
    search(&mut state, 4);
    let album = rows(&["x", "y", "x"]);
    state.push_view(MainView::track_list("Album", TrackListKind::Results, album));
    state.main_selected = 2;
    state.extend_results(4, rows(&["e"]));
    assert_eq!(shown(&state), ["x", "y", "x"]);
    assert_eq!(state.main_selected, 2);
    assert!(state.pop_view());
    assert_eq!(shown(&state), ["a", "b", "e"]);
}

#[test]
fn online_results_are_sorted_by_everyones_plays() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let rows = [("a", 1), ("b", 900), ("c", 500)].map(|(id, plays)| {
        let mut info = track(id, id);
        info.online_plays = Some(plays);
        TrackRow::new(info)
    });
    state.show_tracks("Best — song", TrackListKind::Results, rows.to_vec());
    while state.cycle_sort().unwrap().key != SortKey::PlayCount {}
    let tracks = state.current_track_infos();
    let titles: Vec<&str> = tracks.iter().map(|track| track.title.as_str()).collect();
    assert_eq!(titles, ["b", "c", "a"]);
}

#[test]
fn a_queue_hidden_by_lyrics_is_known() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let lyrics = crate::lyrics::Lyrics::parse("[00:01.00] line", None).unwrap();
    state.lyrics_found(std::sync::Arc::new(lyrics));
    state.toggle_lyrics();
    assert!(state.lyrics_replace_queue() && !state.queue_hidden());
    state.pane = Pane::Queue;
    assert!(
        !state.lyrics_replace_queue(),
        "next to other panes it is seen"
    );
    state.lyrics.over_queue = true;
    assert!(state.queue_hidden(), "after playing a track from it");
    assert!(state.uncover_queue() && !state.queue_hidden());
    state.toggle_compact();
    assert!(state.queue_hidden());
    assert!(!state.uncover_queue(), "there is no other place");
    state.lyrics_missing("none");
    assert!(state.toast_is_alert && !state.queue_hidden());
    state.set_toast("another message");
    assert!(!state.toast_is_alert);
}

#[test]
fn unreachable_lyrics_are_reported_once() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.lyrics_unreachable("offline");
    assert_eq!(state.toast.take().as_deref(), Some("offline"));
    state.lyrics_unreachable("offline");
    assert_eq!(state.toast, None);
    // Who asks for them gets an answer.
    assert!(state.toggle_lyrics());
    state.lyrics_unreachable("offline");
    assert!(state.toast.is_some());
}
