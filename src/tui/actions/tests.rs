use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::albums::{enqueue_tracks, toggle_saved};
use super::playlists::{
    confirm_rename_playlist, confirm_save_queue_as_playlist, create_playlist, import_chosen_songs,
    remove_selected_playlist_entry, reorder_playlist_entry, request_delete_playlist,
};
use super::queue::{clear_queue, remove_selected_queue_item, undo_last};
use super::tracks::toggle_favorite_selected;
use crate::catalog::{SharedPlaylist, SharedSong};
use crate::config::SearchSource;
use crate::i18n::Language;
use crate::library::{AlbumInfo, Library};
use crate::tui::keys::overlay::handle_confirm_delete_key;
use crate::tui::library_views::{
    go_back, load_favorites_view, load_saved_albums_view, open_playlist_view, reload_playlists,
};
use crate::tui::state::{
    AppState, ArtistEntry, MainView, NavItem, Overlay, Pane, SongChoice, TrackListKind, TrackRow,
};
use crate::types::{TrackInfo, TrackRef};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: crossterm::event::KeyEventState::NONE,
    }
}

fn yt(id: &str, title: &str) -> TrackInfo {
    TrackInfo::new(TrackRef::YouTube(id.into()), title)
}

fn setup() -> (AppState, Library) {
    let library = Library::open_in_memory().expect("library");
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    reload_playlists(&library, &mut state);
    (state, library)
}

#[test]
fn chosen_songs_make_a_playlist_and_its_queue_follows_it() {
    let (mut state, library) = setup();
    let song = |title: &str| SharedSong {
        title: title.into(),
        artists: vec!["Vera Lune".into()],
        duration: None,
    };
    let mut choice = SongChoice::new("id".into());
    choice.start(SharedPlaylist {
        name: "  ".into(),
        songs: vec![song("Lantern"), song("Harbour")],
        total: Some(2),
    });
    choice.toggle();
    state.overlay = Overlay::ChooseSongs(choice);
    import_chosen_songs(&mut state, &library);

    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.pane, Pane::Main);
    let id = state.current_playlist_id().expect("the new playlist");
    assert_eq!(state.playlists[0].name, "Spotify");
    let import = state.imports.pending(id).unwrap();
    assert_eq!(import.songs, [(0, song("Harbour"))]);

    state.replace_queue(vec![yt("aaaaaaaaaaa", "A")], 0);
    assert_eq!(state.queue_follows, None);
    state.let_queue_follow(state.whole_playlist_shown());
    assert_eq!(state.queue_follows, Some(id));
    assert_eq!(state.follow_import(id + 1, yt("b", "B")), None);
    assert_eq!(state.follow_import(id, yt("b", "B")), None);
    assert_eq!(state.queue.len(), 2);

    // The music was waiting for the next song.
    state.queue.select(1);
    state.queue_waits = true;
    assert_eq!(state.follow_import(id, yt("c", "C")), Some(yt("c", "C")));
    assert_eq!(
        (state.queue.current_index(), state.queue_waits),
        (Some(2), false)
    );

    clear_queue(&mut state);
    assert_eq!(state.queue_follows, None);
    undo_last(&mut state, &library);
    assert_eq!(state.queue_follows, Some(id));
    state.offline_only = true;
    assert_eq!(state.follow_import(id, yt("d", "D")), None);
    assert_eq!(state.queue.len(), 3);

    // Another list does not follow anything.
    load_favorites_view(&library, &mut state);
    state.replace_queue(vec![yt("aaaaaaaaaaa", "A")], 0);
    state.let_queue_follow(state.whole_playlist_shown());
    assert_eq!(state.queue_follows, None);
}

fn select_playlist_nav(state: &mut AppState, id: i64) {
    state.pane = Pane::Library;
    state.nav_selected = state
        .nav_items
        .iter()
        .position(|n| matches!(n, NavItem::Playlist(p) if p.id == id))
        .expect("playlist in nav");
}

#[test]
fn deleting_a_playlist_asks_for_confirmation_and_can_be_cancelled() {
    let (mut state, library) = setup();
    let id = library.create_playlist("Keep me").unwrap();
    reload_playlists(&library, &mut state);
    select_playlist_nav(&mut state, id);

    request_delete_playlist(&mut state);
    assert!(matches!(
        state.overlay,
        Overlay::ConfirmDeletePlaylist { id: pid, .. } if pid == id
    ));
    // Unrelated keys keep the dialog open and delete nothing.
    handle_confirm_delete_key(key(KeyCode::Char('x')), &mut state, &library);
    assert!(matches!(
        state.overlay,
        Overlay::ConfirmDeletePlaylist { .. }
    ));

    handle_confirm_delete_key(key(KeyCode::Esc), &mut state, &library);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(library.list_playlists().unwrap().len(), 1);
}

