use std::path::PathBuf;
use std::time::Duration;

use serde_json::json;

use super::fallback::{encode_query_component, parse_album_ids, parse_album_json};
use super::innertube::{
    parse_innertube_album_browse_json, parse_innertube_albums_json,
    parse_innertube_artist_page_json, parse_innertube_artists_json, parse_innertube_songs_json,
};
use super::ranking::{
    combine_sources, is_soundcloud_preview, merge_and_rank_best, new_tracks, rank_by_plays,
};
use super::*;
use crate::source::ytdlp::{YtDlp, parse_search_json};
use crate::types::{TrackInfo, TrackRef};

const YTM_ALBUMS_SEARCH: &str = r#"{
      "entries": [
        {"ie_key": "YoutubeTab", "id": "MPREb_slowferry01", "_type": "url", "url": "https://music.youtube.com/browse/MPREb_slowferry01"},
        {"ie_key": "YoutubeTab", "id": "MPREb_slowferry02", "_type": "url", "url": "https://music.youtube.com/browse/MPREb_slowferry02"},
        {"ie_key": "YoutubeTab", "id": "MPREb_slowferry01", "_type": "url", "url": "https://music.youtube.com/browse/MPREb_slowferry01"}
      ]
    }"#;

const YTM_SLOW_FERRY: &str = r#"{
      "id": "OLAK5uy_slow-ferry_slow-ferry_slow-ferry_",
      "title": "Album - Slow Ferry",
      "thumbnails": [
        {"url": "https://lh3.googleusercontent.com/small", "width": 120, "height": 120},
        {"url": "https://lh3.googleusercontent.com/large", "width": 544, "height": 544}
      ],
      "entries": [
        {"id": "backshore01", "title": "Back to Shore (Short Version)", "duration": 238, "channel": "Nightbus"},
        {"id": "lantern0001", "title": "Lantern (At the End of a Pier)", "duration": 300, "channel": "Nightbus"}
      ]
    }"#;

const YTM_SONGS_SEARCH: &str = r#"{
      "entries": [
        {"id": "lantern0002", "title": "Lantern (At the End of a Pier)", "duration": null, "channel": null, "url": "https://music.youtube.com/watch?v=lantern0002"},
        {"id": "backshore01", "title": "Back to Shore (Short Version)", "duration": 238, "channel": "Nightbus"},
        {"id": "bad", "title": "Not a valid video id"}
      ]
    }"#;

const INNERTUBE_SONGS_FIXTURE: &str = r#"{
      "contents": {
        "items": [
          {
            "musicResponsiveListItemRenderer": {
              "overlay": {
                "musicItemThumbnailOverlayRenderer": {
                  "content": {
                    "musicPlayButtonRenderer": {
                      "playNavigationEndpoint": {
                        "watchEndpoint": {"videoId": "clubaurora1"}
                      }
                    }
                  }
                }
              },
              "thumbnail": {
                "musicThumbnailRenderer": {
                  "thumbnail": {
                    "thumbnails": [
                      {"url": "https://yt3.googleusercontent.com/small", "width": 60, "height": 60},
                      {"url": "https://yt3.googleusercontent.com/med", "width": 120, "height": 120}
                    ]
                  }
                }
              },
              "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Club Aurora"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                  {"text": "Marlo", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCmarlo0000000000000001Q"}}},
                  {"text": " • "},
                  {"text": "Spare Parts", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_spareparts1"}}},
                  {"text": " • "},
                  {"text": "4:44"}
                ]}}}
              ]
            }
          },
          {
            "musicResponsiveListItemRenderer": {
              "playlistItemData": {"videoId": "clubaurora2"},
              "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Club Aurora"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                  {"text": "Some Cover Singer", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC_other"}}},
                  {"text": " • "},
                  {"text": "Club Aurora", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_other"}}},
                  {"text": " • "},
                  {"text": "2:32"}
                ]}}}
              ]
            }
          }
        ]
      }
    }"#;

