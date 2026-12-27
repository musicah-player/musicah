//! Live smoke test for InnerTube fast search (songs + albums) and unified
//! multi-source best-quality search (`Catalog::search_best`).

use std::time::Instant;

use musicah::catalog::Catalog;
use musicah::config::DefaultSearchSource;
use musicah::types::SourceKind;

fn main() {
    let query = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .join(" ");
    let query = if query.is_empty() {
        "club paradise drake".to_string()
    } else {
        query
    };

    let catalog = Catalog::default();

    let t0 = Instant::now();
    let ytm = catalog
        .search_songs(DefaultSearchSource::YouTubeMusic, &query, 8)
        .expect("YTM search failed");
    println!(
        "=== YTM songs ({} results in {:.2}s) ===",
        ytm.len(),
        t0.elapsed().as_secs_f32()
    );
    for (i, t) in ytm.iter().take(6).enumerate() {
        println!(
            "  {}. {} — {} · {} [{:?}] cover={}",
            i + 1,
            t.title,
            t.artist.as_deref().unwrap_or("?"),
            t.album.as_deref().unwrap_or("?"),
            t.duration,
            t.cover.is_some()
        );
    }

    let t1 = Instant::now();
    let albums = catalog
        .search_ytm_albums_fast(&query, 5)
        .expect("YTM fast album search failed");
    println!(
        "\n=== YTM albums fast ({} results in {:.2}s) ===",
        albums.len(),
        t1.elapsed().as_secs_f32()
    );
    for (i, a) in albums.iter().enumerate() {
        println!(
            "  {}. {} — {} ({:?}) [{}]",
            i + 1,
            a.title,
            a.artist.as_deref().unwrap_or("?"),
            a.year,
            a.id
        );
    }

    let t2 = Instant::now();
    let best = catalog
        .search_best(&query, &[], 10)
        .expect("Best search failed");
    println!(
        "\n=== Best multi-source ({} results in {:.2}s) ===",
        best.len(),
        t2.elapsed().as_secs_f32()
    );
    for (i, t) in best.iter().enumerate() {
        let tag = match t.track_ref.kind() {
            SourceKind::Local => "LOC",
            SourceKind::YouTube => "YTM",
            SourceKind::SoundCloud => "SC",
            SourceKind::Http => "HTTP",
        };
        println!(
            "  {}. [{}] {} — {} · {} [{:?}]",
            i + 1,
            tag,
            t.title,
            t.artist.as_deref().unwrap_or("?"),
            t.album.as_deref().unwrap_or("?"),
            t.duration,
        );
    }
}
