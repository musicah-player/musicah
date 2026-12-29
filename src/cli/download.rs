//! `musicah download`.

use std::path::Path;
use std::process::ExitCode;

use crate::download::download_track;
use crate::library::Library;
use crate::logging;
use crate::paths::{default_library_path, expand_tilde};
use crate::source::ytdlp::YtDlp;

use super::args::{DownloadArgs, Target, classify};
use super::output::{format_path, format_track, print_error};
use super::{first_result, load_config, prepare_tools};

pub(super) fn run_download(args: DownloadArgs) -> ExitCode {
    let _ = logging::init();
    let config = load_config();
    let dest_dir = match args.dir {
        Some(dir) => expand_tilde(&dir),
        None => config.music_dir.clone(),
    };

    let db_path = default_library_path();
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

    let (track_ref, known, label) = match target {
        Target::File(path) => {
            if !path.is_file() {
                eprintln!("error: no such file: {}", path.display());
                return ExitCode::FAILURE;
            }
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
            let label = track_ref.placeholder_title();
            (track_ref, None, label)
        }
        Target::Query(query) => {
            let found = match first_result(&config, &ytdlp, &query) {
                Ok(found) => found,
                Err(err) => {
                    print_error(&err);
                    return ExitCode::FAILURE;
                }
            };
            let label = format_track(&found);
            (found.track_ref.clone(), Some(found), label)
        }
    };

    if let Ok(Some(path)) = library.find_downloaded_path(&track_ref) {
        eprintln!("already downloaded");
        println!("{}", format_path(&path));
        return ExitCode::SUCCESS;
    }
    let stored = library.get_track(&track_ref).ok().flatten();
    let known = match (known, stored) {
        (Some(mut found), Some(stored)) => {
            if found.gain.track_lufs.is_none() {
                found.gain = stored.info.gain;
            }
            Some(found)
        }
        (found, stored) => found.or(stored.map(|track| track.info)),
    };

    eprintln!("downloading {label} …");
    let downloaded = download_track(&ytdlp, &track_ref, known.as_ref(), &dest_dir, None, true);
    let outcome = match downloaded {
        Ok(outcome) => outcome,
        Err(err) => {
            print_error(&err);
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = library.upsert_downloaded_track(&outcome.local_info, &outcome.origin) {
        eprintln!("warning: downloaded file but failed to register in library: {err}");
    }
    println!("{}", format_path(&outcome.path));
    ExitCode::SUCCESS
}