const INNERTUBE_ALBUMS_FIXTURE: &str = r#"{
      "contents": [
        {
          "musicResponsiveListItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_slowferry01"}},
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
              {"url": "https://lh3.googleusercontent.com/a544", "width": 544, "height": 544}
            ]}}},
            "flexColumns": [
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Slow Ferry"}]}}},
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Album • Nightbus • 2000"}]}}}
            ]
          }
        }
      ]
    }"#;

#[test]
fn encodes_query_components() {
    assert_eq!(
        encode_query_component("Nightbus Slow Ferry"),
        "Nightbus+Slow+Ferry"
    );
    assert_eq!(encode_query_component("A+B&C#1"), "A%2BB%26C%231");
    assert_eq!(encode_query_component("perché"), "perch%C3%A9");
}

#[test]
fn parses_innertube_songs_with_artist_album_and_duration() {
    let tracks = parse_innertube_songs_json(INNERTUBE_SONGS_FIXTURE).unwrap();
    assert_eq!(tracks.len(), 2);

    assert_eq!(tracks[0].track_ref, TrackRef::YouTube("clubaurora1".into()));
    assert_eq!(tracks[0].title, "Club Aurora");
    assert_eq!(tracks[0].artist.as_deref(), Some("Marlo"));
    assert_eq!(tracks[0].album.as_deref(), Some("Spare Parts"));
    assert_eq!(tracks[0].duration, Some(Duration::from_secs(284)));
    assert_eq!(
        tracks[0].cover.as_deref(),
        Some("https://yt3.googleusercontent.com/med")
    );

    assert_eq!(tracks[1].artist.as_deref(), Some("Some Cover Singer"));
    assert_eq!(tracks[1].duration, Some(Duration::from_secs(152)));
}

#[test]
fn parses_innertube_albums_with_year_and_artist() {
    let albums = parse_innertube_albums_json(INNERTUBE_ALBUMS_FIXTURE).unwrap();
    assert_eq!(albums.len(), 1);
    assert_eq!(albums[0].id, "ytm:MPREb_slowferry01");
    assert_eq!(albums[0].title, "Slow Ferry");
    assert_eq!(albums[0].artist.as_deref(), Some("Nightbus"));
    assert_eq!(albums[0].year, Some(2000));
    assert_eq!(
        albums[0].cover.as_deref(),
        Some("https://lh3.googleusercontent.com/a544")
    );
}

#[test]
fn best_search_ranks_lossless_local_above_ytm_and_filters_sc_previews() {
    let mut local_flac = TrackInfo::new(
        TrackRef::Local(PathBuf::from("/music/Marlo - Club Aurora.flac")),
        "Club Aurora",
    );
    local_flac.artist = Some("Marlo".into());
    local_flac.duration = Some(Duration::from_secs(284));

    let mut ytm_official = TrackInfo::new(TrackRef::YouTube("clubaurora1".into()), "Club Aurora");
    ytm_official.artist = Some("Marlo".into());
    ytm_official.album = Some("Spare Parts".into());
    ytm_official.duration = Some(Duration::from_secs(284));

    let mut ytm_cover = TrackInfo::new(TrackRef::YouTube("clubaurora2".into()), "Club Aurora");
    ytm_cover.artist = Some("Some Cover Singer".into());
    ytm_cover.duration = Some(Duration::from_secs(152));

    let mut sc_preview = TrackInfo::new(
        TrackRef::SoundCloud("https://soundcloud.com/marlo/club-aurora".into()),
        "Club Aurora",
    );
    sc_preview.artist = Some("octobersveryown".into());
    sc_preview.duration = Some(Duration::from_secs(30));

    let mut sc_remix = TrackInfo::new(
        TrackRef::SoundCloud("https://soundcloud.com/dj/club-aurora-remix".into()),
        "Club Aurora (Slowed)",
    );
    sc_remix.artist = Some("Marlo".into());
    sc_remix.duration = Some(Duration::from_secs(330));

    let ranked = merge_and_rank_best(
        "club aurora marlo",
        vec![local_flac.clone()],
        vec![ytm_official, ytm_cover],
        vec![sc_preview, sc_remix],
        10,
    );

    // Local FLAC beats duplicate YTM Marlo entry; SC 30s preview is dropped;
    // SC full remix and distinct-artist cover remain cleanly differentiated.
    assert_eq!(ranked[0].track_ref, local_flac.track_ref);
    assert!(ranked.iter().all(|t| !is_soundcloud_preview(t)));
    assert_eq!(ranked.len(), 3);
}

