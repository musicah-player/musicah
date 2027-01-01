use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;
use std::{fs, io};

use rusqlite::{Connection, params};

use super::*;
use crate::Error;
use crate::catalog::{FoundSong, SharedSong};
use crate::temp_dir::TempDir;
use crate::types::{GainInfo, GainOrigin, TrackInfo, TrackRef};

fn youtube(id: &str) -> TrackRef {
    TrackRef::YouTube(id.to_owned())
}

fn track(track_ref: TrackRef, title: &str) -> TrackInfo {
    TrackInfo::new(track_ref, title)
}

fn titles(tracks: &[LibraryTrack]) -> Vec<&str> {
    tracks
        .iter()
        .map(|track| track.info.title.as_str())
        .collect()
}

#[test]
fn sparser_metadata_does_not_erase_known_fields() {
    let library = Library::open_in_memory().expect("open library");
    let reference = TrackRef::YouTube("lantern0001".to_string());
    let mut full = TrackInfo::new(reference.clone(), "Lantern (At the End of a Pier)");
    full.artist = Some("Nightbus".to_string());
    full.album = Some("Slow Ferry".to_string());
    full.track_number = Some(3);
    full.cover = Some("https://i.ytimg.com/cover.jpg".to_string());
    library.upsert_track(&full).expect("insert from album view");

    // The same track seen again from a search result without album data.
    let sparse = TrackInfo::new(reference.clone(), "Lantern (At The End Of A Pier)");
    library.upsert_track(&sparse).expect("upsert from search");

    let stored = library
        .get_track(&reference)
        .expect("read")
        .expect("exists")
        .info;
    assert_eq!(
        stored.title, "Lantern (At The End Of A Pier)",
        "title follows the latest source"
    );
    assert_eq!(stored.artist.as_deref(), Some("Nightbus"));
    assert_eq!(stored.album.as_deref(), Some("Slow Ferry"));
    assert_eq!(stored.track_number, Some(3));
    assert_eq!(
        stored.cover.as_deref(),
        Some("https://i.ytimg.com/cover.jpg")
    );
}

#[test]
fn schema_is_idempotent_and_persists_data() {
    let dir = TempDir::new();
    let path = dir.join("library.db");
    let reference = youtube("persisted");

    {
        let library = Library::open(&path).expect("open database");
        let info = track(reference.clone(), "Persisted");
        assert!(library.toggle_favorite(&info).expect("favorite"));
    }

    {
        let library = Library::open(&path).expect("reopen database");
        let stored = library
            .get_track(&reference)
            .expect("read track")
            .expect("track should persist");
        assert_eq!(stored.info.title, "Persisted");
        assert!(stored.favorite);
    }

    let memory = Library::open_in_memory().expect("in-memory database");
    assert!(memory.list_favorites().expect("favorites").is_empty());
}

#[test]
fn track_round_trip_for_all_sources_preserves_personal_state() {
    let library = Library::open_in_memory().expect("open library");
    let references = [
        TrackRef::Local(PathBuf::from("/music/artist/album/01.flac")),
        youtube("aB3-xY_7zQ9"),
        TrackRef::SoundCloud("https://soundcloud.com/artist/track".to_owned()),
        TrackRef::Http("https://example.com/audio.ogg".to_owned()),
    ];

    for (index, reference) in references.iter().enumerate() {
        let mut info = track(reference.clone(), &format!("Title {index}"));
        info.artist = Some("Artist".to_owned());
        info.album = Some("Album".to_owned());
        info.track_number = Some(2);
        info.duration = Some(Duration::from_millis(215_500));
        info.cover = Some("cover.jpg".to_owned());

        let id = library.upsert_track(&info).expect("upsert track");
        let stored = library
            .get_track(reference)
            .expect("read track")
            .expect("track exists");
        assert_eq!(stored.id, id);
        assert_eq!(stored.info, info);
        assert!(!stored.favorite);
        assert_eq!(stored.play_count, 0);
    }

    let reference = references[1].clone();
    assert!(
        library
            .toggle_favorite(&track(reference.clone(), "Second"))
            .expect("favorite")
    );
    library.record_play(&reference).expect("play");
    library.record_play(&reference).expect("play");
    let gain = GainInfo {
        track_lufs: Some(-11.25),
        track_peak: Some(0.91),
        origin: GainOrigin::Measured,
    };
    library.update_gain(&reference, gain).expect("update gain");

    let mut refreshed = track(reference.clone(), "Renamed");
    refreshed.artist = Some("New Artist".to_owned());
    refreshed.gain = GainInfo::default();
    library.upsert_track(&refreshed).expect("refresh metadata");

    let stored = library
        .get_track(&reference)
        .expect("read track")
        .expect("track exists");
    assert_eq!(stored.info.title, "Renamed");
    assert_eq!(stored.info.artist.as_deref(), Some("New Artist"));
    assert!(stored.favorite);
    assert_eq!(stored.play_count, 2);
    assert_eq!(stored.info.gain, gain);
}

