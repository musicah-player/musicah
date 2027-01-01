use std::sync::Arc;
use std::time::Duration;

use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::cover::CoverProtocols;
use super::meters::MeterState;
use super::text::{format_count, format_count_short, text_width, truncate_chars};
use super::track_info::format_gain;
use super::*;
use crate::catalog::{SharedPlaylist, SharedSong};
use crate::config::SearchSource;
use crate::engine::{AudioMeters, PlaybackState, Status};
use crate::i18n;
use crate::i18n::Language;
use crate::keymap::{Action, Key};
use crate::library::{AlbumInfo, Import, ImportReport};
use crate::lyrics::Lyrics;
use crate::track_details::TrackDetails;
use crate::tui::state::{
    AppState, HelpTab, HelpWindow, MainView, Opened, Overlay, Pane, SearchMode, SongChoice,
    TrackListKind, TrackRow, UpdateStep, UpdateWindow,
};
use crate::types::{StreamFormat, TrackInfo, TrackRef};

fn sample_status() -> Status {
    Status {
        state: PlaybackState::Playing,
        track: Some(TrackInfo {
            track_ref: TrackRef::YouTube("lantern0001".into()),
            title: "Lantern (At the End of a Pier)".into(),
            artist: Some("Nightbus".into()),
            album: Some("Slow Ferry".into()),
            track_number: Some(11),
            duration: Some(Duration::from_secs(300)),
            cover: None,
            online_plays: None,
            gain: Default::default(),
        }),
        format: Some(StreamFormat {
            codec: "opus".into(),
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: None,
        }),
        position: Duration::from_secs(90),
        duration: Some(Duration::from_secs(300)),
        volume: 0.85,
        gain_db: -3.2,
        underruns: 0,
        output_errors: 0,
    }
}

#[test]
fn renders_main_layout_and_overlays_without_panicking() {
    for lang in [Language::En, Language::It] {
        let mut state = AppState::new(SearchSource::YouTubeMusic, lang);
        let st = sample_status();
        let mut meters = MeterState::default();
        meters.update(
            AudioMeters {
                left_rms: 0.25,
                right_rms: 0.20,
                peak: 0.65,
            },
            true,
        );
        let mut covers = CoverProtocols::default();
        state.queue.push(st.track.clone().unwrap());
        state.queue.select(0);

        for (w, h) in [(120, 36), (80, 24), (50, 14)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                .unwrap();

            state.open_search();
            terminal
                .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                .unwrap();

            state.open_help();
            terminal
                .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                .unwrap();

            state.open_track_info(st.track.clone().unwrap(), 7, true);
            terminal
                .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                .unwrap();

            state.overlay = Overlay::ImportReport {
                playlist_id: 7,
                name: "Night bus".into(),
                report: ImportReport {
                    missing: vec!["Lantern · Vera Lune".into(); 30],
                    doubtful: vec![("Harbour · Nightbus".into(), "Harbour (Live)".into())],
                },
                scroll: 99,
            };
            terminal
                .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                .unwrap();
            assert!(state.window_max_scroll.get() > 0);

            let mut update = UpdateWindow::new("9.9.9".into());
            for step in [
                UpdateStep::Offer,
                UpdateStep::Working(50),
                UpdateStep::Ready("musicah".into()),
                UpdateStep::Failed("no connection ".repeat(40)),
            ] {
                update.step = step;
                state.overlay = Overlay::Update(update.clone());
                terminal
                    .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                    .unwrap();
            }
            state.overlay = Overlay::News {
                opened: Opened::now(),
                scroll: 99,
            };
            terminal
                .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                .unwrap();

            state.overlay = Overlay::None;
        }
    }
}

#[test]
fn the_end_of_a_long_link_stays_in_sight() {
    let (mut state, st) = (
        AppState::new(SearchSource::YouTubeMusic, Language::It),
        sample_status(),
    );
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    state.overlay = Overlay::ImportPlaylist {
        from: format!("https://open.spotify.com/playlist/{}END", "x".repeat(60)),
    };
    assert!(redraw(&mut terminal, &state, &st).contains("xEND█"));
}

