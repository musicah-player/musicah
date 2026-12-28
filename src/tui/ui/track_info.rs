//! The window with everything known about a track.

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use crate::covers::square_area_in;
use crate::engine::Status;
use crate::i18n::{Language, Text};
use crate::track_details::TrackDetails;
use crate::types::{GainOrigin, TrackInfo, TrackRef};

use super::cover::{CoverProtocols, render_square_cover};
use super::modals::{centered_rect, modal_block};
use super::rows::track_quality_badge;
use super::text::{format_bytes, format_count, format_mmss, source_badge, truncate_chars};

pub(super) struct TrackInfoModalView<'a> {
    pub(super) track: &'a TrackInfo,
    pub(super) play_count: u64,
    pub(super) is_favorite: bool,
    pub(super) details: Option<&'a TrackDetails>,
    pub(super) loading: bool,
    pub(super) error: Option<&'a str>,
    pub(super) scroll: u16,
    pub(super) status: &'a Status,
    pub(super) lang: Language,
    pub(super) t: &'a Text,
}

pub(super) fn draw_track_info_modal(
    frame: &mut Frame<'_>,
    view: TrackInfoModalView<'_>,
    covers: &mut CoverProtocols,
) -> u16 {
    let t = view.t;
    let frame_area = frame.area();
    let modal_w = ((u32::from(frame_area.width) * 86) / 100).clamp(44, 118) as u16;
    let modal_h = ((u32::from(frame_area.height) * 84) / 100).clamp(14, 42) as u16;
    let area = centered_rect(modal_w, modal_h, frame_area);
    frame.render_widget(Clear, area);

    let title_bar = format!(
        " {} — {} ",
        t.info_title,
        truncate_chars(&view.track.title, area.width.saturating_sub(24) as usize)
    );
    let block = modal_block(title_bar).title_bottom(Line::styled(
        format!(" {} ", t.info_hint),
        Style::default().fg(Color::DarkGray),
    ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let info_lines = build_track_info_lines(&view);

    let text_area = if inner.width >= 58 && inner.height >= 10 {
        let cover_col_w = ((u32::from(inner.width) * 34) / 100).clamp(18, 38) as u16;
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(cover_col_w),
                Constraint::Length(2),
                Constraint::Min(28),
            ])
            .split(inner);

        let left_parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(6), Constraint::Length(4)])
            .split(cols[0]);

        let font_size = covers.font_size;
        if let Some(proto) = covers.detail.as_mut() {
            let sq = square_area_in(left_parts[0], font_size);
            render_square_cover(frame, sq, proto);
        }

        let summary_lines = build_cover_caption_lines(&view);
        frame.render_widget(
            Paragraph::new(summary_lines).wrap(Wrap { trim: true }),
            left_parts[1],
        );

        cols[2]
    } else {
        inner
    };

    let paragraph = Paragraph::new(info_lines).wrap(Wrap { trim: false });
    let rows = u16::try_from(paragraph.line_count(text_area.width)).unwrap_or(u16::MAX);
    let max_scroll = rows.saturating_sub(text_area.height);
    let paragraph = paragraph.scroll((view.scroll.min(max_scroll), 0));
    frame.render_widget(paragraph, text_area);
    max_scroll
}

