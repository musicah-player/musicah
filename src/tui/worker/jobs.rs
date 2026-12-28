//! What each job does.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};

use crate::catalog::Catalog;
use crate::config::SearchSource;
use crate::import::{self, PlaylistEntry};
use crate::library::Library;
use crate::logging;
use crate::source::scan;
use crate::source::tags;
use crate::source::ytdlp::YtDlp;
use crate::track_details;
use crate::tui::state::{ArtistSection, SearchMode};
use crate::types::{TrackInfo, TrackRef};

use super::lookup::{artist_search_queries, pick_album, pick_artist};
use super::resolve::{lock, resolve_for_play};
use super::{ArtistMore, Cache, DetailsCache, Job, JobResult, NotFoundKind, Reply, Request};

/// Sends back the results of one job.
pub(super) struct Replies<'a> {
    pub(super) tx: &'a Sender<Reply>,
    pub(super) activity: u64,
}

impl Replies<'_> {
    /// Nobody listens any more while the program closes: not an error.
    pub(super) fn send(&self, result: JobResult) {
        let _ = self.tx.send(Reply {
            activity: self.activity,
            result,
        });
    }
}

pub(super) fn run_worker(
    library_path: PathBuf,
    rx: Receiver<Request>,
    replies: Sender<Reply>,
    cache: Cache,
    details_cache: DetailsCache,
    latest_play_generation: Arc<AtomicU64>,
) {
    let ytdlp = YtDlp::default();
    let catalog = Catalog::default();

    while let Ok(Request { activity, job }) = rx.recv() {
        let tx = Replies {
            tx: &replies,
            activity,
        };
        match job {
            Job::Shutdown => break,
            Job::ResolveAndPlay {
                generation,
                track,
                local_override,
                force_refresh,
                use_fallback_format,
            } => {
                if latest_play_generation.load(Ordering::Acquire) != generation {
                    continue;
                }
                match resolve_for_play(
                    &track,
                    local_override.as_deref(),
                    force_refresh,
                    use_fallback_format,
                    &ytdlp,
                    &cache,
                ) {
                    Ok(request) => {
                        tx.send(JobResult::Resolved {
                            generation,
                            request: Box::new(request),
                        });
                    }
                    Err(err) => {
                        logging::warn("worker", &format!("resolve failed: {err}"));
                        tx.send(JobResult::ResolveError {
                            generation,
                            error: err,
                        });
                    }
                }
            }
            Job::PreResolve {
                track,
                local_override,
            } => match resolve_for_play(
                &track,
                local_override.as_deref(),
                false,
                false,
                &ytdlp,
                &cache,
            ) {
                Ok(request) => {
                    tx.send(JobResult::PreResolved {
                        request: Box::new(request),
                    });
                }
                Err(err) => logging::warn("worker", &format!("pre-resolve failed: {err}")),
            },
            Job::RefreshExpired {
                generation,
                track_ref,
                refresh,
                max_attempts,
            } => {
                let wanted = || latest_play_generation.load(Ordering::Acquire) == generation;
                lock(&cache).remove(&track_ref);
                let result = ytdlp
                    .renew(&track_ref, &refresh, max_attempts, wanted)
                    .map(|resolved| drop(lock(&cache).insert(track_ref, resolved)));
                if wanted() {
                    tx.send(JobResult::Refreshed(result));
                }
            }
            Job::SearchBest {
                query,
                local_tracks,
            } => match catalog.search_best(&query, &local_tracks, 25) {
                Ok(tracks) => {
                    tx.send(JobResult::SongsFound {
                        mode: SearchMode::BestAll,
                        query,
                        tracks,
                    });
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("search failed: {err}")));
                }
            },
            Job::SearchSongs { query, mode } => {
                let source = match mode {
                    SearchMode::YouTubeMusicSongs => SearchSource::YouTubeMusic,
                    SearchMode::YouTube => SearchSource::YouTube,
                    SearchMode::SoundCloud => SearchSource::SoundCloud,
                    SearchMode::BestAll
                    | SearchMode::YouTubeMusicAlbums
                    | SearchMode::YouTubeMusicArtists
                    | SearchMode::Library => {
                        continue;
                    }
                };
                match catalog.search_songs(source, &query, 20) {
                    Ok(tracks) => {
                        tx.send(JobResult::SongsFound {
                            mode,
                            query,
                            tracks,
                        });
                    }
                    Err(err) => {
                        tx.send(JobResult::Error(format!("search failed: {err}")));
                    }
                }
            }
            Job::SearchAlbums { query } => match catalog.search_ytm_albums_fast(&query, 12) {
                Ok(albums) => {
                    tx.send(JobResult::AlbumListFound { query, albums });
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("album search failed: {err}")));
                }
            },
            Job::FetchAlbum { browse_id } => match catalog.fetch_ytm_album(&browse_id) {
                Ok(album) => {
                    tx.send(JobResult::AlbumFetched(album));
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("album fetch failed: {err}")));
                }
            },
            Job::SearchArtists { query } => match catalog.search_ytm_artists(&query, 20) {
                Ok(artists) => {
                    tx.send(JobResult::ArtistListFound { query, artists });
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("artist search failed: {err}")));
                }
            },
            Job::FetchArtist { browse_id } => match catalog.fetch_ytm_artist(&browse_id) {
                Ok(page) => {
                    tx.send(JobResult::ArtistFetched(Box::new(page)));
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("artist fetch failed: {err}")));
                }
            },
            Job::FetchArtistMore {
                artist_id,
                artist_name,
                section,
                more,
            } => {
                let fallback = Some(artist_name.as_str());
                let more = match section {
                    ArtistSection::TopSongs => catalog
                        .fetch_ytm_artist_more_songs(&more, fallback)
                        .map(ArtistMore::Songs),
                    ArtistSection::Albums | ArtistSection::Singles => catalog
                        .fetch_ytm_artist_more_albums(&more, fallback)
                        .map(ArtistMore::Albums),
                };
                let more = more.map_err(|err| format!("artist expand failed: {err}"));
                tx.send(JobResult::ArtistMoreFetched {
                    artist_id,
                    section,
                    more,
                });
            }
            Job::FetchAlbumForQueue {
                album,
                play_next,
                shuffle_play,
            } => match catalog.fetch_ytm_album(&album.id) {
                Ok(mut full) => {
                    full.album.saved = album.saved;
                    tx.send(JobResult::AlbumForQueue {
                        full,
                        play_next,
                        shuffle_play,
                    });
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("album fetch failed: {err}")));
                }
            },
            Job::GoToArtist { name } => {
                let mut failure = None;
                let found = artist_search_queries(&name).into_iter().find_map(|q| {
                    let artists = catalog.search_ytm_artists(&q, 8);
                    let artists = artists.map_err(|err| failure = Some(err)).ok()?;
                    pick_artist(&artists, &name).cloned()
                });
                tx.send(match found {
                    None if let Some(err) = failure => {
                        JobResult::Error(format!("artist search failed: {err}"))
                    }
                    None => JobResult::NotFound(NotFoundKind::Artist),
                    Some(artist) => match catalog.fetch_ytm_artist(&artist.id) {
                        Ok(page) => JobResult::ArtistFetched(Box::new(page)),
                        Err(err) => JobResult::Error(format!("artist fetch failed: {err}")),
                    },
                });
            }
            Job::GoToAlbum { title, artist } => {
                let query = match &artist {
                    Some(a) => format!("{title} {a}"),
                    None => title.clone(),
                };
                let found = catalog
                    .search_ytm_albums_fast(&query, 10)
                    .map(|albums| pick_album(&albums, &title, artist.as_deref()).cloned());
                tx.send(match found {
                    Err(err) => JobResult::Error(format!("album search failed: {err}")),
                    Ok(None) => JobResult::NotFound(NotFoundKind::Album),
                    Ok(Some(album)) => match catalog.fetch_ytm_album(&album.id) {
                        Ok(full) => JobResult::AlbumFetched(full),
                        Err(err) => JobResult::Error(format!("album fetch failed: {err}")),
                    },
                });
            }
            Job::FetchTrackDetails { track_ref } => {
                let cached = details_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&track_ref)
                    .cloned();
                let details = match cached {
                    Some(d) => Ok(d),
                    None => match track_details::fetch_details(&track_ref) {
                        Ok(d) => {
                            details_cache
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(track_ref.clone(), d.clone());
                            Ok(d)
                        }
                        Err(err) => Err(err.to_string()),
                    },
                };
                tx.send(JobResult::TrackDetailsFetched { track_ref, details });
            }
            Job::ScanLocal { dir } => {
                let scanned = scan::scan_dir(&dir).and_then(|report| {
                    Library::open(&library_path)?
                        .record_scan(&report.tracks, &report.untagged_refs)?;
                    Ok(report)
                });
                tx.send(match scanned {
                    Ok(report) => JobResult::LocalScanned {
                        tracks: report.tracks.len(),
                        errors: report.errors.len(),
                    },
                    Err(err) => JobResult::Error(format!("scan failed: {err}")),
                });
            }
            Job::ImportPlaylist {
                path,
                default_source,
            } => {
                let name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Imported".to_string());
                let imported = import::parse_playlist_file(&path).and_then(|entries| {
                    let ImportedTracks {
                        tracks,
                        untagged,
                        skipped,
                    } = resolve_import_entries(entries, |query| {
                        catalog.search_songs(default_source, query, 1)
                    })?;
                    let id =
                        Library::open(&library_path)?.import_playlist(&name, &tracks, &untagged)?;
                    Ok((id, tracks.len(), skipped))
                });
                tx.send(match imported {
                    Ok((id, tracks, skipped)) => JobResult::PlaylistImported {
                        id,
                        name,
                        tracks,
                        skipped,
                    },
                    Err(err) => JobResult::Error(format!("playlist import failed: {err}")),
                });
            }
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct ImportedTracks {
    pub(super) tracks: Vec<TrackInfo>,
    /// Tracks named after their file.
    pub(super) untagged: HashSet<TrackRef>,
    pub(super) skipped: usize,
}