#[test]
fn the_news_fill_the_window_and_scroll_when_it_is_small() {
    let (mut state, st) = (
        AppState::new(SearchSource::YouTubeMusic, Language::En),
        sample_status(),
    );
    let opened = Opened::now();
    state.overlay = Overlay::News { opened, scroll: 0 };
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    let screen = redraw(&mut terminal, &state, &st);
    assert!(screen.contains(env!("CARGO_PKG_VERSION")));
    assert!(screen.contains("Press I and paste"));
    // With the mascot, and nothing of what is under it.
    assert!(screen.contains("▀███▀") && !screen.contains("LIBRARY"));
    assert_eq!(state.window_max_scroll.get(), 0);
    // Only where it is true.
    assert!(!screen.contains("Automatic updates"));
    state.updates_itself = true;
    assert!(redraw(&mut terminal, &state, &st).contains("Automatic updates"));

    let mut terminal = Terminal::new(TestBackend::new(44, 14)).unwrap();
    assert!(!redraw(&mut terminal, &state, &st).contains("just press Enter"));
    let scroll = state.window_max_scroll.get();
    assert!(scroll > 0);
    state.overlay = Overlay::News { opened, scroll };
    assert!(redraw(&mut terminal, &state, &st).contains("just press Enter"));
}

fn redraw(terminal: &mut Terminal<TestBackend>, state: &AppState, st: &Status) -> String {
    let (meters, mut covers) = (MeterState::default(), CoverProtocols::default());
    terminal
        .draw(|f| draw(f, state, st, &meters, &mut covers))
        .unwrap();
    buffer_text(terminal)
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn sample_artist_page() -> crate::catalog::ArtistPage {
    use crate::catalog::{ArtistMoreRef, ArtistPage, ArtistSummary};
    ArtistPage {
        artist: ArtistSummary {
            id: "ytm:UCnightbus".into(),
            name: "Nightbus".into(),
            subtitle: Some("3.1M monthly audience".into()),
            cover: None,
        },
        top_songs: vec![sample_status().track.unwrap()],
        albums: vec![AlbumInfo {
            id: "ytm:MPREb_wp".into(),
            title: "Slow Ferry".into(),
            artist: Some("Nightbus".into()),
            year: Some(2000),
            cover: None,
            saved: true,
        }],
        singles: Vec::new(),
        more_songs: Some(ArtistMoreRef {
            browse_id: "VLtop".into(),
            params: None,
        }),
        more_albums: None,
        more_singles: None,
    }
}

#[test]
fn renders_search_pills_artist_list_artist_page_and_confirm_dialog() {
    let st = sample_status();
    let meters = MeterState::default();
    let mut covers = CoverProtocols::default();
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let mut terminal = Terminal::new(TestBackend::new(140, 36)).unwrap();

    state.open_search();
    if let Overlay::Search { mode, .. } = &mut state.overlay {
        *mode = SearchMode::YouTubeMusicArtists;
    }
    let text = redraw(&mut terminal, &state, &st);
    assert!(
        text.contains("Artists"),
        "pill row shows the Artists source"
    );
    assert!(text.contains("YouTube Music · Artists"));
    state.overlay = Overlay::None;

    state.show_artists(
        "Artists — nightbus",
        crate::tui::state::ArtistListKind::Results,
        vec![sample_artist_page().artist],
    );
    state.pane = Pane::Main;
    assert!(redraw(&mut terminal, &state, &st).contains("3.1M monthly audience"));

    state.push_view(MainView::artist(sample_artist_page()));
    let text = redraw(&mut terminal, &state, &st);
    assert!(text.contains("TOP SONGS"));
    assert!(text.contains("Show all"));
    assert!(text.contains("ALBUMS"));
    assert!(text.contains("★ Slow Ferry"));

    state.overlay = Overlay::ConfirmDeletePlaylist {
        id: 1,
        name: "Road Trip".into(),
        track_count: 12,
    };
    let text = redraw(&mut terminal, &state, &st);
    assert!(text.contains("Road Trip"));
    assert!(text.contains("12 tracks"));

    state.overlay = Overlay::None;
    state.show_tracks(
        "♥ Favorites",
        TrackListKind::Favorites,
        vec![crate::tui::state::TrackRow::new(st.track.clone().unwrap())],
    );
    state.cycle_sort();
    state.toggle_offline_only();
    state.set_view_filter("change".into());
    let text = redraw(&mut terminal, &state, &st);
    assert!(text.contains("Title ↑"));
    assert!(text.contains("↓ offline"));
    assert!(text.contains("filter: \"change\""));

    for overlay in [
        Overlay::FilterList {
            query: "nightbus".into(),
            previous: String::new(),
        },
        Overlay::RenamePlaylist {
            id: 1,
            name: "Chill".into(),
        },
        Overlay::SaveQueueAsPlaylist {
            name: "Night".into(),
        },
    ] {
        state.overlay = overlay;
        terminal
            .draw(|f| draw(f, &state, &st, &meters, &mut covers))
            .unwrap();
    }
}

#[test]
fn gain_label_honors_exact_bit_transparent() {
    let mut st = sample_status();
    st.volume = 1.0;
    st.gain_db = 0.0;
    assert!(format_gain(&st).contains("bit-transparent"));

    st.volume = 0.99;
    assert!(!format_gain(&st).contains("bit-transparent"));
}

#[test]
fn meter_state_rises_on_signal_and_decays_when_paused() {
    let mut m = MeterState::default();
    m.update(
        AudioMeters {
            left_rms: 0.3,
            right_rms: 0.15,
            peak: 0.7,
        },
        true,
    );
    assert!(m.left > m.right && m.right > 0.0);
    assert!(m.peak_db.is_some());

    let peak_before = m.left;
    for _ in 0..30 {
        m.update(AudioMeters::default(), false);
    }
    assert!(m.left < peak_before);
    assert_eq!(m.left, 0.0);
}

#[test]
fn formats_large_counts_with_commas() {
    let (en, it) = (i18n::text(Language::En), i18n::text(Language::It));
    assert_eq!(format_count(1_287_881, it), "1.287.881");
    assert_eq!(format_count(0, en), "0");
    assert_eq!(format_count(999, en), "999");
    assert_eq!(format_count(1_287_881, en), "1,287,881");
    assert_eq!(format_count(114_054_786, en), "114,054,786");
}

fn rendered(state: &AppState, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut covers = CoverProtocols::default();
    terminal
        .draw(|f| {
            draw(
                f,
                state,
                &sample_status(),
                &MeterState::default(),
                &mut covers,
            )
        })
        .unwrap();
    buffer_text(&terminal)
}

fn shared_songs(count: usize) -> Vec<SharedSong> {
    (1..=count)
        .map(|number| SharedSong {
            title: format!("Lantern {number}"),
            artists: vec!["Vera Lune".into(), "Nightbus".into()],
            duration: Some(Duration::from_secs(193)),
        })
        .collect()
}

#[test]
fn the_songs_of_a_playlist_can_be_chosen_while_the_others_arrive() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let mut choice = SongChoice::new("id".into());
    state.overlay = Overlay::ChooseSongs(choice.clone());
    assert!(rendered(&state, 80, 24).contains("Reading the list"));

    choice.start(SharedPlaylist {
        name: "Night bus".into(),
        songs: shared_songs(97),
        total: None,
    });
    choice.toggle();
    (choice.here, choice.total) = (150, Some(290));
    state.overlay = Overlay::ChooseSongs(choice.clone());
    let text = rendered(&state, 80, 24);
    assert!(text.contains(" Night bus "));
    assert!(text.contains("150 / 290"));
    assert!(
        text.contains("▎   Lantern 1 — Vera Lune, Nightbus"),
        "{text}"
    );
    assert!(text.contains("✓ Lantern 2 — Vera Lune, Nightbus"));
    assert!(text.contains("3:13"));

    choice.complete(Some(SharedPlaylist {
        name: String::new(),
        songs: shared_songs(400),
        total: Some(512),
    }));
    choice.move_by(isize::MAX);
    state.overlay = Overlay::ChooseSongs(choice.clone());
    let text = rendered(&state, 80, 24);
    assert!(text.contains("Chosen: 399 / 400 · the playlist is longer: 512"));
    assert!(text.contains("Lantern 400 "));

    choice.total = Some(400);
    choice.songs.truncate(398);
    state.overlay = Overlay::ChooseSongs(choice.clone());
    assert!(rendered(&state, 80, 24).contains("not available on Spotify: 2"));

    choice.complete(None);
    state.overlay = Overlay::ChooseSongs(choice.clone());
    assert!(rendered(&state, 90, 24).contains("could not be read"));
    choice.no_browser = true;
    state.overlay = Overlay::ChooseSongs(choice);
    assert!(rendered(&state, 110, 24).contains("need a browser"));
    for (width, height) in [(10, 4), (1, 1), (40, 8)] {
        rendered(&state, width, height);
    }
}

