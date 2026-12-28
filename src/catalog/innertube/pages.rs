//! Album and artist pages of YouTube Music.

use serde_json::Value;

use crate::catalog::{
    AlbumWithTracks, ArtistMoreRef, ArtistPage, ArtistSummary, complete_album, parse_json,
    strip_album_prefix,
};
use crate::json::text;
use crate::library::AlbumInfo;
use crate::types::TrackInfo;

use super::json::{
    LIST_ITEM, browse_id, collect_objects, cover, find_first_object, items_by_id, label,
    parse_album_subtitle, song, songs, video_id,
};

/// Parses the page of an album (`MPREb_...`).
pub fn parse_innertube_album_browse_json(id: &str, json: &str) -> crate::Result<AlbumWithTracks> {
    let root = parse_json(json)?;
    let header = find_first_object(&root, "musicResponsiveHeaderRenderer")
        .or_else(|| find_first_object(&root, "musicDetailHeaderRenderer"));
    let header_label = |key| header.and_then(|h| h.get(key)).and_then(label);

    let title = header_label("title").unwrap_or_else(|| id.to_string());
    let (artist, year) = parse_album_subtitle(&header_label("subtitle").unwrap_or_default());
    let album = AlbumInfo {
        id: format!("ytm:{id}"),
        title: strip_album_prefix(&title),
        artist: header_label("straplineTextOne").or(artist),
        year,
        cover: header.and_then(cover),
        saved: false,
    };

    let shelf = find_first_object(&root, "musicShelfRenderer")
        .or_else(|| find_first_object(&root, "musicPlaylistShelfRenderer"))
        .unwrap_or(&root);
    let tracks = items_by_id(shelf, LIST_ITEM, video_id)
        .into_iter()
        .map(|(id, item)| {
            let mut track = song(id, item);
            let number = item.get("index").and_then(label);
            track.track_number = number.and_then(|number| number.parse().ok());
            track
        })
        .collect();
    Ok(complete_album(album, tracks))
}

/// Parses the page of an artist (`UC...`): top songs, albums, singles and EPs,
/// and where to find the rest of each.
pub fn parse_innertube_artist_page_json(id: &str, json: &str) -> crate::Result<ArtistPage> {
    let root = parse_json(json)?;
    let header = find_first_object(&root, "musicImmersiveHeaderRenderer")
        .or_else(|| find_first_object(&root, "musicVisualHeaderRenderer"))
        .or_else(|| find_first_object(&root, "musicHeaderRenderer"));
    let header_label = |path: &str| header.and_then(|h| h.pointer(path)).and_then(label);

    let name = header_label("/title").unwrap_or_else(|| id.to_string());
    let subscribers = "/subscriptionButton/subscribeButtonRenderer";
    let subtitle = header_label("/monthlyListenerCount")
        .or_else(|| {
            header_label(&format!("{subscribers}/shortSubscriberCountText"))
                .map(|count| format!("{count} subscribers"))
        })
        .or_else(|| header_label(&format!("{subscribers}/subscriberCountText")));

    let mut page = ArtistPage {
        artist: ArtistSummary {
            id: format!("ytm:{id}"),
            name: name.clone(),
            subtitle,
            cover: header.and_then(cover),
        },
        top_songs: Vec::new(),
        albums: Vec::new(),
        singles: Vec::new(),
        more_songs: None,
        more_albums: None,
        more_singles: None,
    };

    let mut shelves = Vec::new();
    collect_objects(&root, "musicShelfRenderer", &mut shelves);
    for shelf in shelves {
        page.top_songs = songs_by(shelf, Some(&name));
        if !page.top_songs.is_empty() {
            page.more_songs = more_ref(shelf.pointer("/bottomEndpoint/browseEndpoint"))
                .or_else(|| title_link(shelf));
            break;
        }
    }

    let mut carousels = Vec::new();
    collect_objects(&root, "musicCarouselShelfRenderer", &mut carousels);
    for carousel in carousels {
        let Some(header) = carousel.pointer("/header/musicCarouselShelfBasicHeaderRenderer") else {
            continue;
        };
        let more = more_ref(
            header.pointer("/moreContentButton/buttonRenderer/navigationEndpoint/browseEndpoint"),
        )
        .or_else(|| title_link(header));
        let title = header.get("title").and_then(label).unwrap_or_default();
        let title = title.to_lowercase();
        if title == "albums" && page.albums.is_empty() {
            page.albums = albums_by(carousel, Some(&name));
            page.more_albums = more;
        } else if title.starts_with("singles") && page.singles.is_empty() {
            page.singles = albums_by(carousel, Some(&name));
            page.more_singles = more;
        }
    }
    Ok(page)
}

/// Parses the whole list of an artist's songs (`VL...`).
pub fn parse_innertube_artist_songs_json(
    json: &str,
    artist: Option<&str>,
) -> crate::Result<Vec<TrackInfo>> {
    Ok(songs_by(&parse_json(json)?, artist))
}

/// Parses the whole list of an artist's albums, or of the singles (`MPAD...`).
pub fn parse_innertube_artist_discography_json(
    json: &str,
    artist: Option<&str>,
) -> crate::Result<Vec<AlbumInfo>> {
    Ok(albums_by(&parse_json(json)?, artist))
}

/// The songs inside `value`; `artist` is for those that do not name one.
fn songs_by(value: &Value, artist: Option<&str>) -> Vec<TrackInfo> {
    let mut songs = songs(value);
    for song in &mut songs {
        if song.artist.is_none() {
            song.artist = artist.map(ToOwned::to_owned);
        }
    }
    songs
}

fn albums_by(value: &Value, artist: Option<&str>) -> Vec<AlbumInfo> {
    let album_id = |item| {
        browse_id(item)
            .or_else(|| browse_id(item.pointer("/title/runs/0")?))
            .filter(|id| id.starts_with("MPREb_") || id.starts_with("OLAK5uy_"))
    };
    items_by_id(value, "musicTwoRowItemRenderer", album_id)
        .into_iter()
        .map(|(id, item)| {
            let item_label = |key| item.get(key).and_then(label);
            let (named, year) = parse_album_subtitle(&item_label("subtitle").unwrap_or_default());
            AlbumInfo {
                id: format!("ytm:{id}"),
                title: item_label("title").unwrap_or_else(|| id.to_string()),
                artist: artist.map(ToOwned::to_owned).or(named),
                year,
                cover: cover(item),
                saved: false,
            }
        })
        .collect()
}

fn more_ref(endpoint: Option<&Value>) -> Option<ArtistMoreRef> {
    let endpoint = endpoint?;
    Some(ArtistMoreRef {
        browse_id: text(endpoint, "browseId")?,
        params: text(endpoint, "params"),
    })
}

/// The page that the title of a shelf links to.
fn title_link(shelf: &Value) -> Option<ArtistMoreRef> {
    let runs = shelf.pointer("/title/runs")?.as_array()?;
    runs.iter()
        .find_map(|run| more_ref(run.pointer("/navigationEndpoint/browseEndpoint")))
}
