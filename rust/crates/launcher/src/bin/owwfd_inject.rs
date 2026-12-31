//! Windows helper that `orpheus proton` runs inside the game's Wine session.

use std::process::ExitCode;

#[cfg(windows)]
fn main() -> ExitCode {
    match orpheus_launcher::inject_cli::parse_args(std::env::args_os().skip(1)) {
        Ok(command) => orpheus_launcher::inject_cli::run(command),
        Err(err) => {
            eprintln!("owwfd_inject: {err}");
            ExitCode::from(2)
        }
    }
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("owwfd_inject: build this helper with --target x86_64-pc-windows-gnu");
    ExitCode::FAILURE
}
