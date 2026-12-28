//! Cover images.

use image::imageops::FilterType;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};

use crate::covers::square_area_in;

use super::text::truncate_chars;

/// Resizable cover art protocols rendered in the TUI.
pub struct CoverProtocols {
    pub now_playing: Option<StatefulProtocol>,
    pub preview: Option<StatefulProtocol>,
    pub preview_title: Option<String>,
    pub preview_subtitle: Option<String>,
    pub detail: Option<StatefulProtocol>,
    pub font_size: (u16, u16),
}

impl Default for CoverProtocols {
    fn default() -> Self {
        Self {
            now_playing: None,
            preview: None,
            preview_title: None,
            preview_subtitle: None,
            detail: None,
            font_size: (8, 16),
        }
    }
}

pub(super) fn draw_preview_cover(
    frame: &mut Frame<'_>,
    area: Rect,
    covers: &mut CoverProtocols,
    modal_open: bool,
) {
    if area.width < 4 || area.height < 2 {
        return;
    }

    let has_caption = covers.preview_title.is_some() && area.height >= 5;
    let (img_slot, caption_slot) = if has_caption {
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(2), Constraint::Length(2)])
            .split(area);
        (parts[0], Some(parts[1]))
    } else {
        (area, None)
    };

    if !modal_open {
        let padded = Rect::new(
            img_slot.x.saturating_add(1),
            img_slot.y,
            img_slot.width.saturating_sub(2),
            img_slot.height,
        );
        let font_size = covers.font_size;
        if let Some(proto) = covers.preview.as_mut() {
            let sq = square_area_in(padded, font_size);
            render_square_cover(frame, sq, proto);
        }
    }

    if let Some(cap_area) = caption_slot
        && let Some(title) = &covers.preview_title
    {
        let max_w = cap_area.width.saturating_sub(2) as usize;
        let line1 = Line::styled(
            truncate_chars(title, max_w),
            Style::default().add_modifier(Modifier::BOLD),
        );
        let line2 = Line::styled(
            truncate_chars(covers.preview_subtitle.as_deref().unwrap_or(""), max_w),
            Style::default().fg(Color::DarkGray),
        );
        frame.render_widget(
            Paragraph::new(vec![line1, line2]).alignment(Alignment::Center),
            cap_area,
        );
    }
}

pub(super) fn render_square_cover(frame: &mut Frame<'_>, area: Rect, proto: &mut StatefulProtocol) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let widget = StatefulImage::new().resize(Resize::Fit(Some(FilterType::Triangle)));
    frame.render_stateful_widget(widget, area, proto);
}

pub(super) fn square_rows_for_cols(cols: u16, font_size: (u16, u16)) -> u16 {
    let cell_w = u32::from(font_size.0.max(1));
    let cell_h = u32::from(font_size.1.max(1));
    ((u32::from(cols) * cell_w) / cell_h).max(1) as u16
}
