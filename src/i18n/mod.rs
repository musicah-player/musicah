//! Texts of the interface in English and Italian.
//!
//! They are the fields of [`Text`], so a missing translation does not compile.

mod en;
mod it;

use serde::{Deserialize, Serialize};

use crate::keymap::Action;

use en::EN;
use it::IT;

/// Supported interface languages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    #[serde(alias = "english", alias = "en_US", alias = "en-US")]
    En,
    #[serde(
        alias = "italian",
        alias = "italiano",
        alias = "it_IT",
        alias = "it-IT"
    )]
    It,
}

impl Language {
    pub fn toggle(self) -> Self {
        match self {
            Language::En => Language::It,
            Language::It => Language::En,
        }
    }

    pub fn native_name(self) -> &'static str {
        match self {
            Language::En => "English",
            Language::It => "Italiano",
        }
    }
}

/// Section of the commands: the ones about the focused pane are listed first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpScope {
    Playback,
    Track,
    List,
    Queue,
    Navigation,
    General,
}

impl HelpScope {
    pub fn label(self, text: &Text) -> &'static str {
        text.help_scopes[self as usize]
    }
}

/// Complete static UI string table for one [`Language`].
pub struct Text {
    // Header
    pub repeat_label: &'static str,
    pub repeat_off: &'static str,
    pub repeat_all: &'static str,
    pub repeat_one: &'static str,
    pub shuffle_label: &'static str,
    pub on: &'static str,
    pub off: &'static str,
    pub f1_menu: &'static str,

    // Navigation / panes
    pub pane_library: &'static str,
    pub pane_playlists: &'static str,
    pub pane_queue: &'static str,
    pub nav_favorites: &'static str,
    pub nav_saved_albums: &'static str,
    pub nav_artists: &'static str,
    pub nav_local_files: &'static str,
    pub nav_recently_played: &'static str,
    pub nav_most_played: &'static str,
    pub nav_search: &'static str,

    // Now playing / empty states
    pub nothing_playing: &'static str,
    pub press_slash_hint: &'static str,
    pub empty_albums: &'static str,
    pub empty_queue: &'static str,
    pub unknown_artist: &'static str,
    pub tracks_word: &'static str,
    pub album_saved_badge: &'static str,
    pub album_save_hint: &'static str,
    pub source_local: &'static str,

    // Search modes
    pub search_best_all: &'static str,
    pub search_ytm_songs: &'static str,
    pub search_ytm_albums: &'static str,
    pub search_youtube: &'static str,
    pub search_soundcloud: &'static str,
    pub search_library: &'static str,

    // Modals
    pub modal_search_title: &'static str,
    pub modal_search_hint: &'static str,
    pub modal_new_playlist_title: &'static str,
    pub modal_new_playlist_prompt: &'static str,
    pub modal_new_playlist_hint: &'static str,
    pub modal_delete_playlist_title: &'static str,
    pub modal_delete_playlist_prompt: &'static str,
    pub modal_delete_playlist_hint: &'static str,
    pub modal_import_title: &'static str,
    pub modal_import_prompt: &'static str,
    pub modal_import_hint: &'static str,
    pub modal_add_to_playlist_prefix: &'static str,
    pub modal_add_to_playlist_suffix: &'static str,

