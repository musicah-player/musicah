//! The information screen (`musicah --info`): the logo with versions, audio
//! outputs and listening statistics next to it.

use std::io::{self, IsTerminal, Write};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::engine::output::{DeviceType, InterfaceType, OutputDevice, list_outputs};
use crate::i18n::{self, AboutText, Text, counted};
use crate::library::{Library, LibraryStats};
use crate::logo::{self, Logo};
use crate::paths::{default_library_path, default_tools_dir};
use crate::tools::{self, Installed};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// From `Cargo.toml`; the lines that need them are left out while empty.
const AUTHORS: &str = env!("CARGO_PKG_AUTHORS");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

const FRAME_TIME: Duration = Duration::from_millis(50);
/// Longest wait for the latest version number.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(4);
/// Below this, the text goes under the logo instead of next to it.
const MIN_TEXT_WIDTH: usize = 40;
const MAX_BAR_WIDTH: usize = 48;
const GAP: usize = 3;
/// Rows of outputs shown.
const MAX_OUTPUTS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Update {
    /// Not published: there is nothing to compare with.
    Development,
    Current,
    Available {
        version: String,
        /// Whether `musicah --update` installs it.
        by_itself: bool,
    },
    /// Offline, probably.
    Unknown,
}

struct Info {
    system: String,
    tools: [Installed; 3],
    outputs: Vec<OutputDevice>,
    /// `None`: musicah has not been used yet.
    stats: Option<LibraryStats>,
    update: Update,
}

/// Shows the screen. `chosen` replaces the configured logo.
pub fn run(chosen: Option<&'static Logo>) -> ExitCode {
    let config = crate::cli::load_config();
    let logo = chosen
        .or_else(|| logo::find(&config.logo))
        .or_else(|| logo::find(logo::DEFAULT));
    match show(logo, i18n::text(config.language)) {
        // Closed early by whoever reads the output, such as `head`.
        Err(err) if err.kind() != io::ErrorKind::BrokenPipe => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

fn show(logo: Option<&Logo>, t: &Text) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let plain =
        !out.is_terminal() || std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    #[cfg(windows)]
    let plain = plain || !crossterm::ansi_support::supports_ansi();
    let Some(logo) = logo.filter(|_| !plain) else {
        for line in describe(&gather(), t, usize::MAX, false) {
            writeln!(out, "{}", line.to_string().trim_end())?;
        }
        return Ok(());
    };

    let (columns, rows) =
        crossterm::terminal::size().map_or((80, 24), |(w, h)| (w as usize, h as usize));
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(gather());
    });

    writeln!(out)?;
    let mut text: Option<Vec<Line>> = None;
    let mut drawn = 0;
    let mut draw =
        |frame: Vec<Line<'static>>, text: Option<&Vec<Line<'static>>>| -> io::Result<()> {
            let block = side_by_side(
                frame,
                logo.width(),
                text.map_or(&[], Vec::as_slice),
                columns,
            );
            if drawn > 0 {
                write!(out, "\x1b[{drawn}A")?;
            }
            for line in &block {
                writeln!(out, "{}\x1b[K", ansi(line))?;
            }
            drawn = block.len();
            out.flush()
        };
    let describe = |info: Info| describe(&info, t, text_width(logo.width(), columns), true);

    let mut frames = logo.frames().into_iter();
    loop {
        let Some(frame) = frames.next() else {
            if text.is_some() {
                break;
            }
            // Still collecting: keep the notes hopping.
            frames = logo.loop_frames().into_iter();
            continue;
        };
        if text.is_none() {
            text = receiver.try_recv().ok().map(describe);
            // Moving back up only works for what fits in the window.
            if text
                .as_ref()
                .is_some_and(|text| text.len() + logo.height() + 2 > rows)
            {
                break;
            }
        }
        draw(frame, text.as_ref())?;
        thread::sleep(FRAME_TIME);
    }
    draw(logo.lines(), text.as_ref())?;
    writeln!(out)
}

