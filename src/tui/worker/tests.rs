use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use super::jobs::resolve_import_entries;
use super::lookup::{artist_search_queries, pick_album, pick_artist};
use super::resolve::{EXPIRY_MARGIN_SECS, is_cached_fresh};
use crate::catalog::ArtistSummary as Artist;
use crate::import::PlaylistEntry;
use crate::library::{AlbumInfo, Library};
use crate::source::ytdlp::ResolvedTrack;
use crate::types::{HttpStream, MediaInput, TrackInfo, TrackRef};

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
    let results = [artist("UC1", "Deftones Tribute"), artist("UC2", "Deftones")];
    assert_eq!(pick_artist(&results, "deftones").unwrap().id, "ytm:UC2");

    let results = [
        artist("UC3", "Someone Else"),
        artist("UC4", "Simon & Garfunkel"),
    ];
    assert_eq!(
        pick_artist(&results, "Simon & Garfunkel").unwrap().id,
        "ytm:UC4",
        "names containing '&' match as a whole"
    );

    let results = [artist("UC5", "Random"), artist("UC6", "Drake")];
    assert_eq!(
        pick_artist(&results, "Drake feat. Rihanna").unwrap().id,
        "ytm:UC6"
    );

    let results = [artist("UC7", "Closest guess")];
    assert_eq!(pick_artist(&results, "Unknown").unwrap().id, "ytm:UC7");
    assert!(pick_artist(&[], "Anyone").is_none());
}

#[test]
fn artist_search_queries_try_whole_credit_then_first_name() {
    assert_eq!(artist_search_queries("Drake"), ["Drake"]);
    assert_eq!(
        artist_search_queries("Drake, Rihanna & Future"),
        ["Drake, Rihanna & Future", "Drake"]
    );
}

#[test]
fn pick_album_requires_title_match_and_prefers_artist() {
    let results = [
        album("MPREb_a", "White Pony", "Tribute Band"),
        album("MPREb_b", "White Pony (Deluxe)", "Deftones"),
        album("MPREb_c", "White Pony", "Deftones"),
    ];
    assert_eq!(
        pick_album(&results, "white pony", Some("Deftones"))
            .unwrap()
            .id,
        "ytm:MPREb_c"
    );
    assert_eq!(
        pick_album(&results, "White Pony", None).unwrap().id,
        "ytm:MPREb_a"
    );
    assert!(pick_album(&results, "Diamond Eyes", Some("Deftones")).is_none());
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
    let dir = std::env::temp_dir().join(format!("musicah-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Deftones - Change [hzRltUL5].webm");
    std::fs::write(&file, [0x1a, 0x45, 0xdf, 0xa3]).unwrap();
    let library = Library::open_in_memory().unwrap();
    let entries = [PlaylistEntry::LocalPath {
        path: file,
        title_hint: None,
    }];
    let found = resolve_import_entries(entries.to_vec(), |_| unreachable!()).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let downloaded = TrackInfo::new(found.tracks[0].track_ref.clone(), "Change");
    library.upsert_track(&downloaded).unwrap();
    let id = library
        .import_playlist("Mix", &found.tracks, &found.untagged)
        .unwrap();
    assert_eq!(
        library.list_playlist_tracks(id).unwrap()[0].info.title,
        "Change"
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