#[test]
fn parses_album_browse_ids_deduplicated() {
    let ids = parse_album_ids(YTM_ALBUMS_SEARCH).unwrap();
    assert_eq!(ids, vec!["MPREb_slowferry01", "MPREb_slowferry02"]);
}

#[test]
fn parses_ytm_album_tracklist_and_infers_artist() {
    let parsed = parse_album_json("MPREb_slowferry01", YTM_SLOW_FERRY).unwrap();
    assert_eq!(parsed.album.id, "ytm:MPREb_slowferry01");
    assert_eq!(parsed.album.title, "Slow Ferry");
    assert_eq!(parsed.album.artist.as_deref(), Some("Nightbus"));
    assert_eq!(
        parsed.album.cover.as_deref(),
        Some("https://lh3.googleusercontent.com/large")
    );
    assert!(!parsed.album.saved);

    assert_eq!(parsed.tracks.len(), 2);
    assert_eq!(
        parsed.tracks[0].track_ref,
        TrackRef::YouTube("backshore01".into())
    );
    assert_eq!(parsed.tracks[0].track_number, Some(1));
    assert_eq!(parsed.tracks[0].album.as_deref(), Some("Slow Ferry"));
    assert_eq!(parsed.tracks[0].artist.as_deref(), Some("Nightbus"));
    assert_eq!(parsed.tracks[0].duration, Some(Duration::from_secs(238)));
    assert_eq!(
        parsed.tracks[0].cover.as_deref(),
        Some("https://lh3.googleusercontent.com/large")
    );
    assert_eq!(parsed.tracks[1].track_number, Some(2));
    assert_eq!(parsed.tracks[1].title, "Lantern (At the End of a Pier)");
}

#[test]
fn parses_ytm_songs_tolerating_null_fields() {
    let tracks = parse_search_json(YTM_SONGS_SEARCH, SourceKind::YouTube).unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].track_ref, TrackRef::YouTube("lantern0002".into()));
    assert_eq!(tracks[0].title, "Lantern (At the End of a Pier)");
    assert_eq!(tracks[0].duration, None);
    assert_eq!(tracks[0].artist, None);
    assert_eq!(tracks[1].artist.as_deref(), Some("Nightbus"));
    assert_eq!(tracks[1].duration, Some(Duration::from_secs(238)));
}

const INNERTUBE_ARTISTS_FIXTURE: &str = r#"{
      "contents": [
        {
          "musicResponsiveListItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": "UCnightbus0000000000001g"}},
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
              {"url": "https://lh3.googleusercontent.com/art120", "width": 120, "height": 120}
            ]}}},
            "flexColumns": [
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Nightbus"}]}}},
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist • 21.4M monthly audience"}]}}}
            ]
          }
        },
        {
          "musicResponsiveListItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": "UCnicovaldi000000000001Q"}},
            "flexColumns": [
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Nico Valdi"}]}}},
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist • 11.5K subscribers"}]}}}
            ]
          }
        }
      ]
    }"#;

const INNERTUBE_ALBUM_BROWSE_FIXTURE: &str = r#"{
      "contents": {
        "twoColumnBrowseResultsRenderer": {
          "tabs": [{
            "tabRenderer": {
              "content": {
                "sectionListRenderer": {
                  "contents": [{
                    "musicResponsiveHeaderRenderer": {
                      "title": {"runs": [{"text": "Slow Ferry"}]},
                      "subtitle": {"runs": [{"text": "Album"}, {"text": " • "}, {"text": "2000"}]},
                      "straplineTextOne": {"runs": [{"text": "Nightbus", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCnightbus0000000000001g"}}}]},
                      "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                        {"url": "https://yt3.googleusercontent.com/wp60", "width": 60, "height": 60},
                        {"url": "https://yt3.googleusercontent.com/wp544", "width": 544, "height": 544}
                      ]}}}
                    }
                  }]
                }
              }
            }
          }],
          "secondaryContents": {
            "sectionListRenderer": {
              "contents": [{
                "musicShelfRenderer": {
                  "contents": [
                    {
                      "musicResponsiveListItemRenderer": {
                        "index": {"runs": [{"text": "1"}]},
                        "playlistItemData": {"videoId": "1gxZIL4zpIQ"},
                        "flexColumns": [
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Back to Shore (Short Version)"}]}}},
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": []}}},
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "32M plays"}]}}}
                        ],
                        "fixedColumns": [
                          {"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [{"text": "3:58"}]}}}
                        ]
                      }
                    },
                    {
                      "musicResponsiveListItemRenderer": {
                        "index": {"runs": [{"text": "2"}]},
                        "playlistItemData": {"videoId": "palewater01"},
                        "flexColumns": [
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Pale Water"}]}}},
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": []}}},
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "10M plays"}]}}}
                        ],
                        "fixedColumns": [
                          {"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [{"text": "3:10"}]}}}
                        ]
                      }
                    }
                  ]
                }
              }]
            }
          }
        }
      }
    }"#;

