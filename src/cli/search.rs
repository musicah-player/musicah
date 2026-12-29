//! `musicah search`.

use std::process::ExitCode;

use crate::catalog::Catalog;
use crate::logging;
use crate::source::ytdlp::YtDlp;

use super::args::{SearchArgs, Target};
use super::output::{format_track, print_error, tracks_json};
use super::{load_config, prepare_tools};

pub(super) fn run_search(args: SearchArgs) -> ExitCode {
    let _ = logging::init();
    let config = load_config();
    let query = args.query.to_string_lossy().trim().to_owned();
    prepare_tools(&Target::Query(query.clone()), &config);

    let catalog = Catalog::new(YtDlp::default());
    let tracks = match catalog.search_songs(config.default_source, &query, args.limit) {
        Ok(tracks) => tracks,
        Err(err) => {
            print_error(&err);
            return ExitCode::FAILURE;
        }
    };
    if args.json {
        println!("{:#}", tracks_json(&tracks));
    } else {
        for track in &tracks {
            println!("{}", format_track(track));
            if let Some(link) = track.track_ref.link() {
                println!("  {link}");
            }
        }
    }
    if tracks.is_empty() {
        eprintln!("no results for \"{query}\"");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
