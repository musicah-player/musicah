//! What each job does.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};

use crate::catalog::Catalog;
use crate::config::SearchSource;
use crate::import::{self, PlaylistEntry};
use crate::library::Library;
use crate::logging;
use crate::source::StreamRefresh;
use crate::source::scan::{self, ScanReport};
use crate::source::tags;
use crate::source::ytdlp::YtDlp;
use crate::track_details::{self, TrackDetails};
use crate::tui::state::{ArtistSection, SearchMode};
use crate::types::{MediaRequest, TrackInfo, TrackRef};

use super::ahead::Ahead;
use super::lookup::{artist_search_queries, pick_album, pick_artist};
use super::resolve::{Way, lock, resolve_for_play};
use super::{
    ArtistMore, Cache, DetailsCache, Failure, Job, JobResult, NotFoundKind, Reply, Request,
};

/// Runs the jobs of one thread.
pub(super) struct JobRunner {
    pub(super) db_path: PathBuf,
    pub(super) ytdlp: YtDlp,
    pub(super) catalog: Catalog,
    pub(super) cache: Cache,
    pub(super) details_cache: DetailsCache,
    pub(super) ahead: Arc<Ahead>,
    pub(super) latest_play_generation: Arc<AtomicU64>,
    pub(super) latest_soundcloud_search: Arc<AtomicU64>,
}

impl JobRunner {
    /// Works until the [`super::Worker`] is gone.
    pub(super) fn run(&self, requests: &Receiver<Request>, replies: &Sender<Reply>) {
        while let Ok(Request { activity, job }) = requests.recv() {
            if let Some(result) = self.perform(job) {
                // Nobody listens any more while the program closes: not an error.
                let _ = replies.send(Reply { activity, result });
            }
        }
    }

