use std::{env, ffi::OsString, io, net::Ipv4Addr, path::PathBuf, process::ExitCode};

use orpheus::{
    accounts::import_python_profiles,
    runtime::check_practice_runtime,
    server::{Server, ServerConfig, bind_host},
};

const USAGE: &str = "Usage: orpheus_server [--data-dir <directory>] [--runtime <directory>] [--game <ow1-dir-or-exe>] [--locale <tag>]
       [--account <name>] [--second-account <name>] [--host <ipv4>] [--lobby-port <port>] [--game-port <port>]
       [--stall-port <port>] [--rpc-port <port>] [--second-rpc-port <port>]
       [--debug-port <port>] [--debug-control]
       [--junkenstein-validation <local-json>] [--ai-script <lua-file>] [--mod-script <lua-file>]
       orpheus_server --check-runtime [--runtime <directory>] [--game <ow1-dir-or-exe>] [--locale <tag>]
       orpheus_server --check-runtime-graphs [--runtime <directory>] [--game <ow1-dir-or-exe>] [--locale <tag>]
       orpheus_server --import-python-profiles <profiles> --data-dir <directory>

The native 1.74 server defaults to 127.0.0.1. Use --host to bind a specific
private or loopback IPv4 address assigned to this machine. Game referrals use
the bound game endpoint. The inspector remains loopback-only. Pass --game <ow1-dir>
(or set ORPHEUS_GAME_DIR) to automatically derive and cache the 104319 runtime
pack in pure Rust (validated via ORPHEUS_DERIVATIONS_KEY), or pass --runtime /
ORPHEUS_RUNTIME_DIR to use an existing runtime directory directly.
--check-runtime lists missing inputs without starting listeners. --second-account
enables a second relay RPC login on the same lobby (port 21120 by default). Import
profiles with the destination server stopped. The import keeps existing Rust saves
in that directory. --debug-port enables the read-only inspector in a binary built
with --features inspector (disabled by default). --debug-control enables opt-in
local room pause/resume/step POST commands (requires --features inspector and
--debug-port; disabled by default). --junkenstein-validation loads explicit local
Normal Cassidy acceptance settings. --ai-script overrides StateScript patrol
decisions with local Lua and enables the 'reload' command (requires --features
lua-debug). --mod-script loads a sandboxed Lua 5.4 Workshop mod and enables the
'reload' command (requires --features lua-mods).
Press Enter in the terminal to stop.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("orpheus_server: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let mut check_runtime = false;
    let mut check_graphs = false;
    let mut import_profiles = None;
    let mut explicit_game: Option<PathBuf> = None;
    let mut preferred_locale: Option<String> = None;
    let mut config = ServerConfig::new(
        env::var_os("ORPHEUS_RUNTIME_DIR").map_or_else(PathBuf::new, PathBuf::from),
        PathBuf::new(),
    );
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{USAGE}");
            return Ok(());
        }
        if arg == "--check-runtime" || arg == "--check-runtime-graphs" {
            check_runtime = true;
            check_graphs |= arg == "--check-runtime-graphs";
            continue;
        }
        if arg == "--debug-control" {
            config.debug_control = true;
            continue;
        }
        let value = args
            .next()
            .ok_or_else(|| usage_error("missing option value"))?;
        match arg.to_str() {
            Some("--runtime") => config.runtime = PathBuf::from(value),
            Some("--game") => explicit_game = Some(PathBuf::from(value)),
            Some("--locale") => {
                let loc = value
                    .into_string()
                    .map_err(|_| usage_error("invalid locale"))?;
                if !loc.is_empty() && !loc.eq_ignore_ascii_case("auto") {
                    preferred_locale = Some(loc);
                }
            }
            Some("--data-dir") => config.data = PathBuf::from(value),
            Some("--import-python-profiles") => import_profiles = Some(PathBuf::from(value)),
            Some("--host") => config.host = host(value)?,
            Some("--account") => {
                config.account = Some(
                    value
                        .into_string()
                        .map_err(|_| usage_error("invalid account name"))?,
                );
            }
            Some("--second-account") => {
                config.second_account = Some(
                    value
                        .into_string()
                        .map_err(|_| usage_error("invalid second account name"))?,
                );
            }
            Some("--lobby-port") => config.lobby_port = port(value)?,
            Some("--game-port") => config.game_port = port(value)?,
            Some("--stall-port") => config.stall_port = port(value)?,
            Some("--rpc-port") => config.rpc_port = port(value)?,
            Some("--second-rpc-port") => config.second_rpc_port = port(value)?,
            Some("--debug-port") => config.debug_port = Some(port(value)?),
            Some("--junkenstein-validation") => {
                config.junkenstein_validation = Some(PathBuf::from(value));
            }
            Some("--ai-script") => {
                if !cfg!(feature = "lua-debug") {
                    return Err(usage_error(
                        "--ai-script requires a build with --features lua-debug",
                    ));
                }
                config.ai_script = Some(PathBuf::from(value));
            }
            Some("--workshop-script") => {
                config.workshop_script = Some(PathBuf::from(value));
            }
            Some("--mod-script") => {
                if !cfg!(feature = "lua-mods") {
                    return Err(usage_error(
                        "--mod-script requires a build with --features lua-mods",
                    ));
                }
                let path = PathBuf::from(value);
                if config.mod_script.is_none() {
                    config.mod_script = Some(path.clone());
                }
                config.mod_scripts.push(path);
            }
            _ => return Err(usage_error("unknown option")),
        }
    }
    if let Some(source) = import_profiles {
        if check_runtime || config.data.as_os_str().is_empty() {
            return Err(usage_error(
                "profile import requires --data-dir and cannot check a runtime",
            ));
        }
        let (imported, skipped) = import_python_profiles(&source, &config.data)?;
        println!("Imported {imported} profiles. Kept {skipped} existing Rust profiles.");
        return Ok(());
    }
    if !check_runtime && config.debug_port.is_some() && !cfg!(feature = "inspector") {
        return Err(usage_error(
            "--debug-port requires a build with --features inspector",
        ));
    }
    if !check_runtime && config.debug_control && !cfg!(feature = "inspector") {
        return Err(usage_error(
            "--debug-control requires a build with --features inspector",
        ));
    }
    if !check_runtime && config.debug_control && config.debug_port.is_none() {
        return Err(usage_error("--debug-control requires --debug-port"));
    }

    let auto_derived = resolve_or_derive_runtime(
        &mut config.runtime,
        explicit_game.as_deref(),
        preferred_locale.as_deref(),
    )?;
    if config.runtime.as_os_str().is_empty() {
        return Err(usage_error(
            "use --runtime, --game <Overwatch-1.74-dir>, or set ORPHEUS_RUNTIME_DIR",
        ));
    }
    if check_runtime {
        check_practice_runtime(&config.runtime)?;
        if check_graphs {
            orpheus::script_graph::GraphStore::load(
                config.runtime.join("data/game_graphs_174.json.gz"),
            )?;
            println!("StateScript graph loader accepted the runtime bundle.");
        }
        println!("Runtime file presence and signing input length checks passed.");
        return Ok(());
    }
    if config.data.as_os_str().is_empty() {
        if auto_derived {
            if let Some(default_state) = orpheus_assets::cache::default_state_dir() {
                config.data = default_state;
            }
        }
        if config.data.as_os_str().is_empty() {
            return Err(usage_error(
                "--data-dir is required when starting the server",
            ));
        }
    }
    let ai_script_configured = config.ai_script.is_some();
    let mod_script_configured = config.mod_script.is_some();
    let debug_control_enabled = config.debug_control;
    let mut server = Server::start(config)?;
    println!(
        "ORPHEUS native lobby {} · game {} · Battle.net {} / {}",
        server.lobby_addr(),
        server.game_addr(),
        server.stall_addr(),
        server.rpc_addr(),
    );
    if let Some(address) = server.second_rpc_addr() {
        println!("Second local account relay RPC {address}");
    }
    if let Some(address) = server.debug_addr() {
        if debug_control_enabled {
            println!("Local room-control inspector http://{address}/");
        } else {
            println!("Read-only inspector http://{address}/");
        }
    }
    if ai_script_configured {
        let status = server.ai_policy_status()?;
        println!(
            "AI policy gen {} (abi v{}, sha256 {}).",
            status.generation, status.abi_version, status.digest
        );
    }
    #[cfg(feature = "lua-mods")]
    if let Some(status) = server.mod_status() {
        println!(
            "Lua Mod '{}' v{} by {} (abi v{}, gen {}, sha256 {}).",
            status.name,
            status.version,
            status.author,
            status.abi_version,
            status.generation,
            status.digest
        );
    }
    if ai_script_configured || mod_script_configured {
        println!("Type 'reload' + Enter to reload Lua scripts, or press Enter to stop.");
        loop {
            let mut line = String::new();
            if io::stdin().read_line(&mut line)? == 0 || line.trim().is_empty() {
                break;
            }
            if line.trim() == "reload" {
                if ai_script_configured {
                    match server.reload_ai_script() {
                        Ok(report) => println!(
                            "AI policy gen {} (abi v{}, sha256 {}, active rooms {}, changed {}).",
                            report.generation,
                            report.abi_version,
                            report.digest,
                            report.active_rooms,
                            report.changed
                        ),
                        Err(error) => {
                            eprintln!("orpheus_server: AI reload failed (rolled back): {error}");
                        }
                    }
                }
                #[cfg(feature = "lua-mods")]
                if mod_script_configured {
                    match server.reload_mod_script() {
                        Ok(Some(status)) => println!(
                            "Lua Mod '{}' gen {} (sha256 {}, changed {}).",
                            status.name, status.generation, status.digest, status.changed
                        ),
                        Ok(None) => {}
                        Err(error) => {
                            eprintln!("orpheus_server: Mod reload failed (rolled back): {error}");
                        }
                    }
                }
            } else {
                println!(
                    "Unknown command. Type 'reload' + Enter to reload Lua scripts, or press Enter to stop."
                );
            }
        }
    } else {
        println!("Press Enter to stop.");
        io::stdin().read_line(&mut String::new())?;
    }
    server.stop()
}

