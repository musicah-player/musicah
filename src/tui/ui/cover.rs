//! Cover images.

use image::imageops::FilterType;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};

use super::style::MUTED;
use super::text::truncate_chars;

/// Resizable cover art protocols rendered in the TUI.
pub struct CoverProtocols {
    pub preview: Option<StatefulProtocol>,
    pub preview_title: Option<String>,
    pub preview_subtitle: Option<String>,
    pub detail: Option<StatefulProtocol>,
    pub font_size: (u16, u16),
}

impl Default for CoverProtocols {
    fn default() -> Self {
        Self {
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
    let [img_slot, caption_slot] = Layout::vertical([
        Constraint::Min(2),
        Constraint::Length(if has_caption { 2 } else { 0 }),
    ])
    .areas(area);

    draw_cover(frame, img_slot, covers, modal_open);

    if has_caption && let Some(title) = &covers.preview_title {
        let max_w = caption_slot.width.saturating_sub(2) as usize;
        let line1 = Line::styled(
            truncate_chars(title, max_w),
            Style::default().add_modifier(Modifier::BOLD),
        );
        let line2 = Line::styled(
            truncate_chars(covers.preview_subtitle.as_deref().unwrap_or(""), max_w),
            MUTED,
        );
        frame.render_widget(
            Paragraph::new(vec![line1, line2]).alignment(Alignment::Center),
            caption_slot,
        );
    }
}

/// The cover alone, one column away from the sides.
pub(super) fn draw_cover(
    frame: &mut Frame<'_>,
    area: Rect,
    covers: &mut CoverProtocols,
    modal_open: bool,
) {
    if modal_open {
        return;
    }
    let width = area.width.saturating_sub(2);
    let padded = Rect::new(area.x.saturating_add(1), area.y, width, area.height);
    let font_size = covers.font_size;
    if let Some(proto) = covers.preview.as_mut() {
        render_square_cover(frame, square_area_in(padded, font_size), proto);
    }
}

pub(super) fn render_square_cover(frame: &mut Frame<'_>, area: Rect, proto: &mut StatefulProtocol) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let widget = StatefulImage::new().resize(Resize::Scale(Some(FilterType::Triangle)));
    frame.render_stateful_widget(widget, area, proto);
}

pub(super) fn square_rows_for_cols(cols: u16, font_size: (u16, u16)) -> u16 {
    let cell_w = u32::from(font_size.0.max(1));
    let cell_h = u32::from(font_size.1.max(1));
    ((u32::from(cols) * cell_w) / cell_h).max(1) as u16
}

/// Computes the largest **visually square** cell rectangle centered inside
/// `area`, taking the terminal's `(cell_width_px, cell_height_px)` aspect
/// ratio into account.
pub(super) fn square_area_in(area: Rect, font_size: (u16, u16)) -> Rect {
    if area.width == 0 || area.height == 0 {
        return Rect::new(area.x, area.y, 0, 0);
    }
    let cell_w = u32::from(font_size.0.max(1));
    let cell_h = u32::from(font_size.1.max(1));
    let avail_px_w = u32::from(area.width) * cell_w;
    let avail_px_h = u32::from(area.height) * cell_h;
    let side_px = avail_px_w.min(avail_px_h);
    let cols = (side_px / cell_w).max(1).min(u32::from(area.width)) as u16;
    let rows = (side_px / cell_h).max(1).min(u32::from(area.height)) as u16;
    let x = area.x + area.width.saturating_sub(cols) / 2;
    let y = area.y + area.height.saturating_sub(rows) / 2;
    Rect::new(x, y, cols, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_area_accounts_for_terminal_cell_aspect_ratio() {
        // Typical 8x16 cell font: 24 cols x 14 rows => 192x224 px => 192x192 px => 24x12 cells.
        let sq = square_area_in(Rect::new(10, 5, 24, 14), (8, 16));
        assert_eq!(sq.width, 24);
        assert_eq!(sq.height, 12);
        assert_eq!(sq.x, 10);
        assert_eq!(sq.y, 6); // centered vertically
    }
}