#[test]
fn toggle_favorite_inserts_and_unfavorites() {
    let library = Library::open_in_memory().expect("open library");
    let first = track(youtube("first"), "First");
    let second = track(youtube("second"), "Second");

    assert!(library.toggle_favorite(&first).expect("toggle on"));
    let stored = library
        .get_track(&first.track_ref)
        .expect("read track")
        .expect("track exists");
    assert!(stored.favorite);

    assert!(!library.toggle_favorite(&first).expect("toggle off"));
    let stored = library
        .get_track(&first.track_ref)
        .expect("read track")
        .expect("track exists");
    assert!(!stored.favorite);

    assert!(library.toggle_favorite(&first).expect("toggle on"));
    assert!(library.toggle_favorite(&second).expect("toggle on"));
    let favorites = library.list_favorites().expect("list favorites");
    assert_eq!(favorites.len(), 2);
    let mut names = titles(&favorites);
    names.sort_unstable();
    assert_eq!(names, ["First", "Second"]);
}

#[test]
fn stats_add_up() {
    let library = Library::open_in_memory().expect("open");
    assert_eq!(library.stats().expect("stats"), LibraryStats::default());

    let mut plays =
        [("a", "Mina", 2), ("b", "mina ", 1), ("c", "Lucio", 2)].map(|(id, artist, plays)| {
            let mut info = TrackInfo::new(TrackRef::YouTube(id.into()), format!("Song {id}"));
            info.artist = Some(artist.into());
            info.duration = Some(Duration::from_secs(60));
            (info, plays)
        });
    plays[2].0.duration = None;
    for (info, plays) in &plays {
        library.upsert_track(info).expect("upsert");
        for _ in 0..*plays {
            library.record_play(&info.track_ref).expect("play");
        }
    }
    library.toggle_favorite(&plays[0].0).expect("favorite");
    library.create_playlist("Mix").expect("playlist");

    let stats = library.stats().expect("stats");
    assert_eq!(
        (stats.favorites, stats.playlists, stats.albums, stats.plays),
        (1, 1, 0, 5)
    );
    assert_eq!(stats.listened, Duration::from_secs(180));
    // Same artist written in two ways.
    assert_eq!(stats.top_artist.map(|(_, plays)| plays), Some(3));
    // On a tie, the last one played.
    assert_eq!(stats.top_track, Some(("Song c".to_string(), 2)));
}

#[test]
fn record_play_increments_count() {
    let library = Library::open_in_memory().expect("open library");
    let info = track(youtube("plays"), "Played");
    library.upsert_track(&info).expect("upsert track");

    for _ in 0..3 {
        library.record_play(&info.track_ref).expect("record play");
    }
    let stored = library
        .get_track(&info.track_ref)
        .expect("read track")
        .expect("track exists");
    assert_eq!(stored.play_count, 3);

    library.record_play(&info.track_ref).expect("record play");
    let stored = library
        .get_track(&info.track_ref)
        .expect("read track")
        .expect("track exists");
    assert_eq!(stored.play_count, 4);
}

#[test]
fn update_gain_persists_measured_values() {
    let library = Library::open_in_memory().expect("open library");
    let info = track(youtube("gain"), "Gain");
    library.upsert_track(&info).expect("upsert track");

    let gain = GainInfo {
        track_lufs: Some(-9.5),
        track_peak: Some(0.987),
        origin: GainOrigin::Measured,
    };
    library
        .update_gain(&info.track_ref, gain)
        .expect("update gain");

    let stored = library
        .get_track(&info.track_ref)
        .expect("read track")
        .expect("track exists");
    assert_eq!(stored.info.gain, gain);
}

#[test]
fn albums_keep_ordered_tracklists_and_saved_flag() {
    let library = Library::open_in_memory().expect("open library");
    let album = AlbumInfo {
        id: "ytm:MPREb_test".to_owned(),
        title: "Album".to_owned(),
        artist: Some("Artist".to_owned()),
        year: Some(2020),
        cover: Some("cover.jpg".to_owned()),
        saved: false,
    };
    let album_tracks = [
        track(youtube("one"), "One"),
        track(youtube("two"), "Two"),
        track(youtube("three"), "Three"),
    ];
    library
        .upsert_album(&album, &album_tracks)
        .expect("upsert album");

    let (stored_album, stored_tracks) = library
        .get_album(&album.id)
        .expect("get album")
        .expect("album exists");
    assert_eq!(stored_album, album);
    assert_eq!(titles(&stored_tracks), ["One", "Two", "Three"]);

    assert!(
        library
            .list_saved_albums()
            .expect("saved albums")
            .is_empty()
    );
    assert!(library.set_album_saved(&album.id, true).expect("save"));
    assert_eq!(
        library.list_saved_albums().expect("saved albums"),
        [AlbumInfo {
            saved: true,
            ..album.clone()
        }]
    );

    let updated_album = AlbumInfo {
        title: "Album Updated".to_owned(),
        saved: false,
        ..album.clone()
    };
    let updated_tracks = [
        track(youtube("three"), "Three"),
        track(youtube("one"), "One"),
    ];
    library
        .upsert_album(&updated_album, &updated_tracks)
        .expect("update album");

    let (stored_album, stored_tracks) = library
        .get_album(&album.id)
        .expect("get album")
        .expect("album exists");
    assert!(
        stored_album.saved,
        "saved flag must survive an unsaved upsert"
    );
    assert_eq!(stored_album.title, "Album Updated");
    assert_eq!(titles(&stored_tracks), ["Three", "One"]);
}