/// Collects everything at once: programs, sound server and network all take
/// their time to answer.
fn gather() -> Info {
    let update = spawn(check_update);
    let tools = thread::spawn(|| tools::installed(default_tools_dir()));
    let outputs = thread::spawn(list_outputs);
    let system = system_name();
    let path = default_library_path();
    // Opening creates it: do not, just to say that it is empty.
    let stats = path
        .exists()
        .then(|| {
            Library::open(&path)
                .and_then(|library| library.stats())
                .ok()
        })
        .flatten();
    let missing = |name| Installed {
        name,
        version: None,
        managed: false,
    };
    Info {
        system,
        tools: tools
            .join()
            .unwrap_or_else(|_| [missing("yt-dlp"), missing("Deno"), missing("ffmpeg")]),
        outputs: outputs.join().unwrap_or_default(),
        stats,
        update: update
            .recv_timeout(UPDATE_TIMEOUT)
            .unwrap_or(Update::Unknown),
    }
}

fn spawn<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || sender.send(work()));
    receiver
}

fn check_update() -> Update {
    if REPOSITORY.is_empty() {
        return Update::Development;
    }
    match tools::newer_release(REPOSITORY, VERSION) {
        Ok(Some(version)) => Update::Available {
            version,
            by_itself: tools::updates_itself(),
        },
        Ok(None) => Update::Current,
        Err(_) => Update::Unknown,
    }
}

fn system_name() -> String {
    let name = if cfg!(windows) {
        Command::new("cmd")
            .args(["/C", "ver"])
            .stdin(Stdio::null())
            .output()
            .ok()
            .and_then(|output| windows_name(&String::from_utf8_lossy(&output.stdout)))
    } else {
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|text| {
                let value = text
                    .lines()
                    .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
                Some(value.trim_matches(['"', '\'']).to_string())
            })
    };
    name.unwrap_or_else(|| std::env::consts::OS.to_string())
}

/// `ver` prints a localized `Microsoft Windows [Version 10.0.26300.1]`:
/// Windows 11 still calls itself 10, with a build number from 22000 on.
fn windows_name(ver: &str) -> Option<String> {
    let inside = ver.split_once('[')?.1.split_once(']')?.0;
    let build = inside.split_whitespace().last()?.split('.').nth(2)?;
    let release = if build.parse::<u32>().ok()? >= 22_000 {
        11
    } else {
        10
    };
    Some(format!("Windows {release} (build {build})"))
}

// ---------------------------------------------------------------------------
// Text