#[test]
fn songs_still_to_be_found_are_in_their_playlist() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let found = TrackInfo::new(TrackRef::YouTube("aaaaaaaaaaa".into()), "Harbour");
    let rows = TrackRow::from_infos(vec![found; 50]);
    let kind = TrackListKind::Playlist { id: 7 };
    state.main_view = MainView::track_list("Night bus", kind, rows);
    state.pane = Pane::Main;
    state.main_selected = 49;
    let lines = |state: &AppState| -> usize {
        let text = rendered(state, 120, 40);
        text.matches('◌').count()
    };
    assert_eq!(lines(&state), 0);
    state.imports.set(vec![Import {
        playlist_id: 7,
        total: 100,
        songs: (0..).zip(shared_songs(100)).collect(),
        ..Import::default()
    }]);
    assert!(lines(&state) > 5, "in sight from the last track too");
    assert!(rendered(&state, 120, 40).contains("0/100 · looking for the songs"));
    // They cannot be filtered: they would seem not to be there.
    state.view_filter = "harbour".into();
    assert_eq!(lines(&state), 0);
}

fn help_window(state: &mut AppState) -> &mut HelpWindow {
    match &mut state.overlay {
        Overlay::Help(window) => window,
        other => panic!("{other:?}"),
    }
}

#[test]
fn commands_scroll_to_the_last_one_in_small_windows() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.open_help();
    for (width, height) in [(80, 24), (50, 14), (34, 10)] {
        help_window(&mut state).selected = 0;
        assert!(!rendered(&state, width, height).contains("Quit"));
        help_window(&mut state).selected = Action::ALL.len() - 1;
        assert!(rendered(&state, width, height).contains("Quit"));
    }
    help_window(&mut state).filter = "zzz".into();
    assert!(rendered(&state, 80, 24).contains("No command matches"));
}