#[test]
fn confirmed_delete_removes_playlist_and_leaves_its_view() {
    let (mut state, library) = setup();
    let id = library.create_playlist("Bye").unwrap();
    library
        .add_track_to_playlist(id, &yt("aaaaaaaaaaa", "A"))
        .unwrap();
    reload_playlists(&library, &mut state);
    let pl = state.playlists[0].clone();
    open_playlist_view(&library, &mut state, &pl).unwrap();
    select_playlist_nav(&mut state, id);

    request_delete_playlist(&mut state);
    handle_confirm_delete_key(key(KeyCode::Char('y')), &mut state, &library);

    assert_eq!(state.overlay, Overlay::None);
    assert!(library.list_playlists().unwrap().is_empty());
    assert!(state.playlists.is_empty());
    assert_eq!(state.track_list_kind(), Some(&TrackListKind::Favorites));
}

#[test]
fn remove_uses_stored_position_not_visual_index() {
    let (mut state, library) = setup();
    let id = library.create_playlist("Mix").unwrap();
    for (vid, title) in [
        ("aaaaaaaaaaa", "A"),
        ("bbbbbbbbbbb", "B"),
        ("ccccccccccc", "C"),
    ] {
        library.add_track_to_playlist(id, &yt(vid, title)).unwrap();
    }
    reload_playlists(&library, &mut state);
    let pl = state.playlists[0].clone();
    open_playlist_view(&library, &mut state, &pl).unwrap();

    // Simulate an in-memory sort that reverses the rows: C, B, A.
    if let MainView::TrackList { rows, .. } = &mut state.main_view {
        rows.reverse();
    }
    state.pane = Pane::Main;
    state.main_selected = 0; // visually "C", stored at position 2
    remove_selected_playlist_entry(&mut state, &library);

    let left: Vec<String> = library
        .list_playlist_tracks(id)
        .unwrap()
        .into_iter()
        .map(|t| t.info.title)
        .collect();
    assert_eq!(left, ["A", "B"]);
}

#[test]
fn unfavoriting_in_search_results_does_not_switch_to_favorites() {
    let (mut state, library) = setup();
    let track = yt("aaaaaaaaaaa", "Song");
    library.toggle_favorite(&track).unwrap();
    state.show_tracks(
        "Results",
        TrackListKind::Results,
        vec![TrackRow::new(track.clone())],
    );
    state.pane = Pane::Main;
    state.nav_selected = 0; // Favorites highlighted in the nav pane
    toggle_favorite_selected(&mut state, &library);

    assert_eq!(state.track_list_kind(), Some(&TrackListKind::Results));
    assert!(!state.is_favorite(&track.track_ref));
}

#[test]
fn unfavoriting_inside_favorites_refreshes_in_place() {
    let (mut state, library) = setup();
    for (vid, title) in [("aaaaaaaaaaa", "A"), ("bbbbbbbbbbb", "B")] {
        library.toggle_favorite(&yt(vid, title)).unwrap();
    }
    load_favorites_view(&library, &mut state);
    state.pane = Pane::Main;
    toggle_favorite_selected(&mut state, &library);
    assert_eq!(state.main_len(), 1);
    assert_eq!(state.track_list_kind(), Some(&TrackListKind::Favorites));
}

#[test]
fn saving_an_album_updates_view_and_library() {
    let (mut state, library) = setup();
    let album = AlbumInfo {
        id: "ytm:MPREb_test".into(),
        title: "Slow Ferry".into(),
        artist: Some("Nightbus".into()),
        year: Some(2000),
        cover: None,
        saved: false,
    };
    state.enter_album(album.clone(), vec![yt("lantern0001", "Lantern")]);
    toggle_saved(&mut state, &library);

    assert!(matches!(
        state.track_list_kind(),
        Some(TrackListKind::Album(a)) if a.saved
    ));
    assert!(
        library
            .list_saved_albums()
            .unwrap()
            .iter()
            .any(|a| a.id == album.id)
    );
}

#[test]
fn enqueue_album_preserves_order_for_append_and_play_next() {
    let (mut state, _library) = setup();
    state.queue.push(yt("ccccccccccc", "Current"));
    state.queue.push(yt("ddddddddddd", "Later"));
    state.queue.select(0);
    let album = vec![yt("aaaaaaaaaaa", "One"), yt("bbbbbbbbbbb", "Two")];

    enqueue_tracks(&mut state, album.clone(), true);
    let titles: Vec<&str> = state
        .queue
        .items()
        .iter()
        .map(|t| t.title.as_str())
        .collect();
    assert_eq!(titles, ["Current", "One", "Two", "Later"]);

    enqueue_tracks(&mut state, album, false);
    let titles: Vec<&str> = state
        .queue
        .items()
        .iter()
        .map(|t| t.title.as_str())
        .collect();
    assert_eq!(titles, ["Current", "One", "Two", "Later", "One", "Two"]);
}

