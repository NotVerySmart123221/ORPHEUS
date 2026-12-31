//! Command line of `owwfd_inject.exe`, the helper that `orpheus proton` runs
//! inside the game's Wine session.
//!
//! Injection only touches a process whose PID, creation time and image path all
//! match a previous `--list` entry, so a reused PID is never patched.

use std::{ffi::OsString, path::PathBuf};

const DEFAULT_TIMEOUT_MS: u32 = 10_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InjectCommand {
    List {
        exe_name: String,
        game_exe: Option<PathBuf>,
    },
    Inject {
        dll: PathBuf,
        win_pid: u32,
        creation_time: u64,
        game_exe: PathBuf,
        timeout_ms: u32,
    },
}

/// Parse the arguments after the program name.
pub fn parse_args(mut args: impl Iterator<Item = OsString>) -> Result<InjectCommand, String> {
    let mut list = false;
    let mut exe_name = "Overwatch.exe".to_owned();
    let mut game_exe = None;
    let mut dll = None;
    let mut win_pid = None;
    let mut creation_time = None;
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;

    while let Some(arg) = args.next() {
        let flag = arg.to_string_lossy().into_owned();
        if flag == "--list" {
            list = true;
            continue;
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--exe-name" => exe_name = value.to_string_lossy().into_owned(),
            "--game-exe" => game_exe = Some(PathBuf::from(value)),
            "--dll" => dll = Some(PathBuf::from(value)),
            "--win-pid" => win_pid = Some(positive_u32(&flag, &value)?),
            "--creation-time" => {
                let text = value.to_string_lossy();
                let parsed: u64 = text
                    .parse()
                    .map_err(|_| format!("invalid value for {flag}: {text:?}"))?;
                creation_time = Some(parsed);
            }
            "--timeout-ms" => timeout_ms = positive_u32(&flag, &value)?,
            _ => return Err(format!("unknown option {flag}")),
        }
    }

    if list {
        return Ok(InjectCommand::List { exe_name, game_exe });
    }
    match (dll, win_pid, creation_time, game_exe) {
        (Some(dll), Some(win_pid), Some(creation_time), Some(game_exe)) => {
            Ok(InjectCommand::Inject {
                dll,
                win_pid,
                creation_time,
                game_exe,
                timeout_ms,
            })
        }
        _ => Err(
            "injection requires --dll, --win-pid, --creation-time and --game-exe (run --list first)"
                .to_owned(),
        ),
    }
}

/// `u32::MAX` is refused because Win32 reads it as an infinite wait.
fn positive_u32(flag: &str, value: &OsString) -> Result<u32, String> {
    let text = value.to_string_lossy();
    text.parse::<u32>()
        .ok()
        .filter(|n| (1..u32::MAX).contains(n))
        .ok_or_else(|| format!("invalid value for {flag}: {text:?}"))
}

#[cfg(windows)]
pub use windows_impl::run;

#[cfg(windows)]
mod windows_impl {
    use std::{
        io,
        path::{Path, PathBuf},
        process::ExitCode,
        time::Duration,
    };

    use super::InjectCommand;
    use crate::win_inject::{self, InjectError};

    /// Run a parsed command. Exit codes: 0 done, 1 failed, 3 outcome unknown.
    pub fn run(command: InjectCommand) -> ExitCode {
        match command {
            InjectCommand::List { exe_name, game_exe } => list(&exe_name, game_exe.as_deref()),
            InjectCommand::Inject {
                dll,
                win_pid,
                creation_time,
                game_exe,
                timeout_ms,
            } => match inject(&dll, win_pid, creation_time, &game_exe, timeout_ms) {
                Ok((dll, base)) => {
                    println!(
                        "Loaded {} into win_pid={win_pid} at base={base:#x} (target process alive at check; verify relay readiness in game/logs).",
                        dll.display()
                    );
                    ExitCode::SUCCESS
                }
                Err(InjectError::Failed(err)) => {
                    eprintln!("Injection failed: {err}");
                    ExitCode::FAILURE
                }
                Err(InjectError::Unknown(err)) => {
                    eprintln!("Injection outcome unknown: {err}");
                    ExitCode::from(3)
                }
            },
        }
    }

