//! Thin binary entry point: all CLI behavior lives in `musicah::cli`.

use std::process::ExitCode;

fn main() -> ExitCode {
    musicah::cli::run()
}
