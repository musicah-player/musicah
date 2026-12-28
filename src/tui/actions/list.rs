//! Actions on the list in the middle: going back, sorting and filtering.

use crate::i18n::{self, Text};
use crate::library::Library;
use crate::tui::library_views::go_back;
use crate::tui::sort::{SortKey, SortSpec};
use crate::tui::state::{AppState, MainView, Overlay, Pane};

pub(in crate::tui) fn go_back_or_clear_filter(state: &mut AppState, library: &Library) {
    if state.pane != Pane::Main {
        return;
    }
    if state.clear_view_filter() {
        state.set_toast(i18n::text(state.language).toast_filter_cleared);
    } else {
        go_back(library, state);
    }
}

/// Changes the order with `change`, and says which one it is now.
pub(in crate::tui) fn change_sort(
    state: &mut AppState,
    change: impl FnOnce(&mut AppState) -> Option<SortSpec>,
) {
    let t = i18n::text(state.language);
    let is_album_list = matches!(state.main_view, MainView::AlbumList { .. });
    if let Some(spec) = change(state) {
        let label = format_sort_toast(spec.key, spec.dir, is_album_list, t);
        state.set_toast(format!("{}: {label}", t.toast_sort));
    }
}

fn format_sort_toast(
    key: SortKey,
    dir: crate::tui::sort::SortDir,
    is_album_list: bool,
    t: &Text,
) -> String {
    let label = key.label(is_album_list, t);
    if key == SortKey::Default {
        label.to_string()
    } else {
        format!("{label} {}", dir.arrow())
    }
}

pub(in crate::tui) fn open_filter(state: &mut AppState) {
    if matches!(state.main_view, MainView::Artist { .. }) {
        return;
    }
    // A view arriving now would change what is being filtered.
    state.abandon_page();
    state.pane = Pane::Main;
    state.overlay = Overlay::FilterList {
        query: state.view_filter.clone(),
        previous: state.view_filter.clone(),
    };
}

/// Shows only the tracks that play without a network, or all of them again.
pub(in crate::tui) fn toggle_offline_only(state: &mut AppState) {
    let t = i18n::text(state.language);
    if !state.offline_only && !state.supports_offline_filter() {
        state.set_toast(t.toast_offline_unavailable);
        return;
    }
    let enabled = state.toggle_offline_only();
    state.set_toast(if enabled {
        t.toast_offline_on
    } else {
        t.toast_offline_off
    });
}