fn describe(info: &Info, t: &Text, width: usize, colors: bool) -> Vec<Line<'static>> {
    let a = &t.about;
    let title = format!("musicah {VERSION}");
    let mut lines = vec![
        Line::from(Span::styled(
            title.clone(),
            Style::new().add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "─".repeat(title.len()),
            Style::new().fg(Color::DarkGray),
        )),
    ];

    let mut rows: Vec<(&str, Vec<Span<'static>>)> = Vec::new();
    if !AUTHORS.is_empty() {
        rows.push((a.author, vec![AUTHORS.replace(':', ", ").into()]));
    }
    let build = [
        env!("MUSICAH_BUILD_DATE"),
        env!("MUSICAH_COMMIT"),
        std::env::consts::ARCH,
    ];
    rows.push((a.build, vec![join(build.map(str::to_string)).into()]));
    rows.push((a.system, vec![info.system.clone().into()]));
    for tool in &info.tools {
        let mut value = vec![
            tool.version
                .clone()
                .unwrap_or_else(|| a.missing.to_string())
                .into(),
        ];
        if tool.managed {
            value.push(dim(format!(" · {}", a.managed)));
        }
        rows.push((tool.name, value));
    }

    if info.outputs.is_empty() {
        rows.push((a.audio, vec![a.no_output.into()]));
    }
    for (i, output) in info.outputs.iter().take(MAX_OUTPUTS).enumerate() {
        let mark = if output.in_use {
            Span::styled("● ", Style::new().fg(Color::Green))
        } else {
            dim("○ ".to_string())
        };
        rows.push((
            if i == 0 { a.audio } else { "" },
            vec![mark, output.name.clone().into()],
        ));
        let details = output_details(output, a);
        if !details.is_empty() {
            rows.push(("", vec![dim(format!("  {details}"))]));
        }
    }

    if let Some(stats) = &info.stats {
        rows.push((
            a.library,
            vec![
                join([
                    counted(stats.favorites, a.favorite_one, a.favorites),
                    counted(stats.playlists, a.playlist_one, a.playlists),
                    t.albums(stats.albums),
                ])
                .into(),
            ],
        ));
        if stats.plays > 0 {
            let time = if stats.listened >= Duration::from_secs(60) {
                format!("{} {}", a.about_time, hours(stats.listened))
            } else {
                String::new()
            };
            rows.push((a.plays, vec![join([stats.plays.to_string(), time]).into()]));
        }
        for (label, top) in [
            (a.top_artist, &stats.top_artist),
            (a.top_track, &stats.top_track),
        ] {
            if let Some((name, plays)) = top {
                let plays = counted(*plays, a.play_one, a.play_many);
                rows.push((label, vec![name.clone().into(), dim(format!(" · {plays}"))]));
            }
        }
    }

    let label_width = rows
        .iter()
        .map(|(label, _)| Span::raw(*label).width())
        .max()
        .unwrap_or(0)
        + 2;
    for (label, value) in rows {
        let pad = " ".repeat(label_width - Span::raw(label).width());
        let mut spans = vec![Span::styled(
            format!("{label}{pad}"),
            Style::new().fg(Color::Cyan),
        )];
        spans.extend(value);
        lines.push(Line::from(spans));
    }

    let (mark, message, background) = match &info.update {
        Update::Development => ("◆", a.development.to_string(), Color::Cyan),
        Update::Current => ("✓", a.up_to_date.to_string(), Color::Green),
        Update::Available { version, by_itself } => (
            "↑",
            match by_itself {
                true => format!("{} {version} · musicah --update", a.update_available),
                false => format!("{} {version}", a.update_available),
            },
            Color::Yellow,
        ),
        Update::Unknown => ("?", a.update_unknown.to_string(), Color::Gray),
    };
    lines.push(Line::default());
    let bar = format!(" {mark} {message} ");
    let pad = width
        .min(MAX_BAR_WIDTH)
        .saturating_sub(Span::raw(bar.as_str()).width());
    lines.push(Line::from(if colors {
        Span::styled(
            bar + &" ".repeat(pad),
            Style::new().fg(Color::Black).bg(background),
        )
    } else {
        Span::raw(bar.trim().to_string())
    }));
    if colors {
        lines.push(Line::default());
        for first in [0u8, 8] {
            let block = |i| Span::styled("   ", Style::new().bg(Color::Indexed(first + i)));
            lines.push(Line::from((0..8).map(block).collect::<Vec<_>>()));
        }
    }
    lines.into_iter().map(|line| fit(line, width)).collect()
}

fn output_details(output: &OutputDevice, a: &AboutText) -> String {
    let kind = match output.kind {
        DeviceType::Speaker => a.speakers,
        DeviceType::Headphones => a.headphones,
        DeviceType::Headset => a.headset,
        _ => "",
    };
    let connection = match output.connection {
        InterfaceType::BuiltIn | InterfaceType::Pci => a.built_in,
        InterfaceType::Usb => "USB",
        InterfaceType::Bluetooth => "Bluetooth",
        InterfaceType::Hdmi => "HDMI",
        InterfaceType::DisplayPort => "DisplayPort",
        InterfaceType::Thunderbolt => "Thunderbolt",
        InterfaceType::Spdif => "S/PDIF",
        InterfaceType::Network => a.network,
        InterfaceType::Virtual => a.virtual_output,
        _ => "",
    };
    let (rate, channels) = output.format.map_or_else(Default::default, |format| {
        let channels = match format.channels {
            1 => "mono".to_string(),
            2 => a.stereo.to_string(),
            n => format!("{n} {}", a.channels),
        };
        (
            format!("{} kHz", f64::from(format.sample_rate) / 1000.0),
            channels,
        )
    });
    join([kind.to_string(), connection.to_string(), rate, channels])
}

