use std::path::PathBuf;
use std::time::Duration;

use super::fallback::{
    encode_query_component, parse_ytm_album_browse_ids, parse_ytm_album_json, parse_ytm_songs_json,
};
use super::innertube::{
    innertube_agent_config, parse_innertube_album_browse_json, parse_innertube_albums_json,
    parse_innertube_artist_page_json, parse_innertube_artists_json, parse_innertube_songs_json,
};
use super::ranking::{combine_sources, is_soundcloud_preview, merge_and_rank_best};
use super::*;
use crate::source::ytdlp::YtDlp;
use crate::types::{TrackInfo, TrackRef};

const YTM_ALBUMS_SEARCH: &str = r#"{
      "entries": [
        {"ie_key": "YoutubeTab", "id": "MPREb_tdKpHxZ4C9Z", "_type": "url", "url": "https://music.youtube.com/browse/MPREb_tdKpHxZ4C9Z"},
        {"ie_key": "YoutubeTab", "id": "MPREb_3KUPrTklLY3", "_type": "url", "url": "https://music.youtube.com/browse/MPREb_3KUPrTklLY3"},
        {"ie_key": "YoutubeTab", "id": "MPREb_tdKpHxZ4C9Z", "_type": "url", "url": "https://music.youtube.com/browse/MPREb_tdKpHxZ4C9Z"}
      ]
    }"#;

const YTM_WHITE_PONY: &str = r#"{
      "id": "OLAK5uy_mJs9B-4grTxcwTJx8vLF10SI5jkzqDrEg",
      "title": "Album - White Pony",
      "thumbnails": [
        {"url": "https://lh3.googleusercontent.com/small", "width": 120, "height": 120},
        {"url": "https://lh3.googleusercontent.com/large", "width": 544, "height": 544}
      ],
      "entries": [
        {"id": "vFvUnAi8aUM", "title": "Back to School (Mini Maggit)", "duration": 238, "channel": "Deftones"},
        {"id": "hzRltUL5M3k", "title": "Change (In the House of Flies)", "duration": 300, "channel": "Deftones"}
      ]
    }"#;

const YTM_SONGS_SEARCH: &str = r#"{
      "entries": [
        {"id": "amettZzvED8", "title": "Change (In the House of Flies)", "duration": null, "channel": null, "url": "https://music.youtube.com/watch?v=amettZzvED8"},
        {"id": "vFvUnAi8aUM", "title": "Back to School (Mini Maggit)", "duration": 238, "channel": "Deftones"},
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
                        "watchEndpoint": {"videoId": "gLPt1TGrBZ8"}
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
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Club Paradise"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                  {"text": "Drake", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCU6cE7pdJPc6DU2jSrKEsdQ"}}},
                  {"text": " • "},
                  {"text": "Care Package", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_LkpKRT588J5"}}},
                  {"text": " • "},
                  {"text": "4:44"}
                ]}}}
              ]
            }
          },
          {
            "musicResponsiveListItemRenderer": {
              "playlistItemData": {"videoId": "iJL7srT90d4"},
              "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Club Paradise"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                  {"text": "Fabienne Jana Smith", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC_other"}}},
                  {"text": " • "},
                  {"text": "Club Paradise", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_other"}}},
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
            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_tdKpHxZ4C9Z"}},
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
              {"url": "https://lh3.googleusercontent.com/a544", "width": 544, "height": 544}
            ]}}},
            "flexColumns": [
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "White Pony"}]}}},
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Album • Deftones • 2000"}]}}}
            ]
          }
        }
      ]
    }"#;

#[test]
fn innertube_agent_uses_the_shared_tls_settings() {
    let cfg = innertube_agent_config();
    assert_eq!(
        cfg.tls_config().provider(),
        crate::source::http::tls_config().provider()
    );
}

#[test]
fn encodes_query_components() {
    assert_eq!(
        encode_query_component("Deftones White Pony"),
        "Deftones+White+Pony"
    );
    assert_eq!(encode_query_component("A+B&C#1"), "A%2BB%26C%231");
    assert_eq!(encode_query_component("perché"), "perch%C3%A9");
}

