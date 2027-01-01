//! Importing playlists of other services.

use std::sync::mpsc::TryRecvError;
use std::time::Instant;

use crate::catalog::FoundSong;
use crate::logging;
use crate::tui::library_views::{refresh_current_view, reload_playlists};
use crate::tui::playback::failure_message;
use crate::tui::playlist_reader::{PlaylistReader, Reading};
use crate::tui::state::Overlay;
use crate::tui::worker::{Failure, Job};
use crate::tui::{FAILURE_TOAST_DURATION, actions};
use crate::{Error, i18n};

use super::App;

impl App {
    /// Reads the playlist whose songs are being chosen.
    pub(super) fn sync_playlist_reader(&mut self) {
        let Overlay::ChooseSongs(choice) = &mut self.state.overlay else {
            self.playlist_reader = None;
            return;
        };
        if choice.reading && (self.playlist_reader.as_ref()).is_none_or(|r| r.id != choice.id) {
            self.playlist_reader = Some(PlaylistReader::spawn(choice.id.clone()));
        }
        let Some(reader) = &self.playlist_reader else {
            return;
        };
        loop {
            let reading = match reader.try_recv() {
                Ok(reading) => reading,
                // It broke before the end.
                Err(TryRecvError::Disconnected) if choice.reading => {
                    let error = Error::Media("the reader of playlists stopped".into());
                    match choice.songs.is_empty() {
                        true => Reading::First(Err(error)),
                        false => Reading::Whole(Err(error)),
                    }
                }
                Err(_) => break,
            };
            match reading {
                Reading::First(Ok(playlist)) => choice.start(playlist),
                Reading::First(Err(error)) => {
                    logging::warn("import", &format!("cannot read the playlist: {error}"));
                    self.state.overlay = Overlay::None;
                    let message = failure_message(Failure::Import, &error, self.text());
                    self.state.set_toast_for(message, FAILURE_TOAST_DURATION);
                    return;
                }
                Reading::Progress(here, total) => {
                    choice.here = here;
                    choice.total = (total > 0).then_some(total);
                }
                Reading::Whole(playlist) => {
                    if let Err(error) = &playlist {
                        logging::warn("import", &format!("only the first songs: {error}"));
                        choice.no_browser = matches!(error, Error::Unsupported(_));
                    }
                    choice.complete(playlist.ok());
                }
            }
        }
        if choice.confirmed && !choice.reading {
            actions::import_chosen_songs(&mut self.state, &self.library);
        }
    }

    /// Looks for the next song of the playlists being imported.
    pub(super) fn sync_imports(&mut self) {
        let now = Instant::now();
        if self.state.imports.is_due(now) {
            // Another window may have gone on, or the playlist may be gone.
            self.reload_imports();
            if let Some((playlist_id, position, song)) = self.state.imports.next(now) {
                self.worker.send(Job::FindSong {
                    playlist_id,
                    position,
                    song,
                });
            }
        }
        let state = &mut self.state;
        if state.overlay == Overlay::None
            && let Some(id) = state.current_playlist_id()
            && let Some(import) = state.imports.finished(id)
        {
            if import.report.is_empty() {
                return actions::close_import_report(state, &self.library, id);
            }
            let name = state.playlists.iter().find(|p| p.id == id);
            state.overlay = Overlay::ImportReport {
                playlist_id: id,
                name: name.map(|p| p.name.clone()).unwrap_or_default(),
                report: import.report.clone(),
                scroll: 0,
            };
        }
    }

    pub(super) fn reload_imports(&mut self) {
        let state = &mut self.state;
        match self.library.imports() {
            Ok(imports) => {
                if !state.imports.set(imports) {
                    return;
                }
            }
            Err(err) => return state.show_db_error(&err),
        }
        reload_playlists(&self.library, state);
        if state.current_playlist_id().is_some() {
            let _ = refresh_current_view(&self.library, state);
        }
        let imports = &state.imports;
        (state.queue_follows).take_if(|id| imports.pending(*id).is_none());
    }

    pub(super) fn on_song_found(
        &mut self,
        playlist_id: i64,
        position: i64,
        answer: crate::Result<Option<FoundSong>>,
    ) {
        let now = Instant::now();
        let Some(found) = self.state.imports.answered(answer, now) else {
            return;
        };
        let added = self
            .library
            .finish_import_song(playlist_id, position, found.as_ref());
        match added {
            Ok(true) => {}
            Ok(false) => return self.reload_imports(),
            Err(err) => {
                self.state.imports.not_saved(now);
                return self.state.show_db_error(&err);
            }
        }
        if let Some(found) = found
            && let Some(next) = self.state.follow_import(playlist_id, found.track)
        {
            self.start_track(next);
        }
        self.reload_imports();
        self.tell_import_finished(playlist_id);
    }

    fn tell_import_finished(&mut self, playlist_id: i64) {
        let state = &mut self.state;
        let Some(import) = state.imports.finished(playlist_id) else {
            return;
        };
        let to_check = import.report.len();
        if to_check == 0 {
            actions::close_import_report(state, &self.library, playlist_id);
        }
        let Some(playlist) = state.playlists.iter().find(|p| p.id == playlist_id) else {
            return;
        };
        let t = i18n::text(state.language);
        let tracks = t.tracks(playlist.track_count);
        let mut message = format!("{} \"{}\": {tracks}", t.toast_imported, playlist.name);
        if to_check > 0 {
            message.push_str(&format!(" · {to_check} {}", t.toast_import_check));
        }
        state.set_toast_for(message, FAILURE_TOAST_DURATION);
    }
}
