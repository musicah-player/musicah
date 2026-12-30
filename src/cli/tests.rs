use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::args::{Action, CliError, PlayArgs, SearchArgs, Target, classify, parse_args};
use super::output::{format_path, format_status_line, format_track, tracks_json};
use crate::engine::{PlaybackState, Status};
use crate::logo;
use crate::types::format_duration;
use crate::types::{StreamFormat, TrackInfo, TrackRef};

fn parse(args: &[&str]) -> Result<Action, CliError> {
    parse_args(args.iter().copied())
}

fn play_args(args: &[&str]) -> PlayArgs {
    match parse(args).expect("arguments should parse") {
        Action::Play(play) => play,
        other => panic!("expected Play, got {other:?}"),
    }
}

fn status(
    state: PlaybackState,
    position: u64,
    duration: Option<u64>,
    volume: f32,
    gain_db: f32,
) -> Status {
    Status {
        state,
        track: None,
        format: Some(StreamFormat {
            codec: "opus".to_string(),
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: None,
        }),
        position: Duration::from_secs(position),
        duration: duration.map(Duration::from_secs),
        volume,
        gain_db,
        underruns: 0,
        output_errors: 0,
    }
}

#[test]
fn parses_play_subcommand() {
    let play = play_args(&["musicah", "play", "song.flac"]);
    assert_eq!(play.target, OsString::from("song.flac"));
    assert_eq!(play.volume, None);
    assert!(play.normalize);
    assert!(!play.paused);
}

#[test]
fn parses_download_subcommand() {
    let dl = match parse(&[
        "musicah", "download", "--dir", "/tmp/out", "Nightbus", "Lantern",
    ])
    .expect("download args should parse")
    {
        Action::Download(d) => d,
        other => panic!("expected Download, got {other:?}"),
    };
    assert_eq!(dl.target, OsString::from("Nightbus Lantern"));
    assert_eq!(dl.dir, Some(PathBuf::from("/tmp/out")));

    assert_eq!(
        parse(&["musicah", "download"]),
        Err(CliError::MissingTarget)
    );
    assert_eq!(
        parse(&["musicah", "download", "--dir"]),
        Err(CliError::MissingValue("--dir"))
    );
    assert_eq!(parse(&["musicah", "download", "--help"]), Ok(Action::Help));
}

#[test]
fn parses_search_subcommand() {
    let search = |args: &[&str]| parse(&[&["musicah", "search"], args].concat());
    assert_eq!(
        search(&["Nightbus", "Lantern", "--limit", "3", "--json"]),
        Ok(Action::Search(SearchArgs {
            query: OsString::from("Nightbus Lantern"),
            limit: 3,
            json: true,
        }))
    );
    assert_eq!(search(&["--json"]), Err(CliError::MissingTarget));
    for limit in ["0", "51", "many"] {
        assert_eq!(
            search(&["Nightbus", "--limit", limit]),
            Err(CliError::InvalidLimit(limit.into()))
        );
    }
}

#[test]
fn prints_what_other_programs_can_read() {
    let plain = |path: &str| format_path(Path::new(path));
    assert_eq!(plain(r"\\?\C:\Music\a.webm"), r"C:\Music\a.webm");
    let shared = r"\\?\UNC\nas\a.webm";
    assert_eq!(plain(shared), shared);
    assert_eq!(plain("/music/a.webm"), "/music/a.webm");

    let mut track = TrackInfo::new(TrackRef::YouTube("aB3-xY_7zQ9".into()), "Lantern");
    track.duration = Some(Duration::from_millis(61_500));
    assert_eq!(
        tracks_json(&[track]),
        serde_json::json!([{
            "title": "Lantern",
            "artist": null,
            "album": null,
            "duration": 61,
            "plays": null,
            "url": "https://www.youtube.com/watch?v=aB3-xY_7zQ9",
        }])
    );
}

#[test]
fn parses_shorthand() {
    let play = play_args(&["musicah", "song.flac"]);
    assert_eq!(play.target, OsString::from("song.flac"));
    assert_eq!(play.volume, None);
    assert!(play.normalize);
    assert!(!play.paused);
}