/// Joins the parts that are not empty.
fn join<const N: usize>(parts: [String; N]) -> String {
    let parts: Vec<String> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join(" · ")
}

fn dim(text: String) -> Span<'static> {
    Span::styled(text, Style::new().add_modifier(Modifier::DIM))
}

fn hours(time: Duration) -> String {
    match time.as_secs() / 60 {
        minutes @ ..60 => format!("{minutes} min"),
        minutes => format!("{} h", (minutes + 30) / 60),
    }
}

// ---------------------------------------------------------------------------
// Layout and output

fn beside(logo_width: usize, columns: usize) -> bool {
    columns >= 2 + logo_width + GAP + MIN_TEXT_WIDTH
}

fn text_width(logo_width: usize, columns: usize) -> usize {
    let taken = if beside(logo_width, columns) {
        2 + logo_width + GAP
    } else {
        2
    };
    // The last column stays free: some terminals wrap when it is filled.
    columns.saturating_sub(taken + 1)
}

fn side_by_side(
    logo: Vec<Line<'static>>,
    logo_width: usize,
    text: &[Line<'static>],
    columns: usize,
) -> Vec<Line<'static>> {
    let indent = |mut line: Line<'static>| {
        line.spans.insert(0, "  ".into());
        line
    };
    if !beside(logo_width, columns) {
        let gap = (!text.is_empty()).then(Line::default);
        return logo
            .into_iter()
            .chain(gap)
            .chain(text.iter().cloned())
            .map(indent)
            .collect();
    }
    let height = logo.len().max(text.len());
    let mut logo = logo.into_iter();
    (0..height)
        .map(|row| {
            let mut line = logo.next().unwrap_or_default();
            if let Some(text) = text.get(row) {
                line.spans
                    .push(" ".repeat(logo_width + GAP - line.width()).into());
                line.spans.extend(text.spans.iter().cloned());
            }
            indent(line)
        })
        .collect()
}