#[test]
fn playlist_entries_carry_stored_positions_and_timestamps() {
    let library = Library::open_in_memory().expect("open library");
    let id = library.create_playlist("Mix").expect("create");
    let a = track(youtube("aaa"), "Alpha");
    let b = track(youtube("bbb"), "Bravo");
    for tr in [&a, &b, &a] {
        library.add_track_to_playlist(id, tr).expect("add");
    }
    library.record_play(&b.track_ref).expect("play");
    library.toggle_favorite(&a).expect("favorite");

    let entries = library.list_playlist_entries(id).expect("entries");
    let summary: Vec<(usize, &str)> = entries
        .iter()
        .map(|(pos, tr)| (*pos, tr.info.title.as_str()))
        .collect();
    assert_eq!(summary, [(0, "Alpha"), (1, "Bravo"), (2, "Alpha")]);
    assert!(entries[1].1.last_played_at.is_some());
    assert!(entries[0].1.last_played_at.is_none());
    assert!(entries[0].1.favorited_at.is_some());
    assert!(entries[1].1.favorited_at.is_none());

    assert!(
        library
            .remove_playlist_entry(id, 0, &a.track_ref)
            .expect("remove")
    );
    let positions: Vec<usize> = library
        .list_playlist_entries(id)
        .expect("entries")
        .into_iter()
        .map(|(pos, _)| pos)
        .collect();
    assert_eq!(positions, [0, 1], "positions stay compact after removal");
}

#[test]
fn playlists_support_crud_duplicates_and_cascade() {
    let library = Library::open_in_memory().expect("open library");
    let id = library.create_playlist("  Road Trip  ").expect("create");
    assert_eq!(
        library.list_playlists().expect("list playlists"),
        [PlaylistSummary {
            id,
            name: "Road Trip".to_owned(),
            track_count: 0,
        }]
    );

    assert!(library.rename_playlist(id, "Renamed").expect("rename"));
    assert!(!library.rename_playlist(id + 999, "Nope").expect("rename"));
    let empty_name = library.create_playlist("   ").unwrap_err();
    assert!(
        matches!(empty_name, Error::Io(ref error) if error.kind() == io::ErrorKind::InvalidInput)
    );

    let first = track(youtube("first"), "First");
    let second = track(youtube("second"), "Second");
    library
        .add_track_to_playlist(id, &first)
        .expect("add first");
    library
        .add_track_to_playlist(id, &second)
        .expect("add second");
    library
        .add_track_to_playlist(id, &first)
        .expect("add duplicate");

    assert_eq!(
        titles(&library.list_playlist_tracks(id).expect("list tracks")),
        ["First", "Second", "First"]
    );
    assert_eq!(
        library.list_playlists().expect("list playlists"),
        [PlaylistSummary {
            id,
            name: "Renamed".to_owned(),
            track_count: 3,
        }]
    );

    assert!(
        library
            .remove_playlist_entry(id, 1, &second.track_ref)
            .expect("remove middle")
    );
    assert_eq!(
        titles(&library.list_playlist_tracks(id).expect("list tracks")),
        ["First", "First"]
    );
    assert!(
        !library
            .remove_playlist_entry(id, 99, &first.track_ref)
            .expect("remove missing")
    );
    assert!(
        library
            .remove_playlist_entry(id, 0, &first.track_ref)
            .expect("remove first")
    );
    assert!(
        !library
            .remove_playlist_entry(id, 0, &second.track_ref)
            .expect("remove another track")
    );

    let positions: Vec<i64> = library
        .conn
        .prepare(
            "SELECT position FROM playlist_tracks \
             WHERE playlist_id = ?1 ORDER BY position",
        )
        .expect("prepare positions")
        .query_map(params![id], |row| row.get(0))
        .expect("query positions")
        .collect::<rusqlite::Result<_>>()
        .expect("collect positions");
    assert_eq!(positions, [0]);

    assert!(library.delete_playlist(id).expect("delete playlist"));
    assert!(!library.delete_playlist(id).expect("delete again"));
    assert!(library.list_playlists().expect("list playlists").is_empty());
    assert!(
        library
            .list_playlist_tracks(id)
            .expect("list deleted playlist")
            .is_empty()
    );
    assert!(
        library
            .get_track(&first.track_ref)
            .expect("read first")
            .is_some()
    );
    assert!(
        library
            .get_track(&second.track_ref)
            .expect("read second")
            .is_some()
    );
}