#[test]
fn a_changed_key_shows_up_everywhere() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.pane = Pane::Queue;
    assert!(rendered(&state, 130, 38).contains("Press a on a track"));
    state.keymap.assign(Action::Enqueue, Key::char('t'));
    state.keymap.assign(Action::Search, Key::char('.'));
    let screen = rendered(&state, 130, 38);
    assert!(screen.contains("Press t on a track"), "{screen}");
    assert!(screen.contains(". search"), "{screen}");
    state.open_help();
    help_window(&mut state).filter = "queue".into();
    assert!(rendered(&state, 130, 38).contains("• t"));
}

#[test]
fn settings_are_all_visible_in_a_small_terminal() {
    for lang in [Language::En, Language::It] {
        let mut state = AppState::new(SearchSource::YouTubeMusic, lang);
        state.overlay = Overlay::Help(HelpWindow::open(HelpTab::Settings));
        let t = i18n::text(lang);
        let screen = rendered(&state, 80, 24);
        for name in [t.set_language, t.set_folder, t.set_output, t.set_meters] {
            assert!(screen.contains(name), "{name}\n{screen}");
        }
    }
}

#[test]
fn compact_shows_queue_and_track_alone_at_any_size() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let t = i18n::text(Language::En);
    state.queue.push(sample_status().track.unwrap());
    state.toggle_compact();
    for (width, height) in [(130, 38), (40, 30), (30, 14), (24, 8)] {
        let screen = rendered(&state, width, height);
        assert!(screen.contains(t.pane_queue), "{screen}");
        assert!(screen.contains("●"), "progress\n{screen}");
        assert!(!screen.contains(t.pane_library), "{screen}");
    }
    state.toggle_compact();
    assert!(rendered(&state, 130, 38).contains(t.pane_library));
}

