use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use super::Cache;
use super::jobs::resolve_import_entries;
use super::lookup::{artist_search_queries, pick_album, pick_artist};
use super::resolve::{
    EXPIRY_MARGIN_SECS, MAX_PREVIOUS_SIZE, Streams, Way, is_cached_fresh, lock, resolve_for_play,
};
use crate::catalog::ArtistSummary as Artist;
use crate::import::PlaylistEntry;
use crate::library::{AlbumInfo, Library};
use crate::source::Download;
use crate::source::ytdlp::{ResolvedTrack, YtDlp};
use crate::temp_dir::TempDir;
use crate::types::{HttpStream, MediaInput, MediaRequest, TrackInfo, TrackRef};

fn artist(id: &str, name: &str) -> Artist {
    Artist {
        id: format!("ytm:{id}"),
        name: name.into(),
        subtitle: None,
        cover: None,
    }
}

fn album(id: &str, title: &str, artist: &str) -> AlbumInfo {
    AlbumInfo {
        id: format!("ytm:{id}"),
        title: title.into(),
        artist: Some(artist.into()),
        year: None,
        cover: None,
        saved: false,
    }
}

#[test]
fn pick_artist_prefers_exact_name_then_first_credited_artist() {
    let results = [artist("UC1", "Nightbus Tribute"), artist("UC2", "Nightbus")];
    assert_eq!(pick_artist(&results, "nightbus").unwrap().id, "ytm:UC2");

    let results = [artist("UC3", "Someone Else"), artist("UC4", "Anna & Bruno")];
    assert_eq!(
        pick_artist(&results, "Anna & Bruno").unwrap().id,
        "ytm:UC4",
        "names containing '&' match as a whole"
    );

    let results = [artist("UC5", "Random"), artist("UC6", "Marlo")];
    assert_eq!(
        pick_artist(&results, "Marlo feat. Selva").unwrap().id,
        "ytm:UC6"
    );

    let results = [artist("UC7", "Closest guess")];
    assert_eq!(pick_artist(&results, "Unknown").unwrap().id, "ytm:UC7");
    assert!(pick_artist(&[], "Anyone").is_none());
}

#[test]
fn artist_search_queries_try_whole_credit_then_first_name() {
    assert_eq!(artist_search_queries("Marlo"), ["Marlo"]);
    assert_eq!(
        artist_search_queries("Marlo, Selva & Duna"),
        ["Marlo, Selva & Duna", "Marlo"]
    );
}

#[test]
fn pick_album_requires_title_match_and_prefers_artist() {
    let results = [
        album("MPREb_a", "Slow Ferry", "Tribute Band"),
        album("MPREb_b", "Slow Ferry (Deluxe)", "Nightbus"),
        album("MPREb_c", "Slow Ferry", "Nightbus"),
    ];
    assert_eq!(
        pick_album(&results, "slow ferry", Some("Nightbus"))
            .unwrap()
            .id,
        "ytm:MPREb_c"
    );
    assert_eq!(
        pick_album(&results, "Slow Ferry", None).unwrap().id,
        "ytm:MPREb_a"
    );
    assert!(pick_album(&results, "Other Record", Some("Nightbus")).is_none());
}

fn youtube_resolved(expires_at: Option<u64>) -> ResolvedTrack {
    let track_ref = TrackRef::YouTube("abc12345678".into());
    ResolvedTrack {
        info: TrackInfo::new(track_ref, "Song"),
        input: MediaInput::Http(HttpStream {
            url: "https://example.invalid/audio".into(),
            headers: Vec::new(),
            content_length: None,
            container_hint: Some("webm".into()),
            expires_at,
        }),
    }
}

#[test]
fn cache_freshness_requires_future_explicit_expiry() {
    let track_ref = TrackRef::YouTube("abc12345678".into());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let mut cache = HashMap::new();
    cache.insert(track_ref.clone(), youtube_resolved(None));
    assert!(!is_cached_fresh(&cache, &track_ref));

    cache.insert(track_ref.clone(), youtube_resolved(Some(now + 10)));
    assert!(!is_cached_fresh(&cache, &track_ref));

    cache.insert(
        track_ref.clone(),
        youtube_resolved(Some(now + EXPIRY_MARGIN_SECS + 120)),
    );
    assert!(is_cached_fresh(&cache, &track_ref));
}

