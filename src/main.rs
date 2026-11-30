//! work-atlas command line entry point.

use std::process::ExitCode;

fn main() -> ExitCode {
    match work_atlas::cli::run(std::env::args_os()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}