fn state_with_lyrics() -> AppState {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.queue.push(sample_status().track.unwrap());
    state.pane = Pane::Main;
    let lyrics = "[01:20.00] The rain draws a map\n[01:28.00] Last tram, take us where\n\
                  [01:35.00] the night ends on the sea\n[04:00.00] Far away";
    let lyrics = Lyrics::parse(lyrics, None).unwrap();
    state.lyrics_found(Arc::new(lyrics));
    state
}

#[test]
fn lyrics_take_the_place_of_the_queue() {
    let mut state = state_with_lyrics();
    let t = i18n::text(Language::En);
    let sung = "Last tram, take us where";
    assert!(!rendered(&state, 130, 38).contains(sung), "only if asked");
    for (width, height) in [(130, 38), (60, 30), (40, 30)] {
        rendered(&state, width, height);
        assert!(state.toggle_lyrics());
        let screen = rendered(&state, width, height);
        assert!(
            screen.contains(t.pane_lyrics) && screen.contains(sung),
            "{screen}"
        );
        assert!(!screen.contains(t.pane_queue), "{screen}");
        assert!(!state.toggle_lyrics());
        assert!(!rendered(&state, width, height).contains(sung));
    }

    // Focused, the queue comes back; `t` shows the lyrics again.
    rendered(&state, 130, 38);
    state.pane = Pane::Main;
    state.toggle_lyrics();
    state.pane = Pane::Queue;
    assert!(rendered(&state, 130, 38).contains(t.pane_queue));
    assert!(state.toggle_lyrics());
    assert!(rendered(&state, 130, 38).contains(sung));

    state.lyrics_missing(t.lyrics_missing);
    let screen = rendered(&state, 130, 38);
    assert!(screen.contains(t.lyrics_missing), "{screen}");
    assert!(screen.contains(t.pane_queue), "{screen}");
}

#[test]
fn full_lyrics_fill_any_window_and_close() {
    let mut state = state_with_lyrics();
    let t = i18n::text(Language::En);
    state.toggle_full_lyrics();
    for (width, height) in [(130, 38), (76, 20), (76, 14), (40, 30), (24, 10)] {
        let screen = rendered(&state, width, height);
        assert!(screen.contains("Last tram"), "{screen}");
        assert!(screen.contains("●"), "progress\n{screen}");
        assert!(!screen.contains(t.pane_library), "{screen}");
    }
    assert!(rendered(&state, 130, 38).contains("T close"));
    assert!(rendered(&state, 130, 38).contains("LUFS"));
    state.lyrics_missing(t.lyrics_missing);
    assert!(rendered(&state, 130, 38).contains(t.pane_queue));
    state.toggle_full_lyrics();
    assert_eq!(state.pane, Pane::Main);
    assert!(rendered(&state, 130, 38).contains(t.pane_library));
}

#[test]
fn hints_follow_the_pane_and_empty_views_explain_themselves() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.music_dir = "~/Songs".into();
    assert!(rendered(&state, 130, 38).contains("n new playlist"));
    state.pane = Pane::Queue;
    state.queue.push(sample_status().track.unwrap());
    for width in [130, 80, 50] {
        assert!(rendered(&state, width, 24).contains("F1 menu"));
    }
    assert!(rendered(&state, 130, 38).contains("c clear"));
    state.show_tracks("Local", TrackListKind::LocalFiles, Vec::new());
    assert!(rendered(&state, 130, 38).contains("Put files in ~/Songs"));
    assert!(rendered(&state, 130, 38).contains("LUFS"));
    state.show_meters = false;
    assert!(!rendered(&state, 130, 38).contains("LUFS"));
}