    // Track info modal
    pub info_title: &'static str,
    pub info_hint: &'static str,
    pub info_loading_details: &'static str,
    pub info_section_general: &'static str,
    pub info_section_audio: &'static str,
    pub info_section_credits: &'static str,
    pub info_section_description: &'static str,
    pub info_field_title: &'static str,
    pub info_field_artist: &'static str,
    pub info_field_album: &'static str,
    pub info_field_track: &'static str,
    pub info_field_year: &'static str,
    pub info_field_duration: &'static str,
    pub info_field_source: &'static str,
    pub info_field_channel: &'static str,
    pub info_field_genre: &'static str,
    pub info_field_label: &'static str,
    pub info_field_copyright: &'static str,
    pub info_field_stats: &'static str,
    pub info_field_library: &'static str,
    pub info_field_location: &'static str,
    pub info_field_format: &'static str,
    pub info_field_bitrate: &'static str,
    pub info_field_filesize: &'static str,
    pub info_field_loudness: &'static str,
    pub info_field_gain: &'static str,
    pub info_field_license: &'static str,
    pub info_plays: &'static str,
    pub info_favorite: &'static str,
    pub info_views: &'static str,
    /// After a short number: thousands, millions, billions.
    pub count_units: [&'static str; 3],
    pub decimal_mark: &'static str,
    pub thousands_mark: char,
    pub info_likes: &'static str,
    pub info_reposts: &'static str,
    pub info_not_measured: &'static str,
    /// Where the loudness comes from, when musicah measured it.
    pub info_measured: &'static str,
    pub info_no_extra: &'static str,

    // Busy / toast templates
    pub busy_loading: &'static str,
    pub busy_retrying: &'static str,
    pub busy_searching_best: &'static str,
    pub busy_searching_albums: &'static str,
    pub busy_searching: &'static str,
    pub busy_opening_album: &'static str,
    pub busy_scanning: &'static str,
    pub busy_importing: &'static str,
    pub toast_refreshing_stream: &'static str,
    pub toast_stream_refreshed: &'static str,
    pub toast_refresh_failed: &'static str,
    pub toast_audio_error: &'static str,
    pub toast_db_error: &'static str,
    pub toast_config_ignored: &'static str,
    pub toast_found_tracks: &'static str,
    pub toast_found_tracks_library: &'static str,
    pub toast_found_albums: &'static str,
    pub toast_scan_done: &'static str,
    pub errors_word: &'static str,
    pub toast_imported: &'static str,
    pub toast_imported_skipped: &'static str,
    pub toast_import_check: &'static str,
    pub toast_import_wrong_link: &'static str,
    pub fail_not_public: &'static str,
    pub import_going_on: &'static str,
    pub import_paused: &'static str,
    pub choose_hint: &'static str,
    pub choose_reading: &'static str,
    pub choose_waiting: &'static str,
    pub choose_chosen: &'static str,
    pub choose_incomplete: &'static str,
    pub choose_no_browser: &'static str,
    pub choose_cut: &'static str,
    pub choose_nameless: &'static str,
    pub import_missing: &'static str,
    pub import_doubtful: &'static str,
    pub toast_repeat: &'static str,
    pub toast_shuffle: &'static str,
    pub toast_saved_favorite: &'static str,
    pub toast_removed_favorite: &'static str,
    pub toast_saved_album: &'static str,
    pub toast_removed_album: &'static str,
    pub toast_queued: &'static str,
    pub toast_play_next: &'static str,
    pub toast_playlist_created: &'static str,
    pub toast_playlist_deleted: &'static str,
    pub toast_delete_cancelled: &'static str,
    pub toast_removed_from_playlist: &'static str,
    pub toast_added_to_playlist: &'static str,
    pub toast_queue_cleared: &'static str,
    pub toast_language_changed: &'static str,
    pub toast_no_track_selected: &'static str,
    pub toast_already_local: &'static str,
    pub toast_already_downloaded: &'static str,
    pub toast_already_queued_dl: &'static str,
    pub toast_download_unsupported: &'static str,
    pub toast_download_queued: &'static str,
    pub toast_download_done_one: &'static str,
    pub toast_download_done_many: &'static str,
    pub toast_download_failed: &'static str,
    pub library_search_prefix: &'static str,

    // Artists, album actions, search pills & history
    pub search_ytm_artists: &'static str,
    pub pill_best: &'static str,
    pub pill_songs: &'static str,
    pub pill_albums: &'static str,
    pub pill_artists: &'static str,
    pub pill_library: &'static str,
    pub busy_searching_artists: &'static str,
    pub busy_opening_artist: &'static str,
    pub busy_loading_more: &'static str,
    pub busy_finding_artist: &'static str,
    pub busy_finding_album: &'static str,
    pub toast_found_artists: &'static str,
    pub artist_top_songs: &'static str,
    pub artist_albums: &'static str,
    pub artist_singles: &'static str,
    pub artist_show_all: &'static str,
    pub artist_loading: &'static str,
    pub empty_artists: &'static str,
    pub toast_album_queued: &'static str,
    pub toast_album_play_next: &'static str,
    pub toast_artist_not_found: &'static str,
    pub toast_album_not_found: &'static str,
    pub toast_no_artist_info: &'static str,
    pub toast_no_album_info: &'static str,

    // Organization: sorting, filtering, playlist management, offline & history views
    pub albums_word: &'static str,
    pub sort_default: &'static str,
    pub sort_title: &'static str,
    pub sort_artist: &'static str,
    pub sort_album: &'static str,
    pub sort_duration: &'static str,
    pub sort_plays: &'static str,
    pub sort_recent: &'static str,
    pub sort_year: &'static str,
    pub filter_label: &'static str,
    pub offline_only_badge: &'static str,
    pub modal_filter_title: &'static str,
    pub modal_filter_prompt: &'static str,
    pub modal_filter_hint: &'static str,
    pub modal_rename_playlist_title: &'static str,
    pub modal_rename_playlist_prompt: &'static str,
    pub modal_rename_playlist_hint: &'static str,
    pub modal_save_queue_title: &'static str,
    pub modal_save_queue_prompt: &'static str,
    pub modal_save_queue_hint: &'static str,
    pub toast_sort: &'static str,
    pub toast_filter_cleared: &'static str,
    pub toast_offline_on: &'static str,
    pub toast_offline_off: &'static str,
    pub toast_playlist_renamed: &'static str,
    pub toast_playlist_reorder_blocked: &'static str,
    pub toast_added_duplicate_suffix: &'static str,
    pub toast_queue_empty: &'static str,
    pub toast_queue_saved: &'static str,
    pub toast_shuffle_playing: &'static str,
    // Contextual hints, empty states and undo
    pub key_enter: &'static str,
    pub hint_play: &'static str,
    pub hint_open: &'static str,
    pub hint_queue: &'static str,
    pub hint_playlist: &'static str,
    pub hint_save_album: &'static str,
    pub hint_remove: &'static str,
    pub hint_move_up: &'static str,
    pub hint_save: &'static str,
    pub hint_clear: &'static str,
    pub hint_everything: &'static str,
    pub hint_lyrics: &'static str,
    pub hint_show_queue: &'static str,
    pub hint_pause: &'static str,
    pub hint_next: &'static str,
    pub hint_undo: &'static str,
    pub hint_back: &'static str,
    pub hint_search: &'static str,
    pub hint_new_playlist: &'static str,
    pub hint_rename: &'static str,
    pub hint_delete: &'static str,
    pub hint_favorite: &'static str,
    pub hint_menu: &'static str,
    pub hint_close: &'static str,
    pub empty_favorites: &'static str,
    pub empty_local: &'static str,
    pub empty_history: &'static str,
    pub empty_playlist: &'static str,
    pub empty_results: &'static str,
    pub empty_filtered: &'static str,
    pub empty_offline: &'static str,
    pub empty_playlists: &'static str,
    pub modal_new_playlist_row: &'static str,
    pub modal_picker_hint: &'static str,
    pub help_no_match: &'static str,
    pub toast_removed_from_queue: &'static str,
    pub toast_undone: &'static str,
    pub toast_nothing_to_undo: &'static str,
    pub toast_lyrics: &'static str,
    pub pane_lyrics: &'static str,
    pub lyrics_loading: &'static str,
    pub lyrics_missing: &'static str,
    pub lyrics_failed: &'static str,
    pub lyrics_guessed: &'static str,
    pub toast_meters: &'static str,
    pub undo_suffix: &'static str,
    pub info_field_dropouts: &'static str,
    pub volume_label: &'static str,
    pub track_one: &'static str,
    pub album_one: &'static str,
    pub hint_sections: &'static str,
    pub fail_age: &'static str,
    pub fail_protected: &'static str,
    pub fail_unavailable: &'static str,
    pub fail_ffmpeg: &'static str,
    pub fail_offline: &'static str,
    /// After the name of the source.
    pub fail_limited: &'static str,
    pub fail_generic: &'static str,
    pub fail_skipping: &'static str,
    pub toast_search_failed: &'static str,
    pub toast_album_failed: &'static str,
    pub toast_artist_failed: &'static str,
    pub toast_scan_failed: &'static str,
    pub toast_import_failed: &'static str,
    pub fail_no_connection: &'static str,
    pub fail_too_many: &'static str,
    pub tools_installing: &'static str,
    pub tools_updated: &'static str,
    pub tools_failed: &'static str,
    pub tools_rolled_back: &'static str,
    /// After `musicah` and the version.
    pub new_musicah: &'static str,
    pub update_title: &'static str,
    pub update_from: &'static str,
    pub update_what: &'static str,
    pub update_now: &'static str,
    pub update_later: &'static str,
    pub update_hint: &'static str,
    pub update_working: &'static str,
    pub update_waiting: &'static str,
    pub update_working_hint: &'static str,
    pub update_retry: &'static str,
    pub update_close: &'static str,
    pub update_failed_hint: &'static str,
    pub toast_updated: &'static str,
    pub news_title: &'static str,
    pub news_version: &'static str,
    /// What is new and how to use it, the most important first. They are about
    /// the version in `tui/news.rs`.
    pub news: &'static [(&'static str, &'static str)],
    /// Only for the copies that update themselves.
    pub news_updates: (&'static str, &'static str),
    pub news_hint: &'static str,
    pub update_done: &'static str,
    pub update_current: &'static str,
    pub update_not_ours: &'static str,
    pub update_failed: &'static str,
    pub toast_offline_unavailable: &'static str,
    pub key_space: &'static str,
    pub key_delete: &'static str,
    pub key_insert: &'static str,
    pub key_home: &'static str,
    pub key_end: &'static str,
    pub key_page_up: &'static str,
    pub key_page_down: &'static str,
    pub key_shift: &'static str,
    pub tab_commands: &'static str,
    pub tab_settings: &'static str,
    pub help_type_to_search: &'static str,
    pub hint_change_key: &'static str,
    pub hint_reset: &'static str,
    pub hint_change: &'static str,
    pub hint_cancel: &'static str,
    pub key_press: &'static str,
    pub key_none: &'static str,
    pub key_fixed: &'static str,
    pub key_reserved: &'static str,
    pub key_unusable: &'static str,
    pub key_taken: &'static str,
    pub key_take: &'static str,
    pub set_language: &'static str,
    pub set_language_note: &'static str,
    pub set_folder: &'static str,
    pub set_folder_note: &'static str,
    pub set_output: &'static str,
    pub set_output_system: &'static str,
    pub set_output_note: &'static str,
    pub set_loudness: &'static str,
    pub set_loudness_note: &'static str,
    pub set_source: &'static str,
    pub set_source_note: &'static str,
    pub set_lyrics: &'static str,
    pub set_lyrics_note: &'static str,
    pub set_meters: &'static str,
    pub set_meters_note: &'static str,
    pub set_next_start: &'static str,
    pub toast_settings_not_saved: &'static str,
    pub toast_folder_missing: &'static str,
    pub toast_keys_ignored: &'static str,
    /// Labels indexed by [`HelpScope`].
    pub help_scopes: [&'static str; 6],
    /// What a command does.
    pub action: fn(Action) -> &'static str,
    pub about: AboutText,
}

/// Labels of the information screen (`musicah --info`).
pub struct AboutText {
    pub author: &'static str,
    pub build: &'static str,
    pub system: &'static str,
    pub audio: &'static str,
    pub library: &'static str,
    pub plays: &'static str,
    pub top_artist: &'static str,
    pub top_track: &'static str,
    pub missing: &'static str,
    pub managed: &'static str,
    pub no_output: &'static str,
    pub speakers: &'static str,
    pub headphones: &'static str,
    pub headset: &'static str,
    pub built_in: &'static str,
    pub network: &'static str,
    pub virtual_output: &'static str,
    pub stereo: &'static str,
    pub channels: &'static str,
    pub favorite_one: &'static str,
    pub favorites: &'static str,
    pub playlist_one: &'static str,
    pub playlists: &'static str,
    pub play_one: &'static str,
    pub play_many: &'static str,
    pub about_time: &'static str,
    pub development: &'static str,
    pub up_to_date: &'static str,
    pub update_available: &'static str,
    pub update_unknown: &'static str,
}

impl Text {
    /// "1 track", "12 tracks".
    pub fn tracks(&self, count: usize) -> String {
        counted(count, self.track_one, self.tracks_word)
    }

    /// "1 album", "12 albums".
    pub fn albums(&self, count: usize) -> String {
        counted(count, self.album_one, self.albums_word)
    }
}

pub(crate) fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

pub fn text(lang: Language) -> &'static Text {
    match lang {
        Language::En => &EN,
        Language::It => &IT,
    }
}

#[cfg(test)]
mod tests;
