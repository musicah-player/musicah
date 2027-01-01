//! News about downloads, of tracks and of the programs musicah uses.

use crate::Error;
use crate::logging;
use crate::tools::ToolEvent;
use crate::tui::FAILURE_TOAST_DURATION;
use crate::tui::download_pool::DownloadEvent;
use crate::tui::library_views::refresh_local_files_view;
use crate::tui::playback::limited_message;
use crate::tui::state::{Overlay, UpdateStep, UpdateWindow};

use super::App;

impl App {
    pub(super) fn on_download(&mut self, event: DownloadEvent) {
        let DownloadEvent {
            origin,
            title,
            outcome,
        } = event;
        self.state.pending_downloads.remove(&origin);
        match outcome {
            Ok(dl) => {
                if let Err(err) = self
                    .library
                    .upsert_downloaded_track(&dl.local_info, &dl.origin)
                {
                    logging::warn(
                        "library",
                        &format!("cannot register downloaded track: {err}"),
                    );
                }
                self.state.downloaded_refs.insert(dl.origin, dl.path);
                self.state.download_batch_done += 1;
                refresh_local_files_view(&self.library, &mut self.state);
                if self.state.offline_only {
                    self.state.apply_view_transform();
                }
            }
            Err(err) => {
                if let Error::Limited(_) = err {
                    self.downloads_limited_by = Some(origin.kind());
                    self.pause_guesses(origin.kind(), &err);
                }
                self.state.download_batch_failed += 1;
                self.last_download_error = Some(format!("{title}: {err}"));
            }
        }
        if self.state.pending_downloads.is_empty() && self.state.download_batch_total > 0 {
            self.report_batch(&title);
        }
    }

    /// Sums up the downloads started together, once the last one is over.
    fn report_batch(&mut self, last_title: &str) {
        let t = self.text();
        let done = self.state.download_batch_done;
        let failed = self.state.download_batch_failed;
        let total = self.state.download_batch_total;
        let msg = if let Some(source) = self.downloads_limited_by.take() {
            let reason = limited_message(source, t);
            format!("{}: {done}/{total}. {reason}", t.toast_download_done_many)
        } else if failed == 0 && total == 1 {
            format!("{}: {last_title}", t.toast_download_done_one)
        } else if failed == 0 {
            format!("{}: {done}", t.toast_download_done_many)
        } else if done == 0 {
            let detail = self
                .last_download_error
                .as_deref()
                .unwrap_or(t.toast_download_failed);
            format!("{}: {detail}", t.toast_download_failed)
        } else {
            format!(
                "{}: {done}/{total} ({failed} {})",
                t.toast_download_done_many, t.errors_word
            )
        };
        if failed == 0 {
            self.state.set_toast(msg);
        } else {
            self.state.set_toast_for(msg, FAILURE_TOAST_DURATION);
        }
        self.state.download_batch_total = 0;
        self.state.download_batch_done = 0;
        self.state.download_batch_failed = 0;
        self.last_download_error = None;
    }

    /// Offers the new version when no window is open, and starts it once it is
    /// installed and nothing is being downloaded.
    pub(super) fn sync_update(&mut self) {
        match &self.state.overlay {
            Overlay::None => {
                if let Some(version) = self.update_to_offer.take() {
                    self.state.overlay = Overlay::Update(UpdateWindow::new(version));
                }
            }
            Overlay::Update(window) if self.state.pending_downloads.is_empty() => {
                if let UpdateStep::Ready(program) = &window.step {
                    self.start_instead = Some(program.clone());
                    self.state.should_quit = true;
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_tool_event(&mut self, event: ToolEvent) {
        let t = self.text();
        let window = match &mut self.state.overlay {
            Overlay::Update(window) => Some(window),
            _ => None,
        };
        let message = match event {
            ToolEvent::Installing => t.tools_installing.to_string(),
            ToolEvent::Updated(version) => format!("{} {version}", t.tools_updated),
            ToolEvent::InstallFailed(reason) => format!("{}: {reason}", t.tools_failed),
            ToolEvent::RolledBack(version) => format!("{} {version}", t.tools_rolled_back),
            ToolEvent::NewMusicah {
                version,
                just_found,
            } => {
                self.new_version = Some(version.clone());
                // Once a day is enough to ask.
                if just_found {
                    self.update_to_offer = Some(version);
                    return;
                }
                self.new_version_notice().unwrap_or_default()
            }
            ToolEvent::MusicahUpdating(percent) => {
                if let Some(window) = window {
                    window.step = UpdateStep::Working(percent);
                }
                return;
            }
            ToolEvent::MusicahUpdated(program) => {
                self.new_version = None;
                if let Some(window) = window {
                    window.step = UpdateStep::Ready(program);
                    return;
                }
                t.toast_updated.to_string()
            }
            ToolEvent::MusicahNotUpdated(reason) => {
                if let Some(window) = window {
                    window.step = UpdateStep::Failed(reason);
                    return;
                }
                format!("{}: {reason}", t.update_failed)
            }
        };
        self.state.set_toast_for(message, FAILURE_TOAST_DURATION);
    }
}
