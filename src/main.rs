//! Entry point: see [`musicah::cli`].

use std::process::ExitCode;

fn main() -> ExitCode {
    musicah::cli::run()
}