#[test]
fn parses_flags() {
    let play = play_args(&[
        "musicah",
        "play",
        "--volume",
        "75",
        "--no-norm",
        "--paused",
        "song.flac",
    ]);
    assert_eq!(play.target, OsString::from("song.flac"));
    assert_eq!(play.volume, Some(0.75));
    assert!(!play.normalize);
    assert!(play.paused);
}

fn classify_str(target: &str, exists: bool) -> Target {
    classify(OsStr::new(target), |_| exists)
}

#[test]
fn classifies_targets() {
    use Target::*;
    let yt = |id: &str| Online(TrackRef::YouTube(id.to_string()));
    assert_eq!(
        classify_str("https://www.youtube.com/watch?v=lantern0001&list=x", false),
        yt("lantern0001")
    );
    assert_eq!(
        classify_str("https://music.youtube.com/watch?v=lantern0001", false),
        yt("lantern0001")
    );
    assert_eq!(
        classify_str("https://youtu.be/lantern0001?si=abc", false),
        yt("lantern0001")
    );
    assert_eq!(
        classify_str(
            "https://soundcloud.com/artist/track/?si=abc&utm_source=x",
            false
        ),
        Online(TrackRef::SoundCloud(
            "https://soundcloud.com/artist/track".to_string()
        ))
    );
    assert_eq!(
        classify_str("https://example.com/a.opus", false),
        Url("https://example.com/a.opus".to_string())
    );
    // A YouTube URL without a video id (e.g. a channel) is a plain URL.
    assert_eq!(
        classify_str("https://www.youtube.com/@band", false),
        Url("https://www.youtube.com/@band".to_string())
    );
    // Hosts are matched exactly, not by substring.
    assert_eq!(
        classify_str("https://notyoutube.com/watch?v=lantern0001", false),
        Url("https://notyoutube.com/watch?v=lantern0001".to_string())
    );
    assert_eq!(
        classify_str("song.flac", false),
        File(PathBuf::from("song.flac"))
    );
    assert_eq!(
        classify_str("./track", false),
        File(PathBuf::from("./track"))
    );
    assert_eq!(
        classify_str("Music/track", true),
        File(PathBuf::from("Music/track"))
    );
    assert_eq!(
        classify_str("ON/OFF Nightfall", false),
        Query("ON/OFF Nightfall".to_string())
    );
    assert_eq!(
        classify_str("Lantern", true),
        File(PathBuf::from("Lantern")),
        "existing file without extension"
    );
    assert_eq!(
        classify_str("Nightbus Lantern", false),
        Query("Nightbus Lantern".to_string())
    );
}

#[test]
fn several_words_form_one_query() {
    let play = play_args(&["musicah", "play", "Nightbus", "Lantern", "--no-norm"]);
    assert_eq!(play.target, OsString::from("Nightbus Lantern"));
    assert!(!play.normalize);
}

#[test]
fn info_takes_a_logo() {
    assert_eq!(parse(&["musicah", "--update"]), Ok(Action::Update));
    assert_eq!(
        parse(&["musicah", "--update", "x"]),
        Err(CliError::UnknownOption("x".to_owned()))
    );
    assert_eq!(parse(&["musicah", "--info"]), Ok(Action::Info(None)));
    assert_eq!(
        parse(&["musicah", "--info", "--logo", "soft"]),
        Ok(Action::Info(logo::find("soft")))
    );
    assert_eq!(
        parse(&["musicah", "--info", "--logo"]),
        Err(CliError::MissingValue("--logo"))
    );
    assert_eq!(
        parse(&["musicah", "--info", "--logo", "x"]),
        Err(CliError::UnknownLogo("x".into()))
    );
    assert_eq!(
        parse(&["musicah", "--info", "x"]),
        Err(CliError::UnknownOption("x".into()))
    );
}