#[test]
fn parses_innertube_songs_with_artist_album_and_duration() {
    let tracks = parse_innertube_songs_json(INNERTUBE_SONGS_FIXTURE).unwrap();
    assert_eq!(tracks.len(), 2);

    assert_eq!(tracks[0].track_ref, TrackRef::YouTube("gLPt1TGrBZ8".into()));
    assert_eq!(tracks[0].title, "Club Paradise");
    assert_eq!(tracks[0].artist.as_deref(), Some("Drake"));
    assert_eq!(tracks[0].album.as_deref(), Some("Care Package"));
    assert_eq!(tracks[0].duration, Some(Duration::from_secs(284)));
    assert_eq!(
        tracks[0].cover.as_deref(),
        Some("https://yt3.googleusercontent.com/med")
    );

    assert_eq!(tracks[1].artist.as_deref(), Some("Fabienne Jana Smith"));
    assert_eq!(tracks[1].duration, Some(Duration::from_secs(152)));
}

#[test]
fn parses_innertube_albums_with_year_and_artist() {
    let albums = parse_innertube_albums_json(INNERTUBE_ALBUMS_FIXTURE).unwrap();
    assert_eq!(albums.len(), 1);
    assert_eq!(albums[0].id, "ytm:MPREb_tdKpHxZ4C9Z");
    assert_eq!(albums[0].title, "White Pony");
    assert_eq!(albums[0].artist.as_deref(), Some("Deftones"));
    assert_eq!(albums[0].year, Some(2000));
    assert_eq!(
        albums[0].cover.as_deref(),
        Some("https://lh3.googleusercontent.com/a544")
    );
}

#[test]
fn best_search_ranks_lossless_local_above_ytm_and_filters_sc_previews() {
    let mut local_flac = TrackInfo::new(
        TrackRef::Local(PathBuf::from("/music/Drake - Club Paradise.flac")),
        "Club Paradise",
    );
    local_flac.artist = Some("Drake".into());
    local_flac.duration = Some(Duration::from_secs(284));

    let mut ytm_official = TrackInfo::new(TrackRef::YouTube("gLPt1TGrBZ8".into()), "Club Paradise");
    ytm_official.artist = Some("Drake".into());
    ytm_official.album = Some("Care Package".into());
    ytm_official.duration = Some(Duration::from_secs(284));

    let mut ytm_cover = TrackInfo::new(TrackRef::YouTube("iJL7srT90d4".into()), "Club Paradise");
    ytm_cover.artist = Some("Fabienne Jana Smith".into());
    ytm_cover.duration = Some(Duration::from_secs(152));

    let mut sc_preview = TrackInfo::new(
        TrackRef::SoundCloud("https://soundcloud.com/ovo/club-paradise".into()),
        "Club Paradise",
    );
    sc_preview.artist = Some("octobersveryown".into());
    sc_preview.duration = Some(Duration::from_secs(30));

    let mut sc_remix = TrackInfo::new(
        TrackRef::SoundCloud("https://soundcloud.com/dj/club-paradise-remix".into()),
        "Club Paradise (Slowed)",
    );
    sc_remix.artist = Some("Drake".into());
    sc_remix.duration = Some(Duration::from_secs(330));

    let ranked = merge_and_rank_best(
        "club paradise drake",
        vec![local_flac.clone()],
        vec![ytm_official, ytm_cover],
        vec![sc_preview, sc_remix],
        10,
    );

    // Local FLAC beats duplicate YTM Drake entry; SC 30s preview is dropped;
    // SC full remix and distinct-artist cover remain cleanly differentiated.
    assert_eq!(ranked[0].track_ref, local_flac.track_ref);
    assert!(ranked.iter().all(|t| !is_soundcloud_preview(t)));
    assert_eq!(ranked.len(), 3);
}

#[test]
fn parses_album_browse_ids_deduplicated() {
    let ids = parse_ytm_album_browse_ids(YTM_ALBUMS_SEARCH).unwrap();
    assert_eq!(ids, vec!["MPREb_tdKpHxZ4C9Z", "MPREb_3KUPrTklLY3"]);
}

