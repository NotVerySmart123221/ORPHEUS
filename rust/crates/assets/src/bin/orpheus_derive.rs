//! CLI entrypoint for deriving Overwatch 1.74.0.0.104319 runtime files in pure Rust:
//!
//! ```text
//! orpheus_derive <overwatch-install> <output-dir> [--only client,resource_keys,status_scripts]
//! ```

#![forbid(unsafe_code)]

use std::{env, path::PathBuf, process::ExitCode};

use orpheus_assets::{Install, build, build_selected, client, locate_client_program, write_output};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("orpheus_derive: {message}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let Some(install) = args.next().map(PathBuf::from) else {
        return Err("usage: orpheus_derive <install> <output-dir> [--only name1,name2,...]".into());
    };
    let Some(output) = args.next().map(PathBuf::from) else {
        return Err("usage: orpheus_derive <install> <output-dir> [--only name1,name2,...]".into());
    };
    let mut only: Option<Vec<String>> = None;
    while let Some(arg) = args.next() {
        if arg == "--only" {
            let value = args
                .next()
                .ok_or_else(|| "--only requires a comma-separated derivation list".to_owned())?;
            only = Some(
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
            );
        } else {
            return Err(format!("unexpected argument: {arg}"));
        }
    }

    if let Some(ref names) = only {
        if names.len() == 1 && names[0] == "client" {
            let program = locate_client_program(&install);
            let outputs =
                client::derive_from_program(&program).map_err(|error| error.to_string())?;
            for item in &outputs {
                write_output(&output, item).map_err(|error| error.to_string())?;
            }
            return Ok(());
        }
    }

    let opened = Install::open_any_locale(&install).map_err(|error| error.to_string())?;
    match only {
        Some(ref names) => {
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            build_selected(&opened, &output, &refs).map_err(|error| error.to_string())?;
        }
        None => {
            build(&opened, &output).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}