fn build_cover_caption_lines(view: &TrackInfoModalView<'_>) -> Vec<Line<'static>> {
    let t = view.t;
    let source = source_badge(view.track.track_ref.kind(), t);
    let (badge, badge_color) = track_quality_badge(view.track);
    let mut top = vec![
        Span::styled(
            format!("[{badge}] "),
            Style::default()
                .fg(badge_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(source.to_string(), Style::default().fg(Color::Gray)),
    ];
    if view.is_favorite {
        top.push(Span::styled("  ♥", Style::default().fg(Color::Red)));
    }
    let dur = view
        .track
        .duration
        .map(format_mmss)
        .unwrap_or_else(|| "--:--".to_string());
    let bottom = Line::styled(
        format!("{dur} · {} {}", view.play_count, t.info_plays),
        Style::default().fg(Color::DarkGray),
    );
    vec![Line::raw(""), Line::from(top), bottom]
}

fn build_track_info_lines(view: &TrackInfoModalView<'_>) -> Vec<Line<'static>> {
    let t = view.t;
    let tr = view.track;
    let d = view.details;
    let mut lines: Vec<Line<'static>> = Vec::new();

    push_section(&mut lines, t.info_section_general);
    push_kv(&mut lines, t.info_field_title, &tr.title);
    if let Some(artist) = &tr.artist {
        push_kv(&mut lines, t.info_field_artist, artist);
    }
    if let Some(album) = &tr.album {
        push_kv(&mut lines, t.info_field_album, album);
    }
    if let Some(num) = tr.track_number {
        push_kv(&mut lines, t.info_field_track, &num.to_string());
    }
    if let Some(date) = d.and_then(|x| x.release_date.as_deref()) {
        push_kv(&mut lines, t.info_field_year, date);
    }
    if let Some(dur) = tr.duration {
        push_kv(&mut lines, t.info_field_duration, &format_mmss(dur));
    }
    push_kv(
        &mut lines,
        t.info_field_source,
        source_badge(tr.track_ref.kind(), t),
    );
    if let Some(channel) = d.and_then(|x| x.channel.as_deref()) {
        push_kv(&mut lines, t.info_field_channel, channel);
    }
    if let Some(genre) = d.and_then(|x| x.genre.as_deref()) {
        push_kv(&mut lines, t.info_field_genre, genre);
    }
    if let Some(label) = d.and_then(|x| x.label.as_deref()) {
        push_kv(&mut lines, t.info_field_label, label);
    }
    if let Some(copyright) = d.and_then(|x| x.copyright.as_deref()) {
        push_kv(&mut lines, t.info_field_copyright, copyright);
    }
    if let Some(license) = d.and_then(|x| x.license.as_deref()) {
        push_kv(&mut lines, t.info_field_license, license);
    }

    if let Some(det) = d {
        let mut stats = Vec::new();
        if let Some(v) = det.view_count {
            stats.push(format!("{} {}", format_count(v), t.info_views));
        }
        if let Some(l) = det.like_count {
            stats.push(format!("{} {}", format_count(l), t.info_likes));
        }
        if let Some(r) = det.repost_count {
            stats.push(format!("{} {}", format_count(r), t.info_reposts));
        }
        if !stats.is_empty() {
            push_kv(&mut lines, t.info_field_stats, &stats.join(" · "));
        }
    }

    let mut lib_parts = vec![format!("{} {}", view.play_count, t.info_plays)];
    if view.is_favorite {
        lib_parts.insert(0, t.info_favorite.to_string());
    }
    push_kv(&mut lines, t.info_field_library, &lib_parts.join(" · "));
    push_kv(
        &mut lines,
        t.info_field_location,
        &track_location(&tr.track_ref),
    );

    lines.push(Line::raw(""));
    push_section(&mut lines, t.info_section_audio);

    let is_playing_this = view
        .status
        .track
        .as_ref()
        .is_some_and(|cur| cur.track_ref == tr.track_ref);

    if is_playing_this && let Some(fmt) = &view.status.format {
        let bits = fmt
            .bits_per_sample
            .map(|b| format!(" {b}-bit"))
            .unwrap_or_default();
        let val = format!(
            "{} {:.1} kHz{bits} {}ch",
            fmt.codec,
            f64::from(fmt.sample_rate) / 1000.0,
            fmt.channels
        );
        push_kv(&mut lines, t.info_field_format, &val);
    } else if let Some(det) = d
        && det.audio_codec.is_some()
    {
        let mut fmt = det.audio_codec.clone().unwrap_or_default();
        if let Some(sr) = det.sample_rate {
            fmt.push_str(&format!(" {:.1} kHz", f64::from(sr) / 1000.0));
        }
        if let Some(bd) = det.bit_depth {
            fmt.push_str(&format!(" {bd}-bit"));
        }
        if let Some(ch) = det.channels {
            fmt.push_str(&format!(" {ch}ch"));
        }
        push_kv(&mut lines, t.info_field_format, &fmt);
    }

    if let Some(kbps) = d.and_then(|x| x.bitrate_kbps) {
        push_kv(&mut lines, t.info_field_bitrate, &format!("{kbps} kbps"));
    }
    if let Some(bytes) = d.and_then(|x| x.file_size_bytes) {
        push_kv(&mut lines, t.info_field_filesize, &format_bytes(bytes));
    }

    let loudness_str = match tr.gain.track_lufs {
        Some(lufs) => {
            let origin = match tr.gain.origin {
                GainOrigin::ReplayGain => "ReplayGain",
                GainOrigin::R128 => "R128",
                GainOrigin::YouTube => "YouTube",
                GainOrigin::Measured => match view.lang {
                    Language::En => "EBU R128 measured",
                    Language::It => "misurato EBU R128",
                },
                GainOrigin::Unknown => "?",
            };
            match tr.gain.track_peak {
                Some(peak) => format!("{lufs:.1} LUFS · peak {peak:.3} ({origin})"),
                None => format!("{lufs:.1} LUFS ({origin})"),
            }
        }
        None => t.info_not_measured.to_string(),
    };
    push_kv(&mut lines, t.info_field_loudness, &loudness_str);

    if is_playing_this {
        push_kv(&mut lines, t.info_field_gain, &format_gain(view.status));
        let mut dropouts = view.status.underruns.to_string();
        if view.status.output_errors > 0 {
            dropouts.push_str(&format!(" · {} err", view.status.output_errors));
        }
        push_kv(&mut lines, t.info_field_dropouts, &dropouts);
    }

    lines.push(Line::raw(""));
    push_section(&mut lines, t.info_section_credits);
    if view.loading {
        lines.push(Line::styled(
            format!("  ⏳ {}", t.info_loading_details),
            Style::default().fg(Color::Yellow),
        ));
    } else if let Some(err) = view.error {
        lines.push(Line::styled(
            format!("  ({err})"),
            Style::default().fg(Color::DarkGray),
        ));
    } else if let Some(det) = d {
        if det.credits.is_empty() {
            lines.push(Line::styled(
                format!("  {}", t.info_no_extra),
                Style::default().fg(Color::DarkGray),
            ));
        } else {
            for (role, names) in &det.credits {
                push_kv(&mut lines, role, names);
            }
        }
        if let Some(desc) = &det.description {
            lines.push(Line::raw(""));
            push_section(&mut lines, t.info_section_description);
            for raw in desc.lines() {
                lines.push(Line::styled(
                    format!("  {raw}"),
                    Style::default().fg(Color::Gray),
                ));
            }
        }
    } else {
        lines.push(Line::styled(
            format!("  {}", t.info_no_extra),
            Style::default().fg(Color::DarkGray),
        ));
    }

    lines
}

fn push_section(lines: &mut Vec<Line<'static>>, title: &str) {
    lines.push(Line::styled(
        format!("▸ {title}"),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ));
}

fn push_kv(lines: &mut Vec<Line<'static>>, key: &str, value: &str) {
    lines.push(Line::from(vec![
        Span::styled(
            format!("  {key:<15} "),
            Style::default().fg(Color::DarkGray),
        ),
        Span::raw(value.to_string()),
    ]));
}

fn track_location(track_ref: &TrackRef) -> String {
    match track_ref {
        TrackRef::Local(path) => path.display().to_string(),
        TrackRef::YouTube(id) => format!("https://music.youtube.com/watch?v={id}"),
        TrackRef::SoundCloud(url) | TrackRef::Http(url) => url.clone(),
    }
}

pub(super) fn format_gain(status: &Status) -> String {
    if status.volume == 1.0 && status.gain_db == 0.0 {
        "bit-transparent (0.0 dB)".to_string()
    } else {
        // Avoids printing "-0.0".
        let gain = if status.gain_db == 0.0 {
            0.0
        } else {
            status.gain_db
        };
        format!("{gain:+.1} dB")
    }
}