fn album_info(id: &str, saved: bool) -> AlbumInfo {
    AlbumInfo {
        id: id.into(),
        title: format!("Album {id}"),
        artist: Some("Artist".into()),
        year: None,
        cover: None,
        saved,
    }
}

#[test]
fn b_on_album_list_saves_without_wiping_known_tracklist() {
    use super::super::state::AlbumListKind;
    let (mut state, library) = setup();
    // Album already cached in the library with its tracks, not saved.
    let cached = album_info("ytm:MPREb_x", false);
    library
        .upsert_album(
            &cached,
            &[yt("aaaaaaaaaaa", "One"), yt("bbbbbbbbbbb", "Two")],
        )
        .unwrap();
    state.show_albums("Albums — x", AlbumListKind::Results, vec![cached.clone()]);
    state.pane = Pane::Main;
    toggle_saved(&mut state, &library);

    let (stored, tracks) = library.get_album(&cached.id).unwrap().unwrap();
    assert!(stored.saved);
    assert_eq!(
        tracks.len(),
        2,
        "saving from the list keeps the cached tracklist"
    );
    assert!(state.highlighted_album().unwrap().saved);
}

#[test]
fn unsaving_in_saved_albums_removes_the_row() {
    let (mut state, library) = setup();
    library
        .upsert_album(&album_info("ytm:A", true), &[])
        .unwrap();
    library
        .upsert_album(&album_info("ytm:B", true), &[])
        .unwrap();
    load_saved_albums_view(&library, &mut state);
    state.pane = Pane::Main;
    toggle_saved(&mut state, &library);
    assert_eq!(state.main_len(), 1);
    assert_eq!(library.list_saved_albums().unwrap().len(), 1);
}

#[test]
fn b_on_artist_page_album_saves_new_album() {
    use crate::catalog::{ArtistPage, ArtistSummary};
    let (mut state, library) = setup();
    let page = ArtistPage {
        artist: ArtistSummary {
            id: "ytm:UC1".into(),
            name: "Artist".into(),
            subtitle: None,
            cover: None,
        },
        top_songs: Vec::new(),
        albums: vec![album_info("ytm:MPREb_new", false)],
        singles: Vec::new(),
        more_songs: None,
        more_albums: None,
        more_singles: None,
    };
    state.push_view(MainView::artist(page));
    state.pane = Pane::Main;
    assert!(state.highlighted_album().is_some());
    toggle_saved(&mut state, &library);
    assert!(
        library
            .list_saved_albums()
            .unwrap()
            .iter()
            .any(|a| a.id == "ytm:MPREb_new")
    );
    assert!(matches!(
        state.selected_artist_entry(),
        Some(ArtistEntry::Album { info, .. }) if info.saved
    ));
}

#[test]
fn rename_reorder_and_save_queue_as_playlist() {
    let (mut state, library) = setup();
    let pid = library.create_playlist("Old").unwrap();
    for (vid, title) in [("aaaaaaaaaaa", "B"), ("bbbbbbbbbbb", "A")] {
        library.add_track_to_playlist(pid, &yt(vid, title)).unwrap();
    }
    reload_playlists(&library, &mut state);
    let pl = state.playlists[0].clone();
    open_playlist_view(&library, &mut state, &pl).unwrap();
    state.pane = Pane::Main;

    // Rename updates both DB and visible title.
    confirm_rename_playlist(&mut state, &library, pid, "Renamed");
    assert_eq!(library.list_playlists().unwrap()[0].name, "Renamed");
    if let MainView::TrackList { title, .. } = &state.main_view {
        assert_eq!(title, "☰ Renamed");
    } else {
        panic!("expected playlist view");
    }

    // Reorder works in natural order.
    state.main_selected = 0;
    reorder_playlist_entry(&mut state, &library, 1);
    assert_eq!(state.main_selected, 1);
    let stored_titles: Vec<String> = library
        .list_playlist_tracks(pid)
        .unwrap()
        .into_iter()
        .map(|t| t.info.title)
        .collect();
    assert_eq!(stored_titles, ["A", "B"]);

    // Reorder is blocked when sorted.
    state.cycle_sort();
    reorder_playlist_entry(&mut state, &library, -1);
    assert!(
        state
            .toast
            .as_deref()
            .is_some_and(|m| m.contains("default sort"))
    );

    // Save queue as playlist persists all queued items.
    state.queue.push(yt("ccccccccccc", "Queued 1"));
    state.queue.push(yt("ddddddddddd", "Queued 2"));
    confirm_save_queue_as_playlist(&mut state, &library, "From Queue");
    let playlists = library.list_playlists().unwrap();
    let created = playlists
        .iter()
        .find(|p| p.name == "From Queue")
        .expect("saved queue playlist");
    assert_eq!(created.track_count, 2);
}