#[test]
fn search_matches_title_artist_and_album_case_insensitively() {
    let library = Library::open_in_memory().expect("open library");
    let mut digital = track(youtube("digital"), "Salt Window");
    digital.artist = Some("Nightbus".to_owned());
    digital.album = Some("Slow Ferry".to_owned());
    let mut change = track(youtube("change"), "Lantern (At the End of a Pier)");
    change.artist = Some("Nightbus".to_owned());
    change.album = Some("Under the Rain".to_owned());
    let mut something = track(youtube("something"), "Something");
    something.artist = Some("Other Artist".to_owned());
    something.album = Some("Slow Ferry".to_owned());

    for info in [&digital, &change, &something] {
        library.toggle_favorite(info).expect("add track");
    }

    assert_eq!(
        titles(&library.search_tracks("salt", 10).expect("search title")),
        ["Salt Window"]
    );
    assert_eq!(
        titles(
            &library
                .search_tracks("NIGHTBUS", 10)
                .expect("search artist")
        ),
        ["Lantern (At the End of a Pier)", "Salt Window"]
    );
    assert_eq!(
        titles(
            &library
                .search_tracks("slow ferry", 10)
                .expect("search album")
        ),
        ["Salt Window", "Something"]
    );
    assert!(
        library
            .search_tracks("not present", 10)
            .expect("search miss")
            .is_empty()
    );
    assert_eq!(
        library.search_tracks("nightbus", 1).expect("limited").len(),
        1
    );
}

#[test]
fn a_local_album_is_found_across_folders_and_artists() {
    let library = Library::open_in_memory().expect("open library");
    let file = |path: &str, artist: &str, album: &str, number: u32| {
        let mut info = track(TrackRef::Local(PathBuf::from(path)), path);
        info.artist = Some(artist.to_owned());
        info.album = Some(album.to_owned());
        info.track_number = Some(number);
        info
    };
    let tracks = [
        file("/m/ferry/cd2/1", "Nightbus", "Slow Ferry", 1),
        file("/m/ferry/cd1/2", "Nightbus", "Slow Ferry", 2),
        file("/m/ferry/cd1/1", "nightbus", "slow ferry", 1),
        file("/m/ferry/cd1/3", "A Guest", "Slow Ferry", 3),
        file("/m/other/1", "Nightbus", "Another", 1),
        file("/m/else/1", "Vetro", "Slow Ferry", 1),
    ];
    library
        .record_scan(&tracks, &HashSet::new())
        .expect("record the files");
    let mut online = track(youtube("lantern0001"), "Lantern");
    online.artist = Some("Nightbus".to_owned());
    online.album = Some("Slow Ferry".to_owned());
    library.upsert_track(&online).expect("insert");

    let album = library.list_local_album(&tracks[1]).expect("album");
    assert_eq!(
        titles(&album),
        [
            "/m/ferry/cd1/1",
            "/m/ferry/cd1/2",
            "/m/ferry/cd1/3",
            "/m/ferry/cd2/1"
        ]
    );
    assert_eq!(library.list_local_album(&tracks[5]).unwrap().len(), 1);
    assert!(library.list_local_album(&online).unwrap().is_empty());
}

#[test]
fn local_tracks_are_filtered_and_sorted() {
    let library = Library::open_in_memory().expect("open library");
    let mut beta = track(TrackRef::Local(PathBuf::from("/music/beta.flac")), "Zulu");
    beta.artist = Some("Beta".to_owned());
    beta.album = Some("Second".to_owned());
    beta.track_number = Some(2);

    let mut alpha = track(TrackRef::Local(PathBuf::from("/music/alpha.flac")), "Beta");
    alpha.artist = Some("Alpha".to_owned());
    alpha.album = Some("First".to_owned());
    alpha.track_number = Some(1);

    let mut alpha_first = track(
        TrackRef::Local(PathBuf::from("/music/alpha-first.flac")),
        "Alpha",
    );
    alpha_first.artist = Some("Alpha".to_owned());
    alpha_first.album = Some("First".to_owned());
    alpha_first.track_number = Some(1);

    let no_artist = track(
        TrackRef::Local(PathBuf::from("/music/unknown.flac")),
        "No Artist",
    );
    let online = track(youtube("online"), "Online");

    for info in [&beta, &alpha, &alpha_first, &no_artist, &online] {
        library.upsert_track(info).expect("upsert track");
    }

    let local = library.list_local_tracks().expect("list local tracks");
    assert_eq!(
        titles(&local),
        ["No Artist", "Alpha", "Beta", "Zulu"],
        "only local tracks, ordered by artist/album/number/title"
    );
}

