//! Live smoke test for InnerTube artist search, artist page + lazy shelf
//! expansion, and fast InnerTube album browse.

use std::time::Instant;

use musicah::catalog::Catalog;

fn main() {
    let query = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .join(" ");
    let query = if query.is_empty() {
        "Deftones".to_string()
    } else {
        query
    };

    let catalog = Catalog::default();

    let t0 = Instant::now();
    let artists = catalog
        .search_ytm_artists(&query, 5)
        .expect("artist search failed");
    println!(
        "=== Artist search {:?}: {} results in {:.2}s ===",
        query,
        artists.len(),
        t0.elapsed().as_secs_f32()
    );
    for (i, a) in artists.iter().enumerate() {
        println!(
            "  {}. {} [{}] ({}) cover={}",
            i + 1,
            a.name,
            a.id,
            a.subtitle.as_deref().unwrap_or("-"),
            a.cover.is_some()
        );
    }

    if let Some(first) = artists.first() {
        let t1 = Instant::now();
        let page = catalog
            .fetch_ytm_artist(&first.id)
            .expect("artist browse failed");
        println!(
            "\n=== Artist page {:?} in {:.2}s ===",
            page.artist.name,
            t1.elapsed().as_secs_f32()
        );
        println!(
            "  top_songs={} (more={}), albums={} (more={}), singles={} (more={})",
            page.top_songs.len(),
            page.more_songs.is_some(),
            page.albums.len(),
            page.more_albums.is_some(),
            page.singles.len(),
            page.more_singles.is_some(),
        );
        for (i, s) in page.top_songs.iter().take(3).enumerate() {
            println!(
                "    song {}: {} — {} · {:?} [{:?}]",
                i + 1,
                s.title,
                s.artist.as_deref().unwrap_or("?"),
                s.album,
                s.duration
            );
        }

        if let Some(more) = &page.more_songs {
            let t2 = Instant::now();
            let all_songs = catalog
                .fetch_ytm_artist_more_songs(more, Some(&page.artist.name))
                .expect("more songs failed");
            println!(
                "  more_songs -> {} songs in {:.2}s (first dur={:?})",
                all_songs.len(),
                t2.elapsed().as_secs_f32(),
                all_songs.first().and_then(|s| s.duration)
            );
        }

        if let Some(more) = &page.more_albums {
            let t3 = Instant::now();
            let all_albums = catalog
                .fetch_ytm_artist_more_albums(more, Some(&page.artist.name))
                .expect("more albums failed");
            println!(
                "  more_albums -> {} albums in {:.2}s",
                all_albums.len(),
                t3.elapsed().as_secs_f32()
            );
        }

        if let Some(first_album) = page.albums.first() {
            let t4 = Instant::now();
            let full = catalog
                .fetch_ytm_album(&first_album.id)
                .expect("fast album browse failed");
            println!(
                "\n=== Fast album browse {:?} in {:.2}s: {} tracks (year={:?}, cover={}) ===",
                full.album.title,
                t4.elapsed().as_secs_f32(),
                full.tracks.len(),
                full.album.year,
                full.album.cover.is_some()
            );
            for tr in full.tracks.iter().take(3) {
                println!(
                    "    {:>2}. {} — {} [{:?}]",
                    tr.track_number.unwrap_or(0),
                    tr.title,
                    tr.artist.as_deref().unwrap_or("?"),
                    tr.duration
                );
            }
        }
    }

    // Extra check requested by opus_orch: "&" artist name and standard/deluxe album lookup.
    let sg = catalog
        .search_ytm_artists("Simon & Garfunkel", 5)
        .expect("Simon & Garfunkel search failed");
    println!(
        "\n=== '&' artist check: {} results, top={:?} ===",
        sg.len(),
        sg.first().map(|a| (&a.name, &a.id))
    );

    let wp = catalog
        .search_ytm_albums_fast("White Pony Deftones", 6)
        .expect("White Pony search failed");
    println!("=== Deluxe album check: {} results ===", wp.len());
    for a in wp.iter().take(4) {
        println!(
            "  - {} — {} ({:?}) [{}]",
            a.title,
            a.artist.as_deref().unwrap_or("?"),
            a.year,
            a.id
        );
    }
}
