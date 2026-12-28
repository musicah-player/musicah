//! Level meters.

use std::collections::VecDeque;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::engine::{AudioMeters, Status};

use super::text::text_width;

const SPARK_LEN: usize = 16;
const SPARK_GLYPHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Smoothed real-time stereo VU + rolling loudness history driven by the audio
/// engine's lock-free [`AudioMeters`].
#[derive(Clone, Debug)]
pub struct MeterState {
    pub left: f32,
    pub right: f32,
    pub peak_db: Option<f32>,
    history: VecDeque<f32>,
    tick: u8,
}

impl Default for MeterState {
    fn default() -> Self {
        Self {
            left: 0.0,
            right: 0.0,
            peak_db: None,
            history: VecDeque::from(vec![0.0; SPARK_LEN]),
            tick: 0,
        }
    }
}

impl MeterState {
    /// Updates smoothed bar levels and rolling loudness history from a live
    /// [`AudioMeters`] sample (called ~20 times/sec from the TUI loop).
    pub fn update(&mut self, meters: AudioMeters, playing: bool) {
        let (target_l, target_r, peak_lin) = if playing {
            (
                linear_to_meter(meters.left_rms),
                linear_to_meter(meters.right_rms),
                meters.peak,
            )
        } else {
            (0.0, 0.0, 0.0)
        };

        // Fast attack, smooth analog-like decay.
        self.left = smooth_meter(self.left, target_l);
        self.right = smooth_meter(self.right, target_r);

        if playing && peak_lin > 1e-5 {
            let db = (20.0 * peak_lin.log10()).clamp(-60.0, 6.0);
            self.peak_db = Some(match self.peak_db {
                Some(prev) => db.max(prev - 0.9),
                None => db,
            });
        } else {
            self.peak_db = self.peak_db.map(|prev| prev - 2.5).filter(|&v| v > -58.0);
        }

        self.tick = self.tick.wrapping_add(1);
        if self.tick.is_multiple_of(3) {
            let avg = (self.left + self.right) * 0.5;
            if self.history.len() >= SPARK_LEN {
                self.history.pop_front();
            }
            self.history.push_back(avg);
        }
    }

    pub fn is_idle(&self) -> bool {
        self.left == 0.0 && self.right == 0.0 && self.peak_db.is_none()
    }

    fn sparkline(&self) -> String {
        self.history
            .iter()
            .map(|&v| {
                let idx = ((v.clamp(0.0, 1.0) * 7.0).round() as usize).min(7);
                SPARK_GLYPHS[idx]
            })
            .collect()
    }
}

fn linear_to_meter(rms: f32) -> f32 {
    if rms <= 1e-5 || !rms.is_finite() {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    // Map -54 dBFS..0 dBFS onto 0.0..=1.0 so meters stay lively at any volume.
    ((db + 54.0) / 54.0).clamp(0.0, 1.0)
}

fn smooth_meter(current: f32, target: f32) -> f32 {
    if target >= current {
        current + (target - current) * 0.72
    } else {
        let decayed = current * 0.80;
        if decayed < 0.01 && target == 0.0 {
            0.0
        } else {
            decayed.max(target)
        }
    }
}

/// Renders the compact 2-line stereo VU meter (L/R) + rolling loudness
/// sparkline + live peak dB at the bottom of the center column.
pub(super) fn draw_meter_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    status: &Status,
    meters: &MeterState,
) {
    if area.height < 2 || area.width < 24 {
        return;
    }
    let width = area.width as usize;

    let lufs_val = status
        .track
        .as_ref()
        .and_then(|tr| tr.gain.track_lufs)
        .map_or_else(|| " --.-".to_string(), |v| format!("{v:>5.1}"));
    let spark = meters.sparkline();
    let right_top_len = 5 + text_width(&spark) + 1 + lufs_val.len() + 1;

    let (peak_text, peak_color) = match meters.peak_db {
        Some(db) => {
            let color = if db > -1.0 {
                Color::Red
            } else if db > -6.0 {
                Color::Yellow
            } else {
                Color::Green
            };
            (format!("{db:>5.1} dB"), color)
        }
        None => ("  -∞ dB".to_string(), Color::DarkGray),
    };
    let right_bot_len = 5 + text_width(&peak_text) + 1;

    let right_col_w = right_top_len.max(right_bot_len);
    let bar_len = width.saturating_sub(right_col_w + 6).clamp(8, 36);

    let mut top_spans = vec![Span::styled(" L ", Style::default().fg(Color::DarkGray))];
    push_vu_segments(&mut top_spans, meters.left, bar_len);
    let top_gap = width.saturating_sub(3 + bar_len + right_top_len);
    top_spans.push(Span::raw(" ".repeat(top_gap)));
    top_spans.push(Span::styled("LUFS ", Style::default().fg(Color::DarkGray)));
    top_spans.push(Span::styled(spark, Style::default().fg(Color::Cyan)));
    top_spans.push(Span::raw(" "));
    top_spans.push(Span::styled(lufs_val, Style::default().fg(Color::Gray)));
    top_spans.push(Span::raw(" "));

    let mut bot_spans = vec![Span::styled(" R ", Style::default().fg(Color::DarkGray))];
    push_vu_segments(&mut bot_spans, meters.right, bar_len);
    let bot_gap = width.saturating_sub(3 + bar_len + right_bot_len);
    bot_spans.push(Span::raw(" ".repeat(bot_gap)));
    bot_spans.push(Span::styled("PEAK ", Style::default().fg(Color::DarkGray)));
    bot_spans.push(Span::styled(peak_text, Style::default().fg(peak_color)));
    bot_spans.push(Span::raw(" "));

    frame.render_widget(
        Paragraph::new(vec![Line::from(top_spans), Line::from(bot_spans)]),
        area,
    );
}

fn push_vu_segments(spans: &mut Vec<Span<'static>>, level: f32, width: usize) {
    let filled = ((level.clamp(0.0, 1.0) * width as f32).round() as usize).min(width);
    let yellow_start = (width * 65) / 100;
    let red_start = (width * 85) / 100;

    let green_n = filled.min(yellow_start);
    let yellow_n = filled
        .saturating_sub(yellow_start)
        .min(red_start.saturating_sub(yellow_start));
    let red_n = filled.saturating_sub(red_start);
    let empty_n = width.saturating_sub(filled);

    if green_n > 0 {
        spans.push(Span::styled(
            "━".repeat(green_n),
            Style::default().fg(Color::Green),
        ));
    }
    if yellow_n > 0 {
        spans.push(Span::styled(
            "━".repeat(yellow_n),
            Style::default().fg(Color::Yellow),
        ));
    }
    if red_n > 0 {
        spans.push(Span::styled(
            "━".repeat(red_n),
            Style::default().fg(Color::Red),
        ));
    }
    if empty_n > 0 {
        spans.push(Span::styled(
            "─".repeat(empty_n),
            Style::default().fg(Color::DarkGray),
        ));
    }
}