#[test]
fn truncation_counts_terminal_columns() {
    assert_eq!(truncate_chars("hello", 5), "hello");
    assert_eq!(truncate_chars("hello", 4), "hel…");
    let korean = truncate_chars("방탄소년단", 6);
    assert_eq!(korean, "방탄…");
    assert!(text_width(&korean) <= 6);
}

#[test]
fn narrow_windows_drop_columns_and_never_overlap_the_header() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    state.queue.push(sample_status().track.unwrap());
    let t = i18n::text(Language::En);
    let panes = |state: &AppState, width| {
        let text = rendered(state, width, 24);
        (text.contains(t.pane_library), text.contains(t.pane_queue))
    };
    assert_eq!(panes(&state, 130), (true, true));
    assert_eq!(panes(&state, 60), (true, false));
    state.pane = Pane::Queue;
    assert_eq!(panes(&state, 60), (false, true));
    state.pane = Pane::Main;
    assert_eq!(panes(&state, 40), (false, false));

    state.toast = Some("a very long message that cannot possibly fit in here at all".into());
    for width in [40, 60, 80] {
        let text = rendered(&state, width, 24);
        let header = text.lines().next().unwrap();
        assert!(header.contains("vol "), "{header}");
        assert_eq!(header.contains('…'), width < 80, "{header}");
    }
}

#[test]
fn emoji_never_exceed_the_room_for_a_title() {
    let title = "I ❤️ you ❤️ a very long song title 👨‍👩‍👧 that does not fit in the column at all";
    for width in 0..60 {
        assert!(
            text_width(&truncate_chars(title, width)) <= width,
            "{width}"
        );
    }
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let mut track = TrackInfo::new(TrackRef::YouTube("a".into()), title);
    track.artist = Some("Some ❤️ one".into());
    track.duration = Some(Duration::from_secs(200));
    state.queue.push(track);
    state.toast = Some(title.repeat(3));
    for width in 20..200 {
        rendered(&state, width, 30);
    }
}

#[test]
fn track_info_scrolls_to_its_last_line() {
    let prose = "The quick brown fox jumps over the lazy dog while international communication \
                 representatives continuously demonstrate extraordinary responsibilities. ";
    let link = "Follow the artist here: https://www.example.com/some/really/long/path/index.html\n";
    for text in [prose.repeat(20), link.repeat(15)] {
        for (width, height) in [(80, 24), (120, 36), (160, 45)] {
            let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
            state.open_track_info(TrackInfo::new(TrackRef::YouTube("a".into()), "T"), 0, false);
            if let Overlay::TrackInfo {
                details,
                loading,
                scroll,
                ..
            } = &mut state.overlay
            {
                let description = Some(format!("{text}\nTHE-END"));
                *details = Some(Box::new(TrackDetails {
                    description,
                    ..Default::default()
                }));
                *loading = false;
                *scroll = u16::MAX;
            }
            let screen = rendered(&state, width, height);
            assert!(screen.contains("THE-END"), "{width}x{height}\n{screen}");
        }
    }
}

#[test]
fn short_counts_fit_in_a_few_columns() {
    let en = |n| format_count_short(n, i18n::text(Language::En));
    let it = |n| format_count_short(n, i18n::text(Language::It));
    assert_eq!(en(999), "999");
    assert_eq!(en(5_200), "5200");
    assert_eq!(en(10_000), "10K");
    assert_eq!(en(2_300_000), "2.3M");
    assert_eq!(en(34_900_000), "34M");
    assert_eq!(en(1_200_000_000), "1.2B");
    assert_eq!(it(757_105), "757 mila");
    assert_eq!(it(1_200_000_000), "1,2 Mld");
}

#[test]
fn online_plays_are_shown_only_where_there_is_room() {
    let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
    let mut track = sample_status().track.unwrap();
    track.online_plays = Some(1_200_000_000);
    state.show_tracks(
        "Results",
        TrackListKind::Results,
        TrackRow::from_infos(vec![track]),
    );
    assert!(rendered(&state, 180, 30).contains("1.2B"));
    for width in [60, 90, 120] {
        assert!(!rendered(&state, width, 30).contains("1.2B"), "{width}");
    }
}