fn resolve_or_derive_runtime(
    runtime: &mut PathBuf,
    explicit_game: Option<&std::path::Path>,
    preferred_locale: Option<&str>,
) -> io::Result<bool> {
    if let Some(game) = explicit_game {
        if runtime.as_os_str().is_empty() {
            *runtime = orpheus_assets::cache::default_runtime_dir().ok_or_else(|| {
                usage_error("cannot determine default runtime cache directory; pass --runtime")
            })?;
        }
        let progress = orpheus_assets::TerminalProgress::stderr();
        let status = orpheus_assets::cache::ensure_pack_auto_with_progress(
            game,
            preferred_locale,
            runtime,
            &progress,
        )
        .map_err(|error| io::Error::other(format!("runtime derivation failed: {error}")))?;
        if status.rebuilt {
            progress.finish(&format!(
                "Derived 104319 runtime ({}/{}, key {})",
                status.locale,
                status.speech_locale,
                orpheus_assets::cache::DERIVATIONS_KEY,
            ));
        }
        return Ok(true);
    }
    if !runtime.as_os_str().is_empty() {
        return Ok(false);
    }
    if let Some(game) = orpheus_assets::cache::discover_game_install(None) {
        if let Some(default_rt) = orpheus_assets::cache::default_runtime_dir() {
            let progress = orpheus_assets::TerminalProgress::stderr();
            let status = orpheus_assets::cache::ensure_pack_auto_with_progress(
                &game,
                preferred_locale,
                &default_rt,
                &progress,
            )
            .map_err(|error| io::Error::other(format!("runtime derivation failed: {error}")))?;
            if status.rebuilt {
                progress.finish(&format!(
                    "Derived 104319 runtime ({}/{}, key {})",
                    status.locale,
                    status.speech_locale,
                    orpheus_assets::cache::DERIVATIONS_KEY,
                ));
            }
            *runtime = default_rt;
            return Ok(true);
        }
    }
    if let Some(default_rt) = orpheus_assets::cache::default_runtime_dir() {
        if default_rt.join(orpheus_assets::MANIFEST).is_file() {
            *runtime = default_rt;
            return Ok(false);
        }
    }
    Ok(false)
}

fn port(value: OsString) -> io::Result<u16> {
    value
        .to_str()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| usage_error("invalid port"))
}

fn host(value: OsString) -> io::Result<Ipv4Addr> {
    let value = value
        .into_string()
        .map_err(|_| usage_error("invalid --host address"))?;
    bind_host(&value).map_err(|error| usage_error(&error.to_string()))
}

fn usage_error(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("{message}\n{USAGE}"))
}