const INNERTUBE_ARTIST_PAGE_FIXTURE: &str = r#"{
      "header": {
        "musicImmersiveHeaderRenderer": {
          "title": {"runs": [{"text": "Nightbus"}]},
          "monthlyListenerCount": {"runs": [{"text": "21.4M monthly audience"}]},
          "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
            {"url": "https://lh3.googleusercontent.com/banner", "width": 2880, "height": 1200}
          ]}}}
        }
      },
      "contents": {
        "singleColumnBrowseResultsRenderer": {
          "tabs": [{
            "tabRenderer": {
              "content": {
                "sectionListRenderer": {
                  "contents": [
                    {
                      "musicShelfRenderer": {
                        "title": {"runs": [{"text": "Top songs"}]},
                        "bottomEndpoint": {"browseEndpoint": {"browseId": "VLOLAK5uy_top", "params": "ggMCCAI%3D"}},
                        "contents": [{
                          "musicResponsiveListItemRenderer": {
                            "playlistItemData": {"videoId": "lantern0001"},
                            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                              {"url": "https://yt3.googleusercontent.com/wp120", "width": 120, "height": 120}
                            ]}}},
                            "flexColumns": [
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Lantern (At the End of a Pier)"}]}}},
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Nightbus", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCnightbus0000000000001g"}}}]}}},
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "324M plays"}]}}},
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Slow Ferry", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_slowferry01"}}}]}}}
                            ]
                          }
                        }]
                      }
                    },
                    {
                      "musicCarouselShelfRenderer": {
                        "header": {
                          "musicCarouselShelfBasicHeaderRenderer": {
                            "title": {"runs": [{"text": "Albums"}]},
                            "moreContentButton": {"buttonRenderer": {"navigationEndpoint": {"browseEndpoint": {"browseId": "MPADUCnight", "params": "albums_p"}}}}
                          }
                        },
                        "contents": [{
                          "musicTwoRowItemRenderer": {
                            "title": {"runs": [{"text": "Volts"}]},
                            "subtitle": {"runs": [{"text": "2020"}]},
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_volts000001"}},
                            "thumbnailRenderer": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                              {"url": "https://yt3.googleusercontent.com/volts544", "width": 544, "height": 544}
                            ]}}}
                          }
                        }]
                      }
                    },
                    {
                      "musicCarouselShelfRenderer": {
                        "header": {
                          "musicCarouselShelfBasicHeaderRenderer": {
                            "title": {"runs": [{"text": "Singles & EPs"}]},
                            "moreContentButton": {"buttonRenderer": {"navigationEndpoint": {"browseEndpoint": {"browseId": "MPADUCnight", "params": "singles_p"}}}}
                          }
                        },
                        "contents": [{
                          "musicTwoRowItemRenderer": {
                            "title": {"runs": [{"text": "Origin"}]},
                            "subtitle": {"runs": [{"text": "Single • 2020"}]},
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_origin00001"}}
                          }
                        }]
                      }
                    }
                  ]
                }
              }
            }
          }]
        }
      }
    }"#;