/// Shortens a line to `width` columns, ending with `…`.
fn fit(line: Line<'static>, width: usize) -> Line<'static> {
    if line.width() <= width {
        return line;
    }
    let mut left = width.saturating_sub(1);
    let mut spans = Vec::new();
    for span in line.spans {
        let mut kept = String::new();
        for c in span.content.chars() {
            let size = Span::raw(c.to_string()).width();
            if size > left {
                kept.push('…');
                spans.push(Span::styled(kept, span.style));
                return Line::from(spans);
            }
            left -= size;
            kept.push(c);
        }
        spans.push(Span::styled(kept, span.style));
    }
    Line::from(spans)
}

fn ansi(line: &Line) -> String {
    let mut text = String::new();
    for span in &line.spans {
        let mut codes = String::from("0");
        if span.style.add_modifier.contains(Modifier::BOLD) {
            codes += ";1";
        }
        if span.style.add_modifier.contains(Modifier::DIM) {
            codes += ";2";
        }
        if let Some(color) = span.style.fg {
            codes += &format!(";{}", color_code(color, 0));
        }
        if let Some(color) = span.style.bg {
            codes += &format!(";{}", color_code(color, 10));
        }
        text += &format!("\x1b[{codes}m{}", span.content);
    }
    text + "\x1b[0m"
}

/// SGR code of a foreground color; `shift` is 10 for a background.
fn color_code(color: Color, shift: u8) -> String {
    let code = match color {
        Color::Black => 30,
        Color::Red => 31,
        Color::Green => 32,
        Color::Yellow => 33,
        Color::Blue => 34,
        Color::Magenta => 35,
        Color::Cyan => 36,
        Color::Gray => 37,
        Color::DarkGray => 90,
        Color::Indexed(n @ ..8) => 30 + n,
        Color::Indexed(n @ 8..16) => 82 + n,
        _ => 39,
    };
    (code + shift).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::output::StreamSpec;
    use crate::i18n::Language;

    fn sample(update: Update) -> Info {
        Info {
            system: "Gentoo Linux".into(),
            tools: [
                Installed {
                    name: "yt-dlp",
                    version: Some("2026.12.12".into()),
                    managed: true,
                },
                Installed {
                    name: "Deno",
                    version: None,
                    managed: false,
                },
                Installed {
                    name: "ffmpeg",
                    version: Some("8.1.3".into()),
                    managed: false,
                },
            ],
            outputs: vec![
                OutputDevice {
                    name: "Ryzen Analog Stereo".into(),
                    kind: DeviceType::Headphones,
                    connection: InterfaceType::BuiltIn,
                    format: Some(StreamSpec {
                        sample_rate: 44_100,
                        channels: 2,
                    }),
                    in_use: true,
                },
                OutputDevice {
                    name: "TV".into(),
                    kind: DeviceType::Unknown,
                    connection: InterfaceType::Hdmi,
                    format: None,
                    in_use: false,
                },
            ],
            stats: Some(LibraryStats {
                favorites: 1,
                plays: 408,
                listened: Duration::from_secs(82_000),
                top_artist: Some(("Onda Corta".into(), 80)),
                ..LibraryStats::default()
            }),
            update,
        }
    }

    fn plain(info: &Info, language: Language) -> String {
        let lines = describe(info, i18n::text(language), usize::MAX, false);
        lines.iter().map(|line| format!("{line}\n")).collect()
    }

    #[test]
    fn describes_everything_in_both_languages() {
        let text = plain(
            &sample(Update::Available {
                version: "0.2.0".into(),
                by_itself: true,
            }),
            Language::It,
        );
        for expected in [
            "2026.12.12 · gestito da musicah\n",
            "Deno           non trovato\n",
            "● Ryzen Analog Stereo\n",
            "cuffie · interna · 44.1 kHz · stereo\n",
            "○ TV\n",
            "1 preferito · 0 playlist · 0 album\n",
            "408 · circa 23 h\n",
            "Onda Corta · 80 ascolti\n",
            "↑ Aggiornamento disponibile: 0.2.0 · musicah --update\n",
        ] {
            assert!(text.contains(expected), "{expected:?} not in\n{text}");
        }
        let text = plain(&sample(Update::Current), Language::En);
        assert!(text.contains("headphones · built-in"), "{text}");
        assert!(text.ends_with("✓ Up to date\n"), "{text}");
    }

    #[test]
    fn works_before_the_first_use() {
        let info = Info {
            outputs: Vec::new(),
            stats: None,
            ..sample(Update::Unknown)
        };
        let text = plain(&info, Language::En);
        assert!(
            text.contains("no output found") && !text.contains("Library"),
            "{text}"
        );
    }

    #[test]
    fn never_wider_than_the_window() {
        let logo = logo::find(logo::DEFAULT).unwrap();
        for columns in [20, 30, 59, 60, 61, 80, 200] {
            let width = text_width(logo.width(), columns);
            let text = describe(
                &sample(Update::Development),
                i18n::text(Language::It),
                width,
                true,
            );
            for line in side_by_side(logo.lines(), logo.width(), &text, columns) {
                assert!(line.width() < columns, "{} columns: {line}", columns);
            }
        }
    }

    #[test]
    fn windows_names() {
        let name = |ver| windows_name(ver);
        assert_eq!(
            name("\r\nMicrosoft Windows [Versione 10.0.26300.10253]\r\n").as_deref(),
            Some("Windows 11 (build 26300)")
        );
        assert_eq!(
            name("Microsoft Windows [Version 10.0.19045.1]").as_deref(),
            Some("Windows 10 (build 19045)")
        );
        assert_eq!(name("something else"), None);
    }

    #[test]
    fn colors_become_terminal_codes() {
        let line = Line::from(Span::styled(
            "x",
            Style::new().fg(Color::Reset).bg(Color::Cyan),
        ));
        assert_eq!(ansi(&line), "\x1b[0;39;46mx\x1b[0m");
        let line = Line::from(Span::styled("x", Style::new().bg(Color::Indexed(9))));
        assert_eq!(ansi(&line), "\x1b[0;101mx\x1b[0m");
    }
}
