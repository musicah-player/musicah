//! The track being played, with its progress.

use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::engine::{PlaybackState, Status};
use crate::i18n::Text;
use crate::tui::state::AppState;
use crate::types::TrackInfo;

use super::text::{format_mmss, source_badge, text_width, truncate_chars};

pub(super) fn draw_now_playing(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    t: &Text,
) {
    let width = area.width as usize;
    if let (Some(track), Some(busy)) = (&state.starting, &state.starting_message) {
        let lines = vec![
            Line::styled(
                truncate_chars(&format!(" … {busy}"), width.saturating_sub(1)),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::styled(
                format!(
                    "   {}",
                    truncate_chars(&track_credits(track, t), width.saturating_sub(4))
                ),
                Style::default().fg(Color::Gray),
            ),
            progress_line_styled(Duration::ZERO, None, width.saturating_sub(2).max(4)),
        ];
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }

    let icon = match status.state {
        PlaybackState::Playing => "▶",
        PlaybackState::Paused => "⏸",
        PlaybackState::Loading => "…",
        PlaybackState::Stopped => "■",
    };

    let time_str = format!(
        "{} / {}",
        format_mmss(status.position),
        status
            .duration
            .map_or_else(|| "--:--".to_string(), format_mmss)
    );

    let (row1, row2) = match &status.track {
        Some(track) => {
            let max_title = width.saturating_sub(time_str.len() + 6);
            let title_text = truncate_chars(&track.title, max_title);
            let gap1 = width.saturating_sub(text_width(&title_text) + time_str.len() + 4);
            let r1 = Line::from(vec![
                Span::styled(
                    format!(" {icon} "),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(title_text, Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(" ".repeat(gap1)),
                Span::styled(time_str, Style::default().fg(Color::Gray)),
                Span::raw(" "),
            ]);

            let r2 = Line::from(vec![
                Span::raw("   "),
                Span::styled(
                    truncate_chars(&track_credits(track, t), width.saturating_sub(4)),
                    Style::default().fg(Color::Gray),
                ),
            ]);
            (r1, r2)
        }
        None => (
            Line::styled(
                format!(" {icon} {}", t.nothing_playing),
                Style::default().fg(Color::DarkGray),
            ),
            Line::styled(
                format!("   {}", t.press_slash_hint),
                Style::default().fg(Color::DarkGray),
            ),
        ),
    };

    let bar_w = width.saturating_sub(2).max(4);
    let row3 = progress_line_styled(status.position, status.duration, bar_w);

    frame.render_widget(Paragraph::new(vec![row1, row2, row3]), area);
}

/// `Artist · Album`, or the source when neither is known.
fn track_credits(track: &TrackInfo, t: &Text) -> String {
    match (&track.artist, &track.album) {
        (Some(artist), Some(album)) => format!("{artist} · {album}"),
        (Some(one), None) | (None, Some(one)) => one.clone(),
        (None, None) => source_badge(track.track_ref.kind(), t).to_string(),
    }
}

fn progress_line_styled(
    position: Duration,
    duration: Option<Duration>,
    width: usize,
) -> Line<'static> {
    let width = width.max(4);
    let ratio = match duration {
        Some(total) if !total.is_zero() => {
            (position.as_secs_f64() / total.as_secs_f64()).clamp(0.0, 1.0)
        }
        _ => 0.0,
    };
    let filled = ((width - 1) as f64 * ratio).round() as usize;
    let remaining = width.saturating_sub(filled + 1);
    Line::from(vec![
        Span::raw(" "),
        Span::styled("━".repeat(filled), Style::default().fg(Color::Cyan)),
        Span::styled("●", Style::default().fg(Color::Cyan)),
        Span::styled("─".repeat(remaining), Style::default().fg(Color::DarkGray)),
    ])
}