#[test]
fn migrates_v1_database_to_v2_and_tracks_downloaded_origins() {
    let dir = TempDir::new();
    let db_path = dir.join("library.db");

    // Create a genuine schema v1 database without origin_kind / origin_ref.
    {
        let conn = Connection::open(&db_path).expect("open raw v1 db");
        conn.execute_batch(
            "CREATE TABLE tracks (
                id             INTEGER PRIMARY KEY AUTOINCREMENT,
                source_kind    TEXT    NOT NULL,
                ref_value      TEXT    NOT NULL,
                title          TEXT    NOT NULL,
                artist         TEXT,
                album          TEXT,
                track_number   INTEGER,
                duration_nanos INTEGER,
                cover          TEXT,
                favorite       INTEGER NOT NULL DEFAULT 0,
                play_count     INTEGER NOT NULL DEFAULT 0,
                last_played_at INTEGER,
                favorited_at   INTEGER,
                lufs           REAL,
                peak           REAL,
                gain_origin    TEXT    NOT NULL DEFAULT 'unknown',
                created_at     INTEGER NOT NULL,
                updated_at     INTEGER NOT NULL,
                UNIQUE (source_kind, ref_value)
            );
            INSERT INTO tracks (source_kind, ref_value, title, created_at, updated_at)
            VALUES ('youtube', 'lantern0001', 'Lantern', 1, 1);
            PRAGMA user_version = 1;",
        )
        .expect("seed v1 schema");
    }

    let library = Library::open(&db_path).expect("migrate v1 -> v2");
    let existing = library
        .get_track(&youtube("lantern0001"))
        .expect("query")
        .expect("v1 row must survive migration");
    assert_eq!(existing.info.title, "Lantern");

    let audio_file = dir.join("Nightbus - Lantern [lantern0].webm");
    fs::write(&audio_file, b"audio").expect("write audio file");

    let mut local_info = track(TrackRef::Local(audio_file.clone()), "Lantern");
    local_info.artist = Some("Nightbus".to_string());
    library
        .upsert_downloaded_track(&local_info, &youtube("lantern0001"))
        .expect("upsert downloaded");

    assert_eq!(
        library
            .find_downloaded_path(&youtube("lantern0001"))
            .expect("find"),
        Some(audio_file.clone())
    );
    let refs = library.downloaded_refs().expect("downloaded_refs");
    assert_eq!(refs.get(&youtube("lantern0001")), Some(&audio_file));

    // Rescanning an untagged WebM must not clobber the clean DB title.
    let fallback = track(
        TrackRef::Local(audio_file.clone()),
        "Nightbus - Lantern [lantern0]",
    );
    library
        .record_scan(
            std::slice::from_ref(&fallback),
            &HashSet::from([fallback.track_ref.clone()]),
        )
        .expect("rescan untagged");
    let after_scan = library
        .get_track(&TrackRef::Local(audio_file.clone()))
        .expect("read")
        .expect("exists");
    assert_eq!(after_scan.info.title, "Lantern");
    assert_eq!(after_scan.info.artist.as_deref(), Some("Nightbus"));

    // Deleting the file from disk invalidates downloaded_refs and prune clears origin.
    fs::remove_file(&audio_file).expect("delete file");
    assert_eq!(
        library
            .find_downloaded_path(&youtube("lantern0001"))
            .expect("find after delete"),
        None
    );
    assert!(
        library
            .downloaded_refs()
            .expect("refs after delete")
            .is_empty()
    );
}

#[test]
fn move_playlist_position_shifts_both_directions_and_checks_duplicates() {
    let library = Library::open_in_memory().expect("open library");
    let pid = library.create_playlist("Mix").expect("create playlist");

    let t0 = track(youtube("a0000000000"), "Zero");
    let t1 = track(youtube("b0000000000"), "One");
    let t2 = track(youtube("c0000000000"), "Two");
    let t3 = track(youtube("d0000000000"), "Three");
    for tr in [&t0, &t1, &t2, &t3] {
        library.add_track_to_playlist(pid, tr).expect("add");
    }

    assert!(
        library
            .playlist_contains_track(pid, &t1.track_ref)
            .expect("contains")
    );
    assert!(
        !library
            .playlist_contains_track(pid, &youtube("zzzzzzzzzzz"))
            .expect("missing")
    );

    assert!(
        library
            .move_playlist_position(pid, 1, 3)
            .expect("move down")
    );
    assert_eq!(
        titles(&library.list_playlist_tracks(pid).expect("list")),
        ["Zero", "Two", "Three", "One"]
    );

    assert!(library.move_playlist_position(pid, 3, 0).expect("move up"));
    assert_eq!(
        titles(&library.list_playlist_tracks(pid).expect("list")),
        ["One", "Zero", "Two", "Three"]
    );

    assert!(!library.move_playlist_position(pid, 2, 2).expect("noop"));
    assert!(!library.move_playlist_position(pid, 0, 99).expect("oob"));
}

