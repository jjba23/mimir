//! Mimir command line entry point.

use std::process::ExitCode;

fn main() -> ExitCode {
    match mimir::cli::run(std::env::args_os()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}