/// Finds the tracks of a playlist file. Fails if there are none at all.
pub(super) fn resolve_import_entries(
    entries: Vec<PlaylistEntry>,
    search: impl Fn(&str) -> crate::Result<Vec<TrackInfo>>,
) -> crate::Result<ImportedTracks> {
    let mut found = ImportedTracks::default();
    let mut failure = None;

    for entry in entries {
        match entry {
            PlaylistEntry::LocalPath { path, title_hint } => {
                if let Ok(tags) = tags::read_local_detailed(&path) {
                    if !tags.has_title_tag {
                        found.untagged.insert(tags.info.track_ref.clone());
                    }
                    found.tracks.push(tags.info);
                } else if path.is_file() {
                    let title = title_hint.unwrap_or_else(|| {
                        path.file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string())
                    });
                    let info = TrackInfo::new(TrackRef::Local(path), title);
                    found.untagged.insert(info.track_ref.clone());
                    found.tracks.push(info);
                } else {
                    found.skipped += 1;
                }
            }
            PlaylistEntry::DirectRef {
                track_ref,
                title_hint,
            } => {
                let title = title_hint.unwrap_or_else(|| track_ref.placeholder_title());
                found.tracks.push(TrackInfo::new(track_ref, title));
            }
            PlaylistEntry::SearchQuery {
                query,
                artist,
                title,
            } => {
                let results = search(&query).unwrap_or_else(|err| {
                    failure = Some(err);
                    Vec::new()
                });
                match results.into_iter().next() {
                    Some(mut info) => {
                        if info.artist.is_none() {
                            info.artist = artist;
                        }
                        if info.title.is_empty()
                            && let Some(t) = title
                        {
                            info.title = t;
                        }
                        found.tracks.push(info);
                    }
                    None => found.skipped += 1,
                }
            }
        }
    }

    if found.tracks.is_empty() {
        return Err(failure.unwrap_or_else(|| crate::Error::Media("no tracks found".into())));
    }
    Ok(found)
}