    /// `None` when there is nothing to tell, such as for a track that is no
    /// longer wanted.
    fn perform(&self, job: Job) -> Option<JobResult> {
        Some(match job {
            Job::ResolveAndPlay {
                generation,
                track,
                local_override,
                force_refresh,
                use_fallback_format,
            } => {
                self.ahead.wait_for(&track.track_ref);
                if !self.is_wanted(generation) {
                    return None;
                }
                let override_path = local_override.as_deref();
                let way = if force_refresh {
                    Way::Again {
                        fallback_format: use_fallback_format,
                    }
                } else {
                    Way::Quick
                };
                match self.resolve(&track, override_path, way) {
                    Ok(request) => JobResult::Resolved {
                        generation,
                        request: Box::new(request),
                    },
                    Err(error) => {
                        logging::warn("worker", &format!("resolve failed: {error}"));
                        JobResult::ResolveError { generation, error }
                    }
                }
            }
            Job::PreResolve {
                track,
                local_override,
            } => {
                self.ahead.wait_for(&track.track_ref);
                match self.resolve(&track, local_override.as_deref(), Way::Quick) {
                    Ok(request) => JobResult::PreResolved {
                        request: Box::new(request),
                    },
                    Err(error) => {
                        logging::warn("worker", &format!("pre-resolve failed: {error}"));
                        JobResult::LookAheadFailed {
                            source: track.track_ref.kind(),
                            error,
                        }
                    }
                }
            }
            Job::LookAhead { track_ref } => {
                let source = track_ref.kind();
                let error = self.look_ahead(track_ref).err()?;
                logging::info("worker", &format!("look-ahead failed: {error}"));
                JobResult::LookAheadFailed { source, error }
            }
            Job::RefreshExpired {
                generation,
                track_ref,
                refresh,
                max_attempts,
            } => {
                let result = self.renew(generation, track_ref, &refresh, max_attempts);
                if !self.is_wanted(generation) {
                    return None;
                }
                JobResult::Refreshed(result)
            }
            Job::SearchBest {
                query,
                local_tracks,
            } => match self.catalog.search_best(&query, &local_tracks, 50) {
                Ok(tracks) => JobResult::SongsFound {
                    mode: SearchMode::BestAll,
                    query,
                    tracks,
                },
                Err(err) => JobResult::Failed(Failure::Search, err),
            },
            Job::SearchSoundCloudToo {
                number,
                query,
                found,
            } => {
                if self.latest_soundcloud_search.load(Ordering::Acquire) != number {
                    return None;
                }
                let found = self.catalog.search_soundcloud_beyond(&query, &found);
                // There are results already: a failure is not worth a message.
                let tracks = found.unwrap_or_else(|err| {
                    logging::warn("catalog", &format!("SoundCloud search failed: {err}"));
                    Vec::new()
                });
                JobResult::SoundCloudFound { number, tracks }
            }
            Job::Connect => {
                self.catalog.connect();
                return None;
            }
            Job::SearchSongs { query, mode } => {
                let source = match mode {
                    SearchMode::YouTubeMusicSongs => SearchSource::YouTubeMusic,
                    SearchMode::YouTube => SearchSource::YouTube,
                    SearchMode::SoundCloud => SearchSource::SoundCloud,
                    SearchMode::BestAll
                    | SearchMode::YouTubeMusicAlbums
                    | SearchMode::YouTubeMusicArtists
                    | SearchMode::Library => return None,
                };
                let found = match source {
                    SearchSource::YouTubeMusic => self.catalog.search_popular_songs(&query),
                    _ => self.catalog.search_songs(source, &query, 20),
                };
                match found {
                    Ok(tracks) => JobResult::SongsFound {
                        mode,
                        query,
                        tracks,
                    },
                    Err(err) => JobResult::Failed(Failure::Search, err),
                }
            }
            Job::SearchAlbums { query } => match self.catalog.search_ytm_albums(&query, 12) {
                Ok(albums) => JobResult::AlbumListFound { query, albums },
                Err(err) => JobResult::Failed(Failure::Search, err),
            },
            Job::SearchArtists { query } => match self.catalog.search_ytm_artists(&query, 20) {
                Ok(artists) => JobResult::ArtistListFound { query, artists },
                Err(err) => JobResult::Failed(Failure::Search, err),
            },
            Job::FetchAlbum { browse_id } => self.fetch_album(&browse_id),
            Job::FetchArtist { browse_id } => self.fetch_artist(&browse_id),
            Job::FetchArtistMore {
                artist_id,
                artist_name,
                section,
                more,
            } => {
                let fallback = Some(artist_name.as_str());
                let more = match section {
                    ArtistSection::TopSongs => self
                        .catalog
                        .fetch_ytm_artist_more_songs(&more, fallback)
                        .map(ArtistMore::Songs),
                    ArtistSection::Albums | ArtistSection::Singles => self
                        .catalog
                        .fetch_ytm_artist_more_albums(&more, fallback)
                        .map(ArtistMore::Albums),
                };
                JobResult::ArtistMoreFetched {
                    artist_id,
                    section,
                    more,
                }
            }
            Job::FetchAlbumForQueue {
                album,
                play_next,
                shuffle_play,
            } => match self.catalog.fetch_ytm_album(&album.id) {
                Ok(mut full) => {
                    full.album.saved = album.saved;
                    JobResult::AlbumForQueue {
                        full,
                        play_next,
                        shuffle_play,
                    }
                }
                Err(err) => JobResult::Failed(Failure::Album, err),
            },
            Job::GoToArtist { name } => self.go_to_artist(&name),
            Job::GoToAlbum { title, artist } => self.go_to_album(&title, artist.as_deref()),
            Job::FetchTrackDetails { track_ref } => JobResult::TrackDetailsFetched {
                details: self.track_details(&track_ref),
                track_ref,
            },
            Job::ScanLocal { dir } => match self.scan(&dir) {
                Ok(report) => JobResult::LocalScanned {
                    tracks: report.tracks.len(),
                    errors: report.errors.len(),
                },
                Err(err) => JobResult::Failed(Failure::Scan, err),
            },
            Job::ImportPlaylist {
                path,
                default_source,
            } => self
                .import_playlist(&path, default_source)
                .unwrap_or_else(|err| JobResult::Failed(Failure::Import, err)),
            Job::FindSong {
                playlist_id,
                position,
                song,
            } => JobResult::SongFound {
                playlist_id,
                position,
                answer: self.catalog.find_song(&song),
            },
        })
    }

    /// Whether the user still waits for the track with this number.
    fn is_wanted(&self, generation: u64) -> bool {
        self.latest_play_generation.load(Ordering::Acquire) == generation
    }