#[test]
fn queue_removals_and_clear_can_be_undone() {
    let (mut state, library) = setup();
    state.replace_queue(vec![yt("a", "A"), yt("b", "B"), yt("c", "C")], 0);

    remove_selected_queue_item(&mut state);
    assert_eq!(state.queue.peek_next().unwrap().title, "B");
    clear_queue(&mut state);
    assert!(state.queue.is_empty());

    undo_last(&mut state, &library);
    assert_eq!(state.queue.len(), 2);
    undo_last(&mut state, &library);
    assert_eq!(state.queue.len(), 3);
    assert_eq!(state.queue.current().unwrap().title, "A");
    undo_last(&mut state, &library);
    assert_eq!(state.toast.as_deref(), Some("Nothing to undo"));

    // A new queue makes older queue removals meaningless.
    clear_queue(&mut state);
    state.replace_queue(vec![yt("x", "X")], 0);
    assert!(state.undo.is_empty());
}

#[test]
fn removed_playlist_entry_returns_to_its_place() {
    let (mut state, library) = setup();
    let id = library.create_playlist("Mix").unwrap();
    for tr in [yt("a", "A"), yt("b", "B"), yt("c", "C")] {
        library.add_track_to_playlist(id, &tr).unwrap();
    }
    reload_playlists(&library, &mut state);
    let playlist = state.playlists[0].clone();
    open_playlist_view(&library, &mut state, &playlist).unwrap();
    state.pane = Pane::Main;
    state.main_selected = 1;

    remove_selected_playlist_entry(&mut state, &library);
    assert_eq!(state.main_len(), 2);
    undo_last(&mut state, &library);
    let titles: Vec<String> = state
        .current_track_infos()
        .into_iter()
        .map(|t| t.title)
        .collect();
    assert_eq!(titles, ["A", "B", "C"]);
}

#[test]
fn new_playlist_can_start_with_a_track() {
    let (mut state, library) = setup();
    create_playlist(&mut state, &library, "Fresh", Some(&yt("a", "A")));
    assert_eq!(state.playlists.len(), 1);
    assert_eq!(state.playlists[0].track_count, 1);
    assert_eq!(state.toast.as_deref(), Some("Added to \"Fresh\": A"));
}

#[test]
fn saving_a_filtered_album_keeps_all_its_tracks() {
    let (mut state, library) = setup();
    let album = AlbumInfo {
        id: "ytm:album".into(),
        title: "Album".into(),
        artist: None,
        year: None,
        cover: None,
        saved: false,
    };
    let tracks = vec![yt("aaaaaaaaaaa", "One"), yt("bbbbbbbbbbb", "Two")];
    state.enter_album(album.clone(), tracks);
    state.view_filter = "two".into();
    state.apply_view_transform();
    assert_eq!(state.main_len(), 1);

    toggle_saved(&mut state, &library);

    let (_, stored) = library.get_album(&album.id).unwrap().expect("album");
    assert_eq!(stored.len(), 2);
}

#[test]
fn going_back_after_an_undo_shows_the_playlist_as_stored() {
    let (mut state, library) = setup();
    let id = library.create_playlist("Mix").unwrap();
    for (vid, title) in [
        ("aaaaaaaaaaa", "A"),
        ("bbbbbbbbbbb", "B"),
        ("ccccccccccc", "C"),
    ] {
        library.add_track_to_playlist(id, &yt(vid, title)).unwrap();
    }
    reload_playlists(&library, &mut state);
    let pl = state.playlists[0].clone();
    open_playlist_view(&library, &mut state, &pl).unwrap();
    state.pane = Pane::Main;

    remove_selected_playlist_entry(&mut state, &library);
    state.push_view(MainView::track_list(
        "Album",
        TrackListKind::Results,
        Vec::new(),
    ));
    undo_last(&mut state, &library);
    go_back(&library, &mut state);
    assert_eq!(
        state.selected_row().unwrap().info.title,
        "B",
        "same row as before"
    );
    remove_selected_playlist_entry(&mut state, &library);

    let left: Vec<String> = library
        .list_playlist_tracks(id)
        .unwrap()
        .into_iter()
        .map(|t| t.info.title)
        .collect();
    assert_eq!(left, ["A", "C"]);
}