#[test]
fn lists_recently_and_most_played_and_library_artists_and_saved_album_search() {
    let library = Library::open_in_memory().expect("open library");

    let mut tr1 = track(youtube("t1000000000"), "Lantern");
    tr1.artist = Some("Nightbus".into());
    tr1.album = Some("Slow Ferry".into());
    tr1.cover = Some("https://img/sf".into());

    let mut tr2 = track(youtube("t2000000000"), "Salt Window");
    tr2.artist = Some("nightbus".into());
    tr2.album = Some("Slow Ferry".into());

    let mut tr3 = track(
        TrackRef::Local(PathBuf::from("/music/a.flac")),
        "Paper Boats",
    );
    tr3.artist = Some("Tin Orchestra".into());
    tr3.album = Some("Night Shift".into());

    library.toggle_favorite(&tr1).expect("fav1");
    library.toggle_favorite(&tr2).expect("fav2");
    library.upsert_track(&tr3).expect("local3");

    let album = AlbumInfo {
        id: "ytm:MPREb_sf".into(),
        title: "Slow Ferry".into(),
        artist: Some("Nightbus".into()),
        year: Some(2000),
        cover: Some("https://img/sf".into()),
        saved: true,
    };
    library.upsert_album(&album, &[tr1.clone()]).expect("album");

    // Record plays: tr1 played twice, tr3 played once (more recently).
    library.record_play(&tr1.track_ref).expect("play 1");
    library.record_play(&tr1.track_ref).expect("play 2");
    std::thread::sleep(Duration::from_millis(2));
    library.record_play(&tr3.track_ref).expect("play 3");

    let recent = library.list_recently_played(10).expect("recent");
    assert_eq!(titles(&recent), ["Paper Boats", "Lantern"]);

    let most = library.list_most_played(10).expect("most");
    assert_eq!(titles(&most), ["Lantern", "Paper Boats"]);

    let found_albums = library.search_albums("ferry", 10).expect("search albums");
    assert_eq!(found_albums.len(), 1);
    assert_eq!(found_albums[0].title, "Slow Ferry");

    let artists = library.list_library_artists().expect("artists");
    assert_eq!(artists.len(), 2);
    assert_eq!(artists[0].name.to_lowercase(), "nightbus");
    assert_eq!(artists[0].track_count, 2);
    assert_eq!(artists[0].album_count, 1);
    assert_eq!(artists[1].name, "Tin Orchestra");
    assert_eq!(artists[1].track_count, 1);
    assert_eq!(artists[1].album_count, 0);

    let nightbus_tracks = library
        .list_tracks_by_artist("NIGHTBUS")
        .expect("by artist");
    assert_eq!(nightbus_tracks.len(), 2);
    let nightbus_albums = library
        .list_albums_by_artist("nightbus")
        .expect("albums by artist");
    assert_eq!(nightbus_albums.len(), 1);
}

#[test]
fn a_placeholder_title_never_replaces_a_real_one() {
    let library = Library::open_in_memory().expect("open");
    let track_ref = TrackRef::YouTube("aB3-xY_7zQ9".into());
    library
        .upsert_track(&TrackInfo::new(track_ref.clone(), "Real title"))
        .expect("upsert");
    let id = library.create_playlist("Imported").expect("create");
    library
        .add_track_to_playlist(
            id,
            &TrackInfo::new(track_ref.clone(), "YouTube aB3-xY_7zQ9"),
        )
        .expect("add");
    let stored = library.get_track(&track_ref).expect("get").expect("track");
    assert_eq!(stored.info.title, "Real title");
}

#[test]
fn deleted_files_leave_the_library_until_they_come_back() {
    let dir = TempDir::new();
    let library = Library::open(&dir.join("library.db")).unwrap();
    let file = dir.join("song.flac");
    fs::write(&file, b"audio").unwrap();
    let mut song = track(TrackRef::Local(file.clone()), "Song");
    song.artist = Some("Lùna".into());
    let origin = youtube("lantern0001");
    library.upsert_downloaded_track(&song, &origin).unwrap();
    let visible = || {
        (
            library.list_local_tracks().unwrap().len(),
            library.search_tracks("song", 10).unwrap().len(),
            library.list_library_artists().unwrap().len(),
        )
    };
    assert_eq!(visible(), (1, 1, 1));

    fs::remove_file(&file).unwrap();
    library.record_scan(&[], &HashSet::new()).unwrap();
    assert_eq!(visible(), (0, 0, 0));

    // For example, an external drive connected again.
    fs::write(&file, b"audio").unwrap();
    library.record_scan(&[song], &HashSet::new()).unwrap();
    assert_eq!(visible(), (1, 1, 1));
    assert_eq!(library.find_downloaded_path(&origin).unwrap(), Some(file));
}

#[test]
fn search_leaves_out_tracks_that_were_only_seen() {
    let library = Library::open_in_memory().unwrap();
    let song = |id: &str| track(youtube(id), &format!("Song {id}"));
    let album = |id: &str, saved| AlbumInfo {
        id: id.into(),
        title: "Album".into(),
        artist: None,
        year: None,
        cover: None,
        saved,
    };
    library
        .upsert_album(&album("seen", false), &[song("seen")])
        .unwrap();
    library
        .upsert_album(&album("saved", true), &[song("saved")])
        .unwrap();
    library.toggle_favorite(&song("favorite")).unwrap();
    library.upsert_track(&song("played")).unwrap();
    library.record_play(&youtube("played")).unwrap();
    library
        .import_playlist("Mix", &[song("listed")], &HashSet::new())
        .unwrap();

    let found = library.search_tracks("song", 10).unwrap();
    let titles: Vec<&str> = found
        .iter()
        .map(|track| track.info.title.as_str())
        .collect();
    assert_eq!(
        titles,
        ["Song favorite", "Song listed", "Song played", "Song saved"]
    );
}

#[test]
fn artists_match_in_any_case_also_with_accents() {
    let library = Library::open_in_memory().unwrap();
    for (id, artist) in [("a", "SÖREN"), ("b", "Sören "), ("c", "Soren")] {
        let mut song = track(youtube(id), id);
        song.artist = Some(artist.into());
        library.toggle_favorite(&song).unwrap();
    }
    assert_eq!(library.list_tracks_by_artist("sören").unwrap().len(), 2);
}