#[test]
fn help_and_version() {
    assert_eq!(parse(&["musicah", "--help"]), Ok(Action::Help));
    assert_eq!(parse(&["musicah", "-h"]), Ok(Action::Help));
    assert_eq!(parse(&["musicah", "play", "--help"]), Ok(Action::Help));
    assert_eq!(parse(&["musicah", "--version"]), Ok(Action::Version));
    assert_eq!(parse(&["musicah", "-V"]), Ok(Action::Version));
    assert_eq!(
        parse(&["musicah", "play", "--version"]),
        Ok(Action::Version)
    );
    assert_eq!(parse(&["musicah"]), Ok(Action::Tui));
    assert_eq!(parse(&["musicah", "tui"]), Ok(Action::Tui));
}

#[test]
fn rejects_invalid_volume() {
    assert_eq!(
        parse(&["musicah", "play", "--volume", "150", "song.flac"]),
        Err(CliError::InvalidVolume("150".to_string()))
    );
    assert_eq!(
        parse(&["musicah", "play", "--volume", "abc", "song.flac"]),
        Err(CliError::InvalidVolume("abc".to_string()))
    );
    assert_eq!(
        parse(&["musicah", "play", "--volume"]),
        Err(CliError::MissingValue("--volume"))
    );
}

#[test]
fn rejects_bad_arguments() {
    assert_eq!(parse(&["musicah", "play"]), Err(CliError::MissingTarget));
    assert_eq!(
        parse(&["musicah", "play", "--unknown", "song.flac"]),
        Err(CliError::UnknownOption("--unknown".to_string()))
    );
}

#[test]
fn formats_durations() {
    assert_eq!(format_duration(Duration::ZERO), "00:00");
    assert_eq!(format_duration(Duration::from_secs(83)), "01:23");
    assert_eq!(format_duration(Duration::from_secs(299)), "04:59");
    assert_eq!(format_duration(Duration::from_secs(3661)), "1:01:01");
}

#[test]
fn formats_the_status_line() {
    let line = format_status_line(&status(PlaybackState::Playing, 83, Some(299), 0.85, -3.2));
    assert_eq!(
        line,
        "▶ 01:23 / 04:59 · opus 48.0 kHz 2ch · vol 85% · gain -3.2 dB · 0 underrun"
    );
}

#[test]
fn status_is_bit_transparent_only_at_exact_unity() {
    let line = format_status_line(&status(PlaybackState::Playing, 0, Some(299), 1.0, 0.0));
    assert!(line.contains("bit-transparent"));
    assert!(!line.contains("gain +0.0 dB"));

    let attenuated = format_status_line(&status(PlaybackState::Playing, 0, Some(299), 1.0, -3.2));
    assert!(!attenuated.contains("bit-transparent"));
    assert!(attenuated.contains("gain -3.2 dB"));

    let volume_below_unity =
        format_status_line(&status(PlaybackState::Playing, 0, Some(299), 0.5, 0.0));
    assert!(!volume_below_unity.contains("bit-transparent"));
    assert!(volume_below_unity.contains("gain +0.0 dB"));

    let nearly_unity = format_status_line(&status(
        PlaybackState::Playing,
        0,
        Some(299),
        0.999_999_94,
        0.0,
    ));
    assert!(!nearly_unity.contains("bit-transparent"));
}

#[test]
fn status_shows_output_errors() {
    let mut st = status(PlaybackState::Playing, 0, Some(299), 0.85, 0.0);
    st.output_errors = 2;
    assert!(format_status_line(&st).contains("2 output errors"));
}

#[test]
fn status_handles_unknown_duration() {
    let line = format_status_line(&status(PlaybackState::Paused, 5, None, 0.85, 0.0));
    assert!(line.starts_with("⏸ 00:05 / --:--"));
}

#[test]
fn titles_do_not_control_the_terminal() {
    let title = "\u{1b}]0;owned\u{7}\u{1b}[31mSong\nname";
    let info = TrackInfo::new(TrackRef::YouTube("aB3-xY_7zQ9".into()), title);
    assert_eq!(format_track(&info), "♪ ]0;owned[31mSong name");
}
