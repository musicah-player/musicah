//! The window with the songs of a playlist to import.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, ListItem, Paragraph};

use crate::catalog::SharedSong;
use crate::i18n::Text;
use crate::tui::state::SongChoice;
use crate::types::format_duration;

use super::modals::{centered_rect, modal_block};
use super::rows::{draw_rows, selection_prefix};
use super::style::{ACCENT, MUTED, NOTICE, SECONDARY, bold};
use super::text::{text_width, truncate_chars};

pub(super) fn draw_song_choice(frame: &mut Frame<'_>, choice: &SongChoice, t: &Text) {
    let screen = frame.area();
    let height = screen.height.saturating_sub(4);
    let area = centered_rect(screen.width.saturating_sub(6).min(100), height, screen);
    let name = match choice.name.as_str() {
        "" => t.modal_import_title,
        name => name,
    };
    let name = truncate_chars(name, usize::from(area.width.saturating_sub(6)));
    let block = modal_block(format!(" {name} "))
        .title_bottom(Line::styled(format!(" {} ", t.choose_hint), MUTED));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);

    let [heading, list] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    let (text, color) = heading_text(choice, t);
    let text = truncate_chars(&text, usize::from(heading.width));
    frame.render_widget(Paragraph::new(Line::styled(text, color)), heading);
    let width = usize::from(list.width);
    draw_rows(
        frame,
        list,
        choice.songs.len(),
        choice.selected,
        |i, selected| song_row(&choice.songs[i], choice.is_chosen(i), selected, width),
    );
}

fn heading_text(choice: &SongChoice, t: &Text) -> (String, Style) {
    let notice = Style::default().fg(NOTICE);
    if choice.reading {
        let what = match choice.confirmed {
            true => t.choose_waiting,
            false => t.choose_reading,
        };
        let text = match choice.total {
            Some(total) => format!("{what} {} / {total}", choice.here.min(total)),
            None => what.to_owned(),
        };
        return (text, notice);
    }
    let count = choice.chosen().len();
    let chosen = format!("{}: {count} / {}", t.choose_chosen, choice.songs.len());
    match choice.total {
        None => {
            let why = match choice.no_browser {
                true => t.choose_no_browser,
                false => t.choose_incomplete,
            };
            (format!("{chosen} · {why}"), notice)
        }
        Some(total) if choice.is_cut() => (format!("{chosen} · {} {total}", t.choose_cut), notice),
        // Spotify does not name the songs that it no longer has, or not here.
        Some(total) if total > choice.songs.len() => {
            let nameless = total - choice.songs.len();
            (
                format!("{chosen} · {} {nameless}", t.choose_nameless),
                notice,
            )
        }
        Some(_) => (chosen, Style::default().fg(SECONDARY)),
    }
}

fn song_row(song: &SharedSong, chosen: bool, selected: bool, width: usize) -> ListItem<'static> {
    let duration = song.duration.map(format_duration).unwrap_or_default();
    let (mark, style) = match chosen {
        true => ("✓ ", Style::default()),
        false => ("  ", Style::default().fg(MUTED)),
    };
    let style = if selected { bold(ACCENT) } else { style };
    let room = width.saturating_sub(text_width(&duration) + 6);
    let title = truncate_chars(&song.title, room);
    let artists = format!(" — {}", song.artists.join(", "));
    let artists = truncate_chars(&artists, room.saturating_sub(text_width(&title)));
    let gap = room.saturating_sub(text_width(&title) + text_width(&artists)) + 1;
    ListItem::new(Line::from(vec![
        selection_prefix(selected, true),
        Span::styled(mark, ACCENT),
        Span::styled(title, style),
        Span::styled(artists, if chosen { SECONDARY } else { MUTED }),
        Span::raw(" ".repeat(gap)),
        Span::styled(duration, MUTED),
    ]))
}