#[test]
fn only_a_scan_or_a_play_brings_a_deleted_file_back() {
    let dir = TempDir::new();
    let library = Library::open(&dir.join("library.db")).unwrap();
    let file = dir.join("song.flac");
    fs::write(&file, b"audio").unwrap();
    let song = track(TrackRef::Local(file.clone()), "Song");
    library
        .record_scan(std::slice::from_ref(&song), &HashSet::new())
        .unwrap();
    fs::remove_file(&file).unwrap();
    library.record_scan(&[], &HashSet::new()).unwrap();
    library.toggle_favorite(&song).unwrap();
    library.toggle_favorite(&song).unwrap();
    assert!(library.list_local_tracks().unwrap().is_empty());
    library.record_play(&song.track_ref).unwrap();
    assert_eq!(library.list_local_tracks().unwrap().len(), 1);
}

#[test]
fn a_scan_writes_only_what_changed() {
    let library = Library::open_in_memory().unwrap();
    let updated_at = || -> i64 {
        library
            .conn
            .query_row("SELECT updated_at FROM tracks", [], |row| row.get(0))
            .unwrap()
    };
    let mut song = track(TrackRef::Local("/music/song.flac".into()), "Song");
    song.gain = GainInfo {
        track_lufs: Some(-9.3),
        track_peak: Some(0.97),
        origin: GainOrigin::ReplayGain,
    };
    song.duration = Some(Duration::from_millis(1234));
    let scan = |song: &TrackInfo| {
        library
            .record_scan(std::slice::from_ref(song), &HashSet::new())
            .unwrap()
    };
    scan(&song);
    let first = updated_at();
    scan(&song);
    assert_eq!(updated_at(), first);
    song.album = Some("Album".into());
    scan(&song);
    assert!(updated_at() > first);
}

#[test]
fn writers_wait_for_each_other() {
    let dir = TempDir::new();
    let library = Library::open(&dir.join("library.db")).unwrap();
    let id = library.create_playlist("Mix").unwrap();
    let songs = ["a", "b", "c"].map(|id| track(youtube(id), id));
    for song in &songs {
        library.add_track_to_playlist(id, song).unwrap();
    }
    let other = Connection::open(dir.join("library.db")).unwrap();
    other
        .execute_batch("BEGIN IMMEDIATE; UPDATE tracks SET missing = 0;")
        .unwrap();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        other.execute_batch("COMMIT").unwrap();
    });
    assert!(library.move_playlist_position(id, 0, 2).unwrap());
    writer.join().unwrap();
    assert_eq!(
        titles(&library.list_playlist_tracks(id).unwrap()),
        ["b", "c", "a"]
    );

    assert!(
        library
            .remove_playlist_entry(id, 0, &songs[1].track_ref)
            .unwrap()
    );
    library.restore_playlist_entry(id, 0, &songs[1]).unwrap();
    assert_eq!(
        titles(&library.list_playlist_tracks(id).unwrap()),
        ["b", "c", "a"]
    );
    library.restore_playlist_entry(id, 9, &songs[1]).unwrap();
    assert_eq!(
        titles(&library.list_playlist_tracks(id).unwrap()),
        ["b", "c", "a", "b"]
    );
}

#[test]
fn migration_merges_the_spellings_of_soundcloud_addresses() {
    let dir = TempDir::new();
    let page = TrackRef::soundcloud("https://soundcloud.com/artist/track");
    let other = TrackRef::soundcloud("https://soundcloud.com/artist/other");
    {
        let library = Library::open(&dir.join("library.db")).unwrap();
        let old = |url: &str| track(TrackRef::SoundCloud(url.into()), "Song");
        let typed = old("http://www.soundcloud.com/artist/track/");
        library.toggle_favorite(&typed).unwrap();
        library.record_play(&typed.track_ref).unwrap();
        library
            .toggle_favorite(&old("https://m.soundcloud.com/artist/other?si=x"))
            .unwrap();
        library.upsert_track(&track(page.clone(), "Song")).unwrap();
        library.record_play(&page).unwrap();
        let id = library.create_playlist("Mix").unwrap();
        library.add_track_to_playlist(id, &typed).unwrap();
        let file = dir.join("song.flac");
        fs::write(&file, b"audio").unwrap();
        library
            .upsert_downloaded_track(&track(TrackRef::Local(file), "Song"), &typed.track_ref)
            .unwrap();
        library.conn.pragma_update(None, "user_version", 2).unwrap();
    }
    let library = Library::open(&dir.join("library.db")).unwrap();
    let merged = library.get_track(&page).unwrap().unwrap();
    assert!(merged.favorite);
    assert_eq!(merged.play_count, 2);
    assert_eq!(library.list_favorites().unwrap().len(), 2);
    assert!(library.get_track(&other).unwrap().unwrap().favorite);
    assert!(library.find_downloaded_path(&page).unwrap().is_some());
    let id = library.list_playlists().unwrap()[0].id;
    assert_eq!(
        library.list_playlist_tracks(id).unwrap()[0].info.track_ref,
        page
    );
}