    fn list(exe_name: &str, game_exe: Option<&Path>) -> ExitCode {
        let processes = match win_inject::snapshot_processes() {
            Ok(processes) => processes,
            Err(err) => {
                eprintln!("Enumeration failed: {err}");
                return ExitCode::FAILURE;
            }
        };
        let mut found = false;
        let mut unreadable = false;
        for (pid, name) in processes {
            if !name.eq_ignore_ascii_case(exe_name) {
                continue;
            }
            match identify(pid) {
                Ok((_, path)) if game_exe.is_some_and(|wanted| !same_path(&path, wanted)) => {}
                Ok((creation_time, path)) => {
                    found = true;
                    println!(
                        "win_pid={pid}\tcreation_time={creation_time}\tpath={}",
                        path.display()
                    );
                }
                Err(err) => {
                    unreadable = true;
                    eprintln!("warning: win_pid={pid} unreadable ({err})");
                }
            }
        }
        if !found {
            eprintln!("No matching {exe_name} processes found.");
        }
        if found && !unreadable {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }

    fn identify(pid: u32) -> io::Result<(u64, PathBuf)> {
        let process = win_inject::open_for_injection(pid)?;
        Ok((process.creation_time()?, process.image_path()?))
    }

    fn inject(
        dll: &Path,
        pid: u32,
        creation_time: u64,
        game_exe: &Path,
        timeout_ms: u32,
    ) -> Result<(PathBuf, usize), InjectError> {
        let dll = std::path::absolute(dll)?;
        if !dll.is_file() {
            return Err(io::Error::other(format!("relay DLL not found: {}", dll.display())).into());
        }
        // The open handle keeps Windows from reusing the PID until we are done.
        let process = win_inject::open_for_injection(pid)?;
        let actual_time = process.creation_time()?;
        if actual_time != creation_time {
            return Err(io::Error::other(format!(
                "PID {pid} creation time {actual_time} does not match expected {creation_time}; refusing to touch a replacement process"
            ))
            .into());
        }
        let image = process.image_path()?;
        if !same_path(&image, game_exe) {
            return Err(io::Error::other(format!(
                "PID {pid} image path {} does not match expected {}",
                image.display(),
                game_exe.display()
            ))
            .into());
        }
        process.require_alive()?;
        let load_library = win_inject::resolve_remote_load_library(pid, Duration::from_secs(2))?;
        let base = win_inject::inject_dll(&process, pid, &dll, load_library, timeout_ms)?;
        process.require_alive()?;
        Ok((dll, base))
    }

    /// Lexical comparison: `--game-exe` is the path `--list` printed.
    fn same_path(a: &Path, b: &Path) -> bool {
        let normalize = |path: &Path| {
            std::path::absolute(path)
                .unwrap_or_else(|_| path.to_path_buf())
                .to_string_lossy()
                .to_lowercase()
        };
        normalize(a) == normalize(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<InjectCommand, String> {
        parse_args(args.iter().map(OsString::from))
    }

    #[test]
    fn accepts_the_arguments_orpheus_proton_sends() {
        assert_eq!(
            parse(&["--exe-name", "Game.exe", "--timeout-ms", "500", "--list"]),
            Ok(InjectCommand::List {
                exe_name: "Game.exe".into(),
                game_exe: None,
            })
        );
        assert_eq!(
            parse(&[
                "--exe-name",
                "Overwatch.exe",
                "--timeout-ms",
                "30000",
                "--dll",
                r"Z:\relay.dll",
                "--win-pid",
                "316",
                "--creation-time",
                "134398083798092920",
                "--game-exe",
                r"Z:\Overwatch.exe",
            ]),
            Ok(InjectCommand::Inject {
                dll: r"Z:\relay.dll".into(),
                win_pid: 316,
                creation_time: 134_398_083_798_092_920,
                game_exe: r"Z:\Overwatch.exe".into(),
                timeout_ms: 30_000,
            })
        );
    }

    #[test]
    fn refuses_incomplete_identity_and_bad_values() {
        assert!(parse(&["--dll", "relay.dll", "--win-pid", "316"]).is_err());
        assert!(parse(&["--list", "--win-pid", "0"]).is_err());
        assert!(parse(&["--list", "--timeout-ms", "4294967295"]).is_err());
        assert!(parse(&["--list", "--exe-name"]).is_err());
        assert!(parse(&["--unknown", "1"]).is_err());
    }
}
