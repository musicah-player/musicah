//! `musicah download`.

use std::path::Path;
use std::process::ExitCode;

use crate::catalog::Catalog;
use crate::config::default_data_dir;
use crate::download;
use crate::library::Library;
use crate::source::ytdlp::YtDlp;

use super::args::{DownloadArgs, Target, classify};
use super::output::{format_track, print_error};
use super::{expand_cli_tilde, load_config, prepare_tools};

pub(super) fn run_download(args: DownloadArgs) -> ExitCode {
    let config = load_config();
    let dest_dir = match args.dir {
        Some(dir) => expand_cli_tilde(&dir),
        None => config.music_dir.clone(),
    };

    let db_path = default_data_dir().join("library.db");
    let library = match Library::open(&db_path) {
        Ok(lib) => lib,
        Err(err) => {
            eprintln!("error: cannot open library {}: {err}", db_path.display());
            return ExitCode::FAILURE;
        }
    };

    let ytdlp = YtDlp::for_download();
    let target = classify(&args.target, Path::is_file);
    prepare_tools(&target, &config);

    let outcome = match target {
        Target::File(path) => {
            eprintln!("already a local file: {}", path.display());
            return ExitCode::SUCCESS;
        }
        Target::Url(_) => {
            eprintln!(
                "error: only YouTube / YouTube Music and SoundCloud tracks can be downloaded"
            );
            return ExitCode::FAILURE;
        }
        Target::Online(track_ref) => {
            if let Ok(Some(existing_path)) = library.find_downloaded_path(&track_ref) {
                eprintln!("already downloaded: {}", existing_path.display());
                println!("{}", existing_path.display());
                return ExitCode::SUCCESS;
            }
            let existing = library
                .get_track(&track_ref)
                .ok()
                .flatten()
                .map(|tr| tr.info);
            eprintln!("downloading {} …", track_ref.placeholder_title());
            download::download_online_ref(
                &ytdlp,
                &track_ref,
                existing.as_ref(),
                &dest_dir,
                None,
                true,
            )
        }
        Target::Query(query) => {
            eprintln!("searching {:?} for \"{query}\" …", config.default_source);
            let catalog = Catalog::default();
            let results = match catalog.search_songs(config.default_source, &query, 1) {
                Ok(r) => r,
                Err(err) => {
                    print_error(&err);
                    return ExitCode::FAILURE;
                }
            };
            let Some(mut first) = results.into_iter().next() else {
                eprintln!("error: no results for \"{query}\"");
                return ExitCode::FAILURE;
            };
            eprintln!("found: {}", format_track(&first));
            if let Ok(Some(existing_path)) = library.find_downloaded_path(&first.track_ref) {
                eprintln!("already downloaded: {}", existing_path.display());
                println!("{}", existing_path.display());
                return ExitCode::SUCCESS;
            }
            if first.gain.track_lufs.is_none()
                && let Ok(Some(stored)) = library.get_track(&first.track_ref)
            {
                first.gain = stored.info.gain;
            }
            eprintln!("downloading {} …", format_track(&first));
            download::download_track(&ytdlp, &first, &dest_dir, None, true)
        }
    };

    let outcome = match outcome {
        Ok(o) => o,
        Err(err) => {
            print_error(&err);
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = library.upsert_downloaded_track(&outcome.local_info, &outcome.origin) {
        eprintln!("warning: downloaded file but failed to register in library: {err}");
    }
    println!("{}", outcome.path.display());
    ExitCode::SUCCESS
}