#[test]
fn parses_ytm_album_tracklist_and_infers_artist() {
    let parsed = parse_ytm_album_json("MPREb_tdKpHxZ4C9Z", YTM_WHITE_PONY).unwrap();
    assert_eq!(parsed.album.id, "ytm:MPREb_tdKpHxZ4C9Z");
    assert_eq!(parsed.album.title, "White Pony");
    assert_eq!(parsed.album.artist.as_deref(), Some("Deftones"));
    assert_eq!(
        parsed.album.cover.as_deref(),
        Some("https://lh3.googleusercontent.com/large")
    );
    assert!(!parsed.album.saved);

    assert_eq!(parsed.tracks.len(), 2);
    assert_eq!(
        parsed.tracks[0].track_ref,
        TrackRef::YouTube("vFvUnAi8aUM".into())
    );
    assert_eq!(parsed.tracks[0].track_number, Some(1));
    assert_eq!(parsed.tracks[0].album.as_deref(), Some("White Pony"));
    assert_eq!(parsed.tracks[0].artist.as_deref(), Some("Deftones"));
    assert_eq!(parsed.tracks[0].duration, Some(Duration::from_secs(238)));
    assert_eq!(
        parsed.tracks[0].cover.as_deref(),
        Some("https://lh3.googleusercontent.com/large")
    );
    assert_eq!(parsed.tracks[1].track_number, Some(2));
    assert_eq!(parsed.tracks[1].title, "Change (In the House of Flies)");
}

#[test]
fn parses_ytm_songs_tolerating_null_fields() {
    let tracks = parse_ytm_songs_json(YTM_SONGS_SEARCH).unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].track_ref, TrackRef::YouTube("amettZzvED8".into()));
    assert_eq!(tracks[0].title, "Change (In the House of Flies)");
    assert_eq!(tracks[0].duration, None);
    assert_eq!(tracks[0].artist, None);
    assert_eq!(tracks[1].artist.as_deref(), Some("Deftones"));
    assert_eq!(tracks[1].duration, Some(Duration::from_secs(238)));
}