#[test]
fn only_what_was_just_looked_at_is_forgotten() {
    let library = Library::open_in_memory().unwrap();
    let album = |id: &str, saved| AlbumInfo {
        id: id.into(),
        title: id.into(),
        artist: None,
        year: None,
        cover: None,
        saved,
    };
    let add = |name: &str| {
        let info = track(youtube(name), name);
        library.upsert_track(&info).unwrap();
        info
    };
    add("browsed");
    library.toggle_favorite(&add("favorite")).unwrap();
    library.record_play(&add("played").track_ref).unwrap();
    let playlist = library.create_playlist("Mine").unwrap();
    library
        .add_track_to_playlist(playlist, &add("in playlist"))
        .unwrap();
    let saved = track(youtube("in saved album"), "in saved album");
    let seen = track(youtube("in seen album"), "in seen album");
    library
        .upsert_album(&album("saved", true), &[saved])
        .unwrap();
    library
        .upsert_album(&album("seen", false), &[seen])
        .unwrap();
    let local = track(TrackRef::Local("/music/local.flac".into()), "local");
    library.upsert_track(&local).unwrap();
    let copy = track(TrackRef::Local("/music/copy.opus".into()), "copy");
    library
        .upsert_downloaded_track(&copy, &add("downloaded").track_ref)
        .unwrap();

    let left = || -> Vec<String> {
        let mut stmt = library
            .conn
            .prepare("SELECT title FROM tracks ORDER BY title")
            .unwrap();
        let titles = stmt.query_map([], |row| row.get(0)).unwrap();
        titles.collect::<rusqlite::Result<_>>().unwrap()
    };
    assert_eq!(left().len(), 9);
    let day = Duration::from_secs(24 * 60 * 60);
    assert_eq!(library.forget_browsed(day).unwrap(), 0, "all is recent");

    assert_eq!(library.forget_browsed(Duration::ZERO).unwrap(), 2);
    assert_eq!(
        left(),
        [
            "copy",
            "downloaded",
            "favorite",
            "in playlist",
            "in saved album",
            "local",
            "played"
        ]
    );
    assert!(library.get_album("seen").unwrap().is_none());
    let (_, tracks) = library.get_album("saved").unwrap().unwrap();
    assert_eq!(titles(&tracks), ["in saved album"]);
}

fn shared_song(title: &str) -> SharedSong {
    SharedSong {
        title: title.into(),
        artists: vec!["Vera Lune".into()],
        duration: Some(Duration::from_secs(193)),
    }
}

#[test]
fn a_song_to_import_is_added_once() {
    let dir = TempDir::new();
    let path = dir.join("library.db");
    let library = Library::open(&path).unwrap();
    let songs = ["Lantern", "Harbour", "Ferry"].map(shared_song);
    let id = library.start_import(" Night bus ", &songs).unwrap();
    library.start_import("Empty", &songs[..1]).unwrap();
    let other_window = Library::open(&path).unwrap();
    let found = |title: &str, doubtful| FoundSong {
        track: track(youtube(title), title),
        doubtful,
    };

    let lantern = found("Lantern", false);
    assert!(library.finish_import_song(id, 0, Some(&lantern)).unwrap());
    assert!(
        !other_window
            .finish_import_song(id, 0, Some(&lantern))
            .unwrap()
    );
    let imports = other_window.imports().unwrap();
    assert_eq!(imports.len(), 2);
    assert_eq!((imports[0].playlist_id, imports[0].total), (id, 3));
    assert_eq!(imports[0].songs[0], (1, shared_song("Harbour")));

    let live = found("Harbour (Live)", true);
    assert!(library.finish_import_song(id, 1, Some(&live)).unwrap());
    assert!(library.finish_import_song(id, 2, None).unwrap());
    let tracks = library.list_playlist_tracks(id).unwrap();
    assert_eq!(titles(&tracks), ["Lantern", "Harbour (Live)"]);
    let import = library.imports().unwrap().remove(0);
    assert!(import.songs.is_empty());
    assert_eq!(import.report.missing, ["Ferry · Vera Lune"]);
    assert_eq!(import.report.doubtful[0].0, "Harbour · Vera Lune");
    assert!(import.report.doubtful[0].1.starts_with("Harbour (Live)"));

    // A song that cannot be read does not take the others with it.
    let damaged = "UPDATE import_songs SET song = '{' WHERE playlist_id = ?1 AND position = 2";
    library.conn.execute(damaged, [id]).unwrap();
    assert_eq!(library.imports().unwrap()[0].total, 2);

    library.forget_import(id).unwrap();
    assert_eq!(library.imports().unwrap().len(), 1);
    assert_eq!(library.list_playlist_tracks(id).unwrap().len(), 2);
}

#[test]
fn a_song_that_cannot_be_written_stays_to_be_imported() {
    let library = Library::open_in_memory().unwrap();
    let id = library
        .start_import("Night bus", &[shared_song("Lantern")])
        .unwrap();
    library
        .conn
        .execute_batch("ALTER TABLE playlist_tracks RENAME TO away")
        .unwrap();
    let lantern = FoundSong {
        track: track(youtube("Lantern"), "Lantern"),
        doubtful: false,
    };
    assert!(library.finish_import_song(id, 0, Some(&lantern)).is_err());
    assert_eq!(library.imports().unwrap()[0].songs.len(), 1);

    library.delete_playlist(id).unwrap();
    assert!(library.imports().unwrap().is_empty());
}