#[test]
fn parses_innertube_artists_search() {
    let artists = parse_innertube_artists_json(INNERTUBE_ARTISTS_FIXTURE).unwrap();
    assert_eq!(artists.len(), 2);
    assert_eq!(artists[0].id, "ytm:UCnightbus0000000000001g");
    assert_eq!(artists[0].name, "Nightbus");
    assert_eq!(
        artists[0].subtitle.as_deref(),
        Some("21.4M monthly audience")
    );
    assert_eq!(
        artists[0].cover.as_deref(),
        Some("https://lh3.googleusercontent.com/art120")
    );
    assert_eq!(artists[1].name, "Nico Valdi");
    assert_eq!(artists[1].subtitle.as_deref(), Some("11.5K subscribers"));
}

#[test]
fn parses_innertube_album_browse_with_tracks_and_durations() {
    let parsed =
        parse_innertube_album_browse_json("MPREb_slowferry01", INNERTUBE_ALBUM_BROWSE_FIXTURE)
            .unwrap();
    assert_eq!(parsed.album.id, "ytm:MPREb_slowferry01");
    assert_eq!(parsed.album.title, "Slow Ferry");
    assert_eq!(parsed.album.artist.as_deref(), Some("Nightbus"));
    assert_eq!(parsed.album.year, Some(2000));
    assert_eq!(
        parsed.album.cover.as_deref(),
        Some("https://yt3.googleusercontent.com/wp544")
    );
    assert_eq!(parsed.tracks.len(), 2);
    assert_eq!(
        parsed.tracks[0].track_ref,
        TrackRef::YouTube("1gxZIL4zpIQ".into())
    );
    assert_eq!(parsed.tracks[0].title, "Back to Shore (Short Version)");
    assert_eq!(parsed.tracks[0].artist.as_deref(), Some("Nightbus"));
    assert_eq!(parsed.tracks[0].album.as_deref(), Some("Slow Ferry"));
    assert_eq!(parsed.tracks[0].track_number, Some(1));
    assert_eq!(parsed.tracks[0].duration, Some(Duration::from_secs(238)));
    assert_eq!(
        parsed.tracks[0].cover.as_deref(),
        Some("https://yt3.googleusercontent.com/wp544")
    );
    assert_eq!(parsed.tracks[1].track_number, Some(2));
    assert_eq!(parsed.tracks[1].duration, Some(Duration::from_secs(190)));
}

#[test]
fn parses_innertube_artist_page_with_shelves_and_more_refs() {
    let page =
        parse_innertube_artist_page_json("UCnightbus0000000000001g", INNERTUBE_ARTIST_PAGE_FIXTURE)
            .unwrap();
    assert_eq!(page.artist.id, "ytm:UCnightbus0000000000001g");
    assert_eq!(page.artist.name, "Nightbus");
    assert_eq!(
        page.artist.subtitle.as_deref(),
        Some("21.4M monthly audience")
    );
    assert_eq!(page.top_songs.len(), 1);
    assert_eq!(page.top_songs[0].title, "Lantern (At the End of a Pier)");
    assert_eq!(page.top_songs[0].artist.as_deref(), Some("Nightbus"));
    assert_eq!(page.top_songs[0].album.as_deref(), Some("Slow Ferry"));
    assert_eq!(
        page.more_songs,
        Some(ArtistMoreRef {
            browse_id: "VLOLAK5uy_top".into(),
            params: Some("ggMCCAI%3D".into()),
        })
    );
    assert_eq!(page.albums.len(), 1);
    assert_eq!(page.albums[0].id, "ytm:MPREb_volts000001");
    assert_eq!(page.albums[0].title, "Volts");
    assert_eq!(page.albums[0].artist.as_deref(), Some("Nightbus"));
    assert_eq!(page.albums[0].year, Some(2020));
    assert_eq!(
        page.more_albums,
        Some(ArtistMoreRef {
            browse_id: "MPADUCnight".into(),
            params: Some("albums_p".into()),
        })
    );
    assert_eq!(page.singles.len(), 1);
    assert_eq!(page.singles[0].title, "Origin");
    assert_eq!(page.singles[0].year, Some(2020));
    assert_eq!(
        page.more_singles,
        Some(ArtistMoreRef {
            browse_id: "MPADUCnight".into(),
            params: Some("singles_p".into()),
        })
    );
}