    fn resolve(
        &self,
        track: &TrackInfo,
        local_override: Option<&Path>,
        way: Way,
    ) -> crate::Result<MediaRequest> {
        resolve_for_play(track, local_override, way, &self.ytdlp, &self.cache)
    }

    fn look_ahead(&self, track_ref: TrackRef) -> crate::Result<()> {
        let streams = lock(&self.cache);
        let known = streams.is_known(&track_ref);
        drop(streams);
        if known || !self.ahead.begin(&track_ref) {
            return Ok(());
        }
        let result = match track_ref {
            TrackRef::YouTube(_) => self.ytdlp.resolve_only_quickly(&track_ref),
            _ => self.ytdlp.resolve_quickly(&track_ref),
        };
        lock(&self.cache).keep(&track_ref, &result);
        self.ahead.end();
        result.map(drop)
    }

    fn renew(
        &self,
        generation: u64,
        track_ref: TrackRef,
        refresh: &StreamRefresh,
        max_attempts: u32,
    ) -> crate::Result<()> {
        lock(&self.cache).resolved.remove(&track_ref);
        let wanted = || self.is_wanted(generation);
        let resolved = self
            .ytdlp
            .renew(&track_ref, refresh, max_attempts, wanted)?;
        lock(&self.cache).resolved.insert(track_ref, resolved);
        Ok(())
    }

    fn fetch_album(&self, browse_id: &str) -> JobResult {
        match self.catalog.fetch_ytm_album(browse_id) {
            Ok(album) => JobResult::AlbumFetched(album),
            Err(err) => JobResult::Failed(Failure::Album, err),
        }
    }

    fn fetch_artist(&self, browse_id: &str) -> JobResult {
        match self.catalog.fetch_ytm_artist(browse_id) {
            Ok(page) => JobResult::ArtistFetched(Box::new(page)),
            Err(err) => JobResult::Failed(Failure::Artist, err),
        }
    }

    fn go_to_artist(&self, name: &str) -> JobResult {
        let mut failure = None;
        let found = artist_search_queries(name).into_iter().find_map(|q| {
            let artists = self.catalog.search_ytm_artists(&q, 8);
            let artists = artists.map_err(|err| failure = Some(err)).ok()?;
            pick_artist(&artists, name).cloned()
        });
        match (found, failure) {
            (Some(artist), _) => self.fetch_artist(&artist.id),
            (None, Some(err)) => JobResult::Failed(Failure::Artist, err),
            (None, None) => JobResult::NotFound(NotFoundKind::Artist),
        }
    }

    fn go_to_album(&self, title: &str, artist: Option<&str>) -> JobResult {
        let query = match artist {
            Some(artist) => format!("{title} {artist}"),
            None => title.to_string(),
        };
        match self.catalog.search_ytm_albums(&query, 10) {
            Ok(albums) => match pick_album(&albums, title, artist) {
                Some(album) => self.fetch_album(&album.id),
                None => JobResult::NotFound(NotFoundKind::Album),
            },
            Err(err) => JobResult::Failed(Failure::Album, err),
        }
    }

    fn track_details(&self, track_ref: &TrackRef) -> Result<TrackDetails, String> {
        let cache = || self.details_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(details) = cache().get(track_ref) {
            return Ok(details.clone());
        }
        let details = track_details::fetch_details(track_ref).map_err(|err| err.to_string())?;
        cache().insert(track_ref.clone(), details.clone());
        Ok(details)
    }

    fn scan(&self, dir: &Path) -> crate::Result<ScanReport> {
        let report = scan::scan_dir(dir)?;
        Library::open(&self.db_path)?.record_scan(&report.tracks, &report.untagged_refs)?;
        Ok(report)
    }

    fn import_playlist(&self, path: &Path, source: SearchSource) -> crate::Result<JobResult> {
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Imported".to_string());
        let entries = import::parse_playlist_file(path)?;
        let found =
            resolve_import_entries(entries, |query| self.catalog.search_songs(source, query, 1))?;
        let library = Library::open(&self.db_path)?;
        let id = library.import_playlist(&name, &found.tracks, &found.untagged)?;
        Ok(JobResult::PlaylistImported {
            id,
            name,
            tracks: found.tracks.len(),
            skipped: found.skipped,
        })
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