#[test]
fn importing_a_playlist_keeps_titles_and_reports_failures() {
    let dir = TempDir::new();
    let file = dir.join("Nightbus - Lantern [lantern0].webm");
    std::fs::write(&file, [0x1a, 0x45, 0xdf, 0xa3]).unwrap();
    let library = Library::open_in_memory().unwrap();
    let entries = [PlaylistEntry::LocalPath {
        path: file,
        title_hint: None,
    }];
    let found = resolve_import_entries(entries.to_vec(), |_| unreachable!()).unwrap();
    let downloaded = TrackInfo::new(found.tracks[0].track_ref.clone(), "Lantern");
    library.upsert_track(&downloaded).unwrap();
    let id = library
        .import_playlist("Mix", &found.tracks, &found.untagged)
        .unwrap();
    assert_eq!(
        library.list_playlist_tracks(id).unwrap()[0].info.title,
        "Lantern"
    );

    let query = |query: &str| PlaylistEntry::SearchQuery {
        query: query.into(),
        artist: None,
        title: None,
    };
    let offline = |_: &str| Err(crate::Error::Media("offline".into()));
    let err = resolve_import_entries(vec![query("a"), query("b")], offline).unwrap_err();
    assert!(err.to_string().contains("offline"));
    assert!(resolve_import_entries(vec![query("a")], |_| Ok(Vec::new())).is_err());
    let one = |query: &str| match query {
        "a" => Ok(vec![TrackInfo::new(TrackRef::YouTube("a".into()), "A")]),
        _ => Err(crate::Error::Media("offline".into())),
    };
    let found = resolve_import_entries(vec![query("a"), query("b")], one).unwrap();
    assert_eq!((found.tracks.len(), found.skipped), (1, 1));
}

#[test]
fn a_track_that_cannot_be_played_is_asked_for_once() {
    let track = TrackInfo::new(TrackRef::YouTube("abc12345678".into()), "Song");
    let other = TrackInfo::new(TrackRef::soundcloud("https://soundcloud.com/a/b"), "Song");
    // Starting it would be another error.
    let ytdlp = YtDlp {
        binary: "/nonexistent/yt-dlp".into(),
        ..YtDlp::default()
    };
    let cache = Arc::new(Mutex::new(Streams::default()));
    let play = |track| resolve_for_play(track, None, Way::Quick, &ytdlp, &cache);
    assert!(matches!(play(&track), Err(crate::Error::NoYtDlp(_))));
    lock(&cache).keep(&track.track_ref, &Err(crate::Error::AgeRestricted));
    lock(&cache).keep(&other.track_ref, &Err(crate::Error::Protected));
    assert!(matches!(play(&track), Err(crate::Error::AgeRestricted)));
    assert!(matches!(play(&other), Err(crate::Error::Protected)));
}

#[test]
fn the_last_two_tracks_are_played_from_memory() {
    let ytdlp = YtDlp {
        binary: "/nonexistent/yt-dlp".into(),
        ..YtDlp::default()
    };
    let cache: Cache = Arc::default();
    let song = |id: &str| TrackInfo::new(TrackRef::YouTube(id.into()), "Song");
    let (a, b, c) = (
        song("aaaaaaaaaaa"),
        song("bbbbbbbbbbb"),
        song("ccccccccccc"),
    );
    let starts = |track: &TrackInfo, size: usize| {
        let audio = Download::of(vec![0; size]);
        lock(&cache).now_playing(track, Some(audio));
    };
    let from_memory = |track: &TrackInfo| {
        matches!(
            resolve_for_play(track, None, Way::Quick, &ytdlp, &cache),
            Ok(MediaRequest {
                input: MediaInput::Downloaded(_),
                ..
            })
        )
    };

    starts(&a, 10);
    assert!(from_memory(&a) && !from_memory(&b));
    starts(&b, 10);
    // Repeating the track does not push out the one before it.
    starts(&b, 10);
    assert!(from_memory(&a) && from_memory(&b));
    starts(&c, MAX_PREVIOUS_SIZE as usize + 1);
    assert!(!from_memory(&a) && from_memory(&b));
    // However large, the track that plays is in memory anyway.
    assert!(from_memory(&c));
    starts(&b, 10);
    assert!(!from_memory(&c));

    // After a failure the track starts from nothing.
    let way = Way::Again {
        fallback_format: false,
    };
    assert!(resolve_for_play(&b, None, way, &ytdlp, &cache).is_err());
    assert!(!from_memory(&b));

    // A file of the user takes the place of the online track that played.
    starts(&a, 10);
    let file = TrackInfo::new(TrackRef::Local("/m/a.flac".into()), "File");
    lock(&cache).now_playing(&file, None);
    assert!(from_memory(&a));
}