#[test]
fn a_missing_ytdlp_is_reported() {
    let binary = "definitely-nonexistent-ytdlp-bin".into();
    let catalog = Catalog::new(YtDlp {
        binary,
        ..YtDlp::default()
    });
    assert!(matches!(
        catalog.fetch_album_ytdlp("MPREb_slowferry01"),
        Err(crate::Error::NoYtDlp(_))
    ));
}

#[test]
fn a_failed_source_is_an_error_only_without_other_results() {
    let offline = || Err(crate::Error::Media("Failed to resolve host".into()));
    let track = TrackInfo::new(TrackRef::YouTube("aB3-xY_7zQ9".into()), "Song");
    let search = |ytm, soundcloud| combine_sources("song", Vec::new(), ytm, soundcloud, 10);

    assert!(search(offline(), offline()).is_err());
    assert!(search(offline(), Ok(Vec::new())).is_err());
    assert_eq!(search(Ok(Vec::new()), Ok(Vec::new())).unwrap(), []);
    assert_eq!(search(Ok(vec![track.clone()]), offline()).unwrap(), [track]);
}

#[test]
fn soundcloud_adds_only_what_is_missing() {
    let track = |track_ref, title: &str, secs| {
        let mut track = TrackInfo::new(track_ref, title);
        track.artist = Some("Nightbus".into());
        track.duration = Some(Duration::from_secs(secs));
        track
    };
    let sc = |id: &str| TrackRef::SoundCloud(format!("https://soundcloud.com/nightbus/{id}"));
    let found = [track(
        TrackRef::YouTube("lantern0001".into()),
        "Lantern",
        200,
    )];
    let remix = track(sc("remix"), "Lantern (Remix)", 240);
    let more = vec![
        track(sc("same"), "Lantern", 200),
        track(sc("preview"), "Lantern", 30),
        remix.clone(),
    ];
    assert_eq!(new_tracks("lantern", &found, more), [remix]);
}

#[test]
fn songs_come_with_their_plays() {
    let column = |text: &str| json!({"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": text}]}}});
    let read = |plays: &str| {
        let item = json!({"musicResponsiveListItemRenderer": {
            "playlistItemData": {"videoId": "clubaurora1"},
            "flexColumns": [column("Club Aurora"), column("Marlo"), column(plays)],
        }});
        parse_innertube_songs_json(&item.to_string()).unwrap()[0].online_plays
    };
    assert_eq!(read("1.2B plays"), Some(1_200_000_000));
    assert_eq!(read("55M plays"), Some(55_000_000));
    assert_eq!(read("31K plays"), Some(31_000));
    assert_eq!(read("20 plays"), Some(20));
    assert_eq!(read("1 play"), Some(1));
    assert_eq!(read("Many plays"), None);
    assert_eq!(read("Spare Parts"), None);
}

#[test]
fn songs_are_ordered_by_match_and_then_by_plays() {
    let song = |title: &str, artist: &str, plays| {
        let mut track = TrackInfo::new(TrackRef::YouTube(format!("{title}{artist}")), title);
        track.artist = Some(artist.into());
        track.online_plays = Some(plays);
        track
    };
    let ranked = |query: &str, songs| -> Vec<String> {
        let tracks = rank_by_plays(query, songs);
        tracks.into_iter().map(|track| track.title).collect()
    };
    let songs = vec![
        song("Slow Ferry", "Nightbus", 10),
        song("Harbour (feat. Nightbus)", "Marlo", 900),
        song("Lantern", "Nightbus, Marlo", 50),
        song("Unrelated", "Somebody", 5000),
    ];
    assert_eq!(
        ranked("nightbus", songs),
        [
            "Lantern",
            "Slow Ferry",
            "Harbour (feat. Nightbus)",
            "Unrelated"
        ]
    );

    let songs = vec![
        song("Lantern Street", "Somebody", 900),
        song("Lantern (Live)", "Marlo", 20),
        song("Lantern", "Nightbus", 50),
    ];
    assert_eq!(
        ranked("lantern", songs),
        ["Lantern", "Lantern (Live)", "Lantern Street"]
    );
}