const INNERTUBE_ARTISTS_FIXTURE: &str = r#"{
      "contents": [
        {
          "musicResponsiveListItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": "UCXQtyZ6gWbOYR5B8Sc2sr3g"}},
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
              {"url": "https://lh3.googleusercontent.com/art120", "width": 120, "height": 120}
            ]}}},
            "flexColumns": [
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Deftones"}]}}},
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist • 21.4M monthly audience"}]}}}
            ]
          }
        },
        {
          "musicResponsiveListItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": "UCQ000ObzNWywz0qXk-WBn1Q"}},
            "flexColumns": [
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Chino Moreno"}]}}},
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
                      "title": {"runs": [{"text": "White Pony"}]},
                      "subtitle": {"runs": [{"text": "Album"}, {"text": " • "}, {"text": "2000"}]},
                      "straplineTextOne": {"runs": [{"text": "Deftones", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCXQtyZ6gWbOYR5B8Sc2sr3g"}}}]},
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
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Back to School (Mini Maggit)"}]}}},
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
                        "playlistItemData": {"videoId": "3O3ilFJLz94"},
                        "flexColumns": [
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Feiticeira"}]}}},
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
          "title": {"runs": [{"text": "Deftones"}]},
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
                            "playlistItemData": {"videoId": "hzRltUL5M3k"},
                            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                              {"url": "https://yt3.googleusercontent.com/wp120", "width": 120, "height": 120}
                            ]}}},
                            "flexColumns": [
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Change (In the House of Flies)"}]}}},
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Deftones", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCXQtyZ6gWbOYR5B8Sc2sr3g"}}}]}}},
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "324M plays"}]}}},
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "White Pony", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_tdKpHxZ4C9Z"}}}]}}}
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
                            "moreContentButton": {"buttonRenderer": {"navigationEndpoint": {"browseEndpoint": {"browseId": "MPADUCXQty", "params": "albums_p"}}}}
                          }
                        },
                        "contents": [{
                          "musicTwoRowItemRenderer": {
                            "title": {"runs": [{"text": "Ohms"}]},
                            "subtitle": {"runs": [{"text": "2020"}]},
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_OsY0osplAus"}},
                            "thumbnailRenderer": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                              {"url": "https://yt3.googleusercontent.com/ohms544", "width": 544, "height": 544}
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
                            "moreContentButton": {"buttonRenderer": {"navigationEndpoint": {"browseEndpoint": {"browseId": "MPADUCXQty", "params": "singles_p"}}}}
                          }
                        },
                        "contents": [{
                          "musicTwoRowItemRenderer": {
                            "title": {"runs": [{"text": "Genesis"}]},
                            "subtitle": {"runs": [{"text": "Single • 2020"}]},
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_Im5Lwf9Fina"}}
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
    assert_eq!(artists[0].id, "ytm:UCXQtyZ6gWbOYR5B8Sc2sr3g");
    assert_eq!(artists[0].name, "Deftones");
    assert_eq!(
        artists[0].subtitle.as_deref(),
        Some("21.4M monthly audience")
    );
    assert_eq!(
        artists[0].cover.as_deref(),
        Some("https://lh3.googleusercontent.com/art120")
    );
    assert_eq!(artists[1].name, "Chino Moreno");
    assert_eq!(artists[1].subtitle.as_deref(), Some("11.5K subscribers"));
}

#[test]
fn parses_innertube_album_browse_with_tracks_and_durations() {
    let parsed =
        parse_innertube_album_browse_json("MPREb_tdKpHxZ4C9Z", INNERTUBE_ALBUM_BROWSE_FIXTURE)
            .unwrap();
    assert_eq!(parsed.album.id, "ytm:MPREb_tdKpHxZ4C9Z");
    assert_eq!(parsed.album.title, "White Pony");
    assert_eq!(parsed.album.artist.as_deref(), Some("Deftones"));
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
    assert_eq!(parsed.tracks[0].title, "Back to School (Mini Maggit)");
    assert_eq!(parsed.tracks[0].artist.as_deref(), Some("Deftones"));
    assert_eq!(parsed.tracks[0].album.as_deref(), Some("White Pony"));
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
        parse_innertube_artist_page_json("UCXQtyZ6gWbOYR5B8Sc2sr3g", INNERTUBE_ARTIST_PAGE_FIXTURE)
            .unwrap();
    assert_eq!(page.artist.id, "ytm:UCXQtyZ6gWbOYR5B8Sc2sr3g");
    assert_eq!(page.artist.name, "Deftones");
    assert_eq!(
        page.artist.subtitle.as_deref(),
        Some("21.4M monthly audience")
    );
    assert_eq!(page.top_songs.len(), 1);
    assert_eq!(page.top_songs[0].title, "Change (In the House of Flies)");
    assert_eq!(page.top_songs[0].artist.as_deref(), Some("Deftones"));
    assert_eq!(page.top_songs[0].album.as_deref(), Some("White Pony"));
    assert_eq!(
        page.more_songs,
        Some(ArtistMoreRef {
            browse_id: "VLOLAK5uy_top".into(),
            params: Some("ggMCCAI%3D".into()),
        })
    );
    assert_eq!(page.albums.len(), 1);
    assert_eq!(page.albums[0].id, "ytm:MPREb_OsY0osplAus");
    assert_eq!(page.albums[0].title, "Ohms");
    assert_eq!(page.albums[0].artist.as_deref(), Some("Deftones"));
    assert_eq!(page.albums[0].year, Some(2020));
    assert_eq!(
        page.more_albums,
        Some(ArtistMoreRef {
            browse_id: "MPADUCXQty".into(),
            params: Some("albums_p".into()),
        })
    );
    assert_eq!(page.singles.len(), 1);
    assert_eq!(page.singles[0].title, "Genesis");
    assert_eq!(page.singles[0].year, Some(2020));
    assert_eq!(
        page.more_singles,
        Some(ArtistMoreRef {
            browse_id: "MPADUCXQty".into(),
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
        catalog.fetch_ytm_album_ytdlp("MPREb_tdKpHxZ4C9Z"),
        Err(crate::Error::NoYtDlp(_))
    ));
}

#[test]
fn a_failed_source_is_an_error_only_without_other_results() {
    let offline = || Err(crate::Error::Media("Failed to resolve host".into()));
    let track = TrackInfo::new(TrackRef::YouTube("dQw4w9WgXcQ".into()), "Song");
    let search = |ytm, soundcloud| combine_sources("song", Vec::new(), ytm, soundcloud, 10);

    assert!(search(offline(), offline()).is_err());
    assert!(search(offline(), Ok(Vec::new())).is_err());
    assert_eq!(search(Ok(Vec::new()), Ok(Vec::new())).unwrap(), []);
    assert_eq!(search(Ok(vec![track.clone()]), offline()).unwrap(), [track]);
}
