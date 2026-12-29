//! Cutting and formatting text.

use ratatui::style::Style;
use ratatui::text::Span;

use crate::i18n::Text;
use crate::types::SourceKind;

pub(super) fn format_count(n: u64, t: &Text) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(t.thousands_mark);
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// A count in a few columns: `1.2B`, `34M`, `9999`.
pub(super) fn format_count_short(n: u64, t: &Text) -> String {
    // As short as with a unit, and exact.
    if n < 10_000 {
        return n.to_string();
    }
    let unit_and_name = [1_000_000_000, 1_000_000, 1_000]
        .into_iter()
        .zip(t.count_units.iter().rev())
        .find(|(unit, _)| n >= *unit);
    let Some((unit, name)) = unit_and_name else {
        return n.to_string();
    };
    match (n / unit, n % unit / (unit / 10)) {
        (whole @ 0..10, tenth @ 1..) => format!("{whole}{}{tenth}{name}", t.decimal_mark),
        (whole, _) => format!("{whole}{name}"),
    }
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn source_badge(kind: SourceKind, t: &Text) -> &'static str {
    match kind {
        SourceKind::Local => t.source_local,
        SourceKind::YouTube => "YT Music",
        SourceKind::SoundCloud => "SoundCloud",
        SourceKind::Http => "HTTP",
    }
}

/// Terminal columns taken by `s` (CJK and emoji take two).
pub(super) fn text_width(s: &str) -> usize {
    Span::raw(s).width()
}

/// Shortens `s` to at most `max_width` terminal columns.
pub(super) fn truncate_chars(s: &str, max_width: usize) -> String {
    if text_width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    // An emoji may be several characters: only whole ones have a true width.
    let mut out = String::new();
    for grapheme in Span::raw(s).styled_graphemes(Style::default()) {
        let end = out.len();
        out.push_str(grapheme.symbol);
        if text_width(&out) > max_width - 1 {
            out.truncate(end);
            break;
        }
    }
    out.push('…');
    out
}
