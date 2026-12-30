//! `musicah --update`: installs the latest version of musicah.

use std::process::ExitCode;

use crate::i18n;
use crate::paths::default_tools_dir;
use crate::tools::{self, OwnUpdate};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

pub(super) fn run() -> ExitCode {
    let t = i18n::text(super::load_config().language);
    match tools::update_own(REPOSITORY, VERSION, default_tools_dir()) {
        Ok(OwnUpdate::Done(version)) => println!("{} {version}", t.update_done),
        Ok(OwnUpdate::Current) => println!("{} {VERSION}", t.update_current),
        Ok(OwnUpdate::NotOurs) => {
            eprintln!("{}", t.update_not_ours);
            return ExitCode::FAILURE;
        }
        Err(err) => {
            eprintln!("{}: {err}", t.update_failed);
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
