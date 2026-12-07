//! Unified ORPHEUS CLI entrypoint (`orpheus play | serve | host | join | proton | doctor | check-runtime | script-query | test-affected`).

#![forbid(unsafe_code)]

mod orpheus_cli;
mod orpheus_proton_cmd;

use std::{
    env,
    ffi::OsString,
    io,
    net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use orpheus::{
    runtime::check_practice_runtime,
    script_graph::GraphStore,
    server::{Server, ServerConfig, bind_host},
};
use orpheus_assets::{
    MANIFEST, StageProgress, TerminalProgress,
    cache::{
        BUILD, DERIVATIONS_KEY, default_runtime_dir, default_state_dir, discover_game_install,
        ensure_pack_auto_with_progress, is_pack_current, save_game_path,
    },
    locate_client_program,
};
use orpheus_casc::{BuildInfo, install_root};
use orpheus_launcher::{
    LaunchOptions, detect_tank_locale, find_existing_relay_dll, launch_and_inject_client,
};

const BUILD_VERSION: &str = env!("ORPHEUS_BUILD_VERSION");

const ROOT_USAGE: &str = "ORPHEUS 1.74.0.0.104319 Unified CLI

Usage:
  orpheus play [options]           Auto-derive runtime, start server, and launch Overwatch 1.74
  orpheus serve [options]          Auto-derive runtime (if --game available) and run dedicated server
  orpheus host [options]           Start LAN/host dedicated server (defaults --host 0.0.0.0)
  orpheus join [host:port] [opts]  Launch Overwatch 1.74 connected to a local or LAN server
  orpheus proton [options]         Linux Steam/Proton Wine session resolver and relay helper
  orpheus doctor [options]         Inspect install, runtime cache, relay DLL, and local ports
  orpheus check-runtime [options]  Verify (or auto-derive) a 104319 runtime pack and StateScript graphs
  orpheus script-query [options]   Query 104319 StateScript graphs, nodes, and hero bindings
  orpheus test-affected [options]  Map git changes across the Cargo DAG to affected crate tests

Run `orpheus <subcommand> --help` for subcommand options.";

const PLAY_USAGE: &str =
    "Usage: orpheus play [--game <ow1-dir-or-exe>] [--runtime <dir>] [--data-dir <dir>]
       [--relay-dll <dll>] [--locale <tag|auto|none>] [--region <XX>] [--windowed]
       [--account <name>] [--second-account <name>] [--host <ipv4>]
       [--lobby-port <port>] [--game-port <port>] [--stall-port <port>]
       [--rpc-port <port>] [--second-rpc-port <port>] [--debug-port <port>]
       [--debug-control] [--log-level <level>] [--workshop-script <ow-file>]
       [--mod-script <lua-file>] [--ai-script <lua-file>]

Automatically derives and caches the 104319 runtime pack on first run (validated
via ORPHEUS_DERIVATIONS_KEY), starts the native server in-process, resolves or
builds owwfd_relay.dll, and launches Overwatch.exe on Windows.";

const SERVE_USAGE: &str =
    "Usage: orpheus serve [--game <ow1-dir-or-exe>] [--runtime <dir>] [--data-dir <dir>]
       [--locale <tag>] [--account <name>] [--second-account <name>] [--host <ipv4>]
       [--lobby-port <port>] [--game-port <port>] [--stall-port <port>]
       [--rpc-port <port>] [--second-rpc-port <port>] [--debug-port <port>]
       [--debug-control] [--log-level <level>] [--junkenstein-validation <json>]
       [--workshop-script <ow-file>] [--mod-script <lua-file>] [--ai-script <lua-file>]

Starts the native 1.74 server. --host must name a concrete private or loopback IPv4
address (defaults to 127.0.0.1). The loopback 3D inspector (--debug-port) and room
Host Console (--debug-control, disabled by default) require a build with
--features inspector. When --game is passed (or a saved 104319 install is
discoverable), automatically derives %LOCALAPPDATA%\\ORPHEUS\\runtime-104319.";

const DOCTOR_USAGE: &str = "Usage: orpheus doctor [--game <ow1-dir-or-exe>] [--runtime <dir>]
       [--relay-dll <dll>] [--locale <tag>]

Checks local Overwatch 1.74.0.0.104319 installation, pure-Rust runtime cache
(ORPHEUS_DERIVATIONS_KEY), manifest & StateScript GraphStore health, client TLS
relay availability, and loopback ports without modifying any files.";

const CHECK_RUNTIME_USAGE: &str =
    "Usage: orpheus check-runtime [--game <ow1-dir-or-exe>] [--runtime <dir>]
       [--locale <tag>] [--graphs]

Verifies a 104319 runtime pack (`check_practice_runtime`, `manifest.json`, and
`GraphStore::load`). When --game is passed (or --runtime is omitted and an
Overwatch 1.74 install is discoverable), automatically derives or upgrades the
pack in pure Rust first.";

fn main() -> ExitCode {
    orpheus_core::log::init_from_env();
    let mut args = env::args_os().skip(1);
    let Some(cmd) = args.next() else {
        println!("{ROOT_USAGE}");
        return ExitCode::SUCCESS;
    };
    let result = match cmd.to_str() {
        Some("--help" | "-h" | "help") => {
            println!("{ROOT_USAGE}");
            Ok(true)
        }
        Some("--version" | "-V") => {
            println!(
                "orpheus {BUILD_VERSION} (target 1.74.0.0.{BUILD}, derivations {DERIVATIONS_KEY})"
            );
            Ok(true)
        }
        Some("play") => cmd_play(args).map(|()| true),
        Some("serve") => cmd_serve(args).map(|()| true),
        Some("host") => orpheus_cli::cmd_host(args).map(|()| true),
        Some("join") => orpheus_cli::cmd_join(args).map(|()| true),
        Some("proton") => return orpheus_proton_cmd::cmd_proton(args),
        Some("doctor") => cmd_doctor(args),
        Some("check-runtime") => cmd_check_runtime(args).map(|()| true),
        Some("script-query") => orpheus_cli::cmd_script_query(args).map(|()| true),
        Some("test-affected") => orpheus_cli::cmd_test_affected(args).map(|()| true),
        _ => {
            eprintln!("orpheus: unknown subcommand {:?}\n\n{ROOT_USAGE}", cmd);
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("orpheus: {error}");
            ExitCode::FAILURE
        }
    }
}

struct ServerCliOptions {
    config: ServerConfig,
    explicit_game: Option<PathBuf>,
    locale: Option<String>,
    relay_dll: Option<PathBuf>,
    region: Option<String>,
    windowed: bool,
    stall_port_explicit: bool,
    debug_port_explicit: bool,
}

fn parse_server_options(
    mut args: impl Iterator<Item = OsString>,
    usage: &str,
    allow_play_flags: bool,
) -> io::Result<Option<ServerCliOptions>> {
    let mut opts = ServerCliOptions {
        config: ServerConfig::new(
            env::var_os("ORPHEUS_RUNTIME_DIR").map_or_else(PathBuf::new, PathBuf::from),
            PathBuf::new(),
        ),
        explicit_game: None,
        locale: None,
        relay_dll: None,
        region: None,
        windowed: false,
        stall_port_explicit: false,
        debug_port_explicit: false,
    };

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{usage}");
            return Ok(None);
        }
        if arg == "--debug-control" {
            opts.config.debug_control = true;
            continue;
        }
        if allow_play_flags && arg == "--windowed" {
            opts.windowed = true;
            continue;
        }
        let value = args
            .next()
            .ok_or_else(|| usage_error("missing option value", usage))?;
        match arg.to_str() {
            Some("--runtime") => opts.config.runtime = PathBuf::from(value),
            Some("--game") => opts.explicit_game = Some(PathBuf::from(value)),
            Some("--data-dir") => opts.config.data = PathBuf::from(value),
            Some("--locale") => {
                let loc = value
                    .into_string()
                    .map_err(|_| usage_error("invalid --locale", usage))?;
                if !loc.is_empty() {
                    opts.locale = Some(loc);
                }
            }
            Some("--relay-dll") if allow_play_flags => opts.relay_dll = Some(PathBuf::from(value)),
            Some("--region") if allow_play_flags => {
                opts.region = Some(
                    value
                        .into_string()
                        .map_err(|_| usage_error("invalid --region", usage))?,
                );
            }
            Some("--host") => opts.config.host = parse_host(value, usage)?,
            Some("--account") => {
                opts.config.account = Some(
                    value
                        .into_string()
                        .map_err(|_| usage_error("invalid --account", usage))?,
                );
            }
            Some("--second-account") => {
                opts.config.second_account = Some(
                    value
                        .into_string()
                        .map_err(|_| usage_error("invalid --second-account", usage))?,
                );
            }
            Some("--lobby-port") => opts.config.lobby_port = parse_port(value, usage)?,
            Some("--game-port") => opts.config.game_port = parse_port(value, usage)?,
            Some("--stall-port") => {
                opts.config.stall_port = parse_port(value, usage)?;
                opts.stall_port_explicit = true;
            }
            Some("--rpc-port") => opts.config.rpc_port = parse_port(value, usage)?,
            Some("--second-rpc-port") => opts.config.second_rpc_port = parse_port(value, usage)?,
            Some("--debug-port") => {
                opts.config.debug_port = Some(parse_port(value, usage)?);
                opts.debug_port_explicit = true;
            }
            Some("--log-level") => {
                let raw = value
                    .into_string()
                    .map_err(|_| usage_error("invalid --log-level", usage))?;
                let level = raw
                    .parse::<orpheus_core::log::LogLevel>()
                    .map_err(|msg| usage_error(&msg, usage))?;
                orpheus_core::log::set_log_level(level);
            }
            Some("--junkenstein-validation") => {
                opts.config.junkenstein_validation = Some(PathBuf::from(value));
            }
            Some("--ai-script") => {
                if !cfg!(feature = "lua-debug") {
                    return Err(usage_error(
                        "--ai-script requires a build with --features lua-debug",
                        usage,
                    ));
                }
                opts.config.ai_script = Some(PathBuf::from(value));
            }
            Some("--workshop-script") => {
                opts.config.workshop_script = Some(PathBuf::from(value));
            }
            Some("--mod-script") => {
                if !cfg!(feature = "lua-mods") {
                    return Err(usage_error(
                        "--mod-script requires a build with --features lua-mods",
                        usage,
                    ));
                }
                let path = PathBuf::from(value);
                if opts.config.mod_script.is_none() {
                    opts.config.mod_script = Some(path.clone());
                }
                opts.config.mod_scripts.push(path);
            }
            _ => return Err(usage_error("unknown option", usage)),
        }
    }
    Ok(Some(opts))
}

pub(crate) fn validate_inspector_flags(config: &ServerConfig, usage: &str) -> io::Result<()> {
    if config.debug_port.is_some() && !cfg!(feature = "inspector") {
        return Err(usage_error(
            "--debug-port requires a build with --features inspector",
            usage,
        ));
    }
    if config.debug_control && !cfg!(feature = "inspector") {
        return Err(usage_error(
            "--debug-control requires a build with --features inspector",
            usage,
        ));
    }
    if config.debug_control && config.debug_port.is_none() {
        return Err(usage_error("--debug-control requires --debug-port", usage));
    }
    Ok(())
}

pub(crate) fn resolve_runtime_pack(
    runtime: &mut PathBuf,
    explicit_game: Option<&Path>,
    preferred_locale: Option<&str>,
    usage: &str,
) -> io::Result<bool> {
    let locale_filter = preferred_locale.filter(|loc| {
        !loc.is_empty() && !loc.eq_ignore_ascii_case("auto") && !loc.eq_ignore_ascii_case("none")
    });
    if let Some(game) = explicit_game {
        if runtime.as_os_str().is_empty() {
            *runtime = default_runtime_dir().ok_or_else(|| {
                usage_error(
                    "cannot determine default runtime directory; pass --runtime",
                    usage,
                )
            })?;
        }
        let progress = TerminalProgress::stderr();
        let status = ensure_pack_auto_with_progress(game, locale_filter, runtime, &progress)
            .map_err(|error| io::Error::other(format!("runtime derivation failed: {error}")))?;
        if status.rebuilt {
            progress.finish(&format!(
                "Derived 104319 runtime ({}/{}, key {DERIVATIONS_KEY})",
                status.locale, status.speech_locale
            ));
        }
        return Ok(true);
    }
    if !runtime.as_os_str().is_empty() {
        return Ok(false);
    }
    if let Some(game) = discover_game_install(None) {
        if let Some(default_rt) = default_runtime_dir() {
            let progress = TerminalProgress::stderr();
            let status =
                ensure_pack_auto_with_progress(&game, locale_filter, &default_rt, &progress)
                    .map_err(|error| {
                        io::Error::other(format!("runtime derivation failed: {error}"))
                    })?;
            if status.rebuilt {
                progress.finish(&format!(
                    "Derived 104319 runtime ({}/{}, key {DERIVATIONS_KEY})",
                    status.locale, status.speech_locale
                ));
            }
            *runtime = default_rt;
            return Ok(true);
        }
    }
    if let Some(default_rt) = default_runtime_dir() {
        if default_rt.join(MANIFEST).is_file() {
            *runtime = default_rt;
            return Ok(false);
        }
    }
    Err(usage_error(
        "pass --game <Overwatch-1.74-dir> or --runtime <prepared-pack>",
        usage,
    ))
}

fn cmd_serve(args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let Some(mut opts) = parse_server_options(args, SERVE_USAGE, false)? else {
        return Ok(());
    };
    validate_inspector_flags(&opts.config, SERVE_USAGE)?;
    let auto_derived = resolve_runtime_pack(
        &mut opts.config.runtime,
        opts.explicit_game.as_deref(),
        opts.locale.as_deref(),
        SERVE_USAGE,
    )?;
    if opts.config.data.as_os_str().is_empty() {
        if auto_derived || opts.explicit_game.is_some() {
            if let Some(state) = default_state_dir() {
                opts.config.data = state;
            }
        }
        if opts.config.data.as_os_str().is_empty() {
            if let Some(state) = default_state_dir() {
                opts.config.data = state;
            } else {
                return Err(usage_error("--data-dir is required", SERVE_USAGE));
            }
        }
    }
    let ai_script_configured = opts.config.ai_script.is_some();
    let mod_script_configured = opts.config.mod_script.is_some();
    let debug_control_enabled = opts.config.debug_control;
    let mut server = Server::start(opts.config)?;
    print_server_banner(&server, debug_control_enabled, ai_script_configured)?;
    run_interactive_loop(&server, ai_script_configured, mod_script_configured)?;
    server.stop()
}

fn cmd_play(args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let Some(mut opts) = parse_server_options(args, PLAY_USAGE, true)? else {
        return Ok(());
    };
    if !opts.debug_port_explicit && cfg!(feature = "inspector") {
        opts.config.debug_port = Some(3726);
    }
    validate_inspector_flags(&opts.config, PLAY_USAGE)?;

    let game_install = discover_game_install(opts.explicit_game.as_deref()).ok_or_else(|| {
        usage_error(
            "Overwatch 1.74 installation not found; pass --game <Overwatch-1.74-dir>",
            PLAY_USAGE,
        )
    })?;
    let _ = save_game_path(&game_install);

    let stages = StageProgress::stderr(4);
    stages.stage(1, "Checking / deriving 104319 runtime pack");
    resolve_runtime_pack(
        &mut opts.config.runtime,
        Some(&game_install),
        opts.locale.as_deref(),
        PLAY_USAGE,
    )?;
    if opts.config.data.as_os_str().is_empty() {
        opts.config.data = default_state_dir()
            .ok_or_else(|| usage_error("cannot determine default --data-dir", PLAY_USAGE))?;
    }
    if !opts.stall_port_explicit && opts.config.stall_port == 1119 && is_tcp_port_in_use(1119) {
        println!("[net] Port 1119 already in use; switching Battle.net stall port to 1118.");
        opts.config.stall_port = 1118;
    }

    let stall_port = opts.config.stall_port;
    let rpc_port = opts.config.rpc_port;
    let ai_script_configured = opts.config.ai_script.is_some();
    let debug_control_enabled = opts.config.debug_control;
    stages.stage(2, "Starting local Battle.net / Lobby / Game server");
    let mut server = Server::start(opts.config)?;
    print_server_banner(&server, debug_control_enabled, ai_script_configured)?;

    let repo_root = env::current_dir()
        .ok()
        .filter(|dir| dir.join("rust/crates/relay/Cargo.toml").is_file());
    stages.stage(3, "Resolving client TLS relay DLL");
    let launch_opts = LaunchOptions {
        game_install,
        relay_dll: opts.relay_dll,
        server_host: None,
        stall_port,
        rpc_port,
        locale: opts.locale,
        region: opts.region,
        windowed: opts.windowed,
        repo_root,
    };

    stages.stage(4, "Launching & injecting Overwatch.exe");
    let mut child = match launch_and_inject_client(&launch_opts) {
        Ok(child) => child,
        Err(error) => {
            let _ = server.stop();
            return Err(error);
        }
    };
    stages.complete(&format!("Overwatch.exe (PID {}) running", child.id()));
    println!(
        "Overwatch.exe (PID {}) started. Close the game when finished.",
        child.id()
    );
    let _ = child.wait();
    server.stop()
}

fn cmd_check_runtime(mut args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let mut explicit_game: Option<PathBuf> = None;
    let mut runtime = env::var_os("ORPHEUS_RUNTIME_DIR").map_or_else(PathBuf::new, PathBuf::from);
    let mut locale: Option<String> = None;
    let mut check_graphs = false;

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{CHECK_RUNTIME_USAGE}");
            return Ok(());
        }
        if arg == "--graphs" {
            check_graphs = true;
            continue;
        }
        let value = args
            .next()
            .ok_or_else(|| usage_error("missing option value", CHECK_RUNTIME_USAGE))?;
        match arg.to_str() {
            Some("--runtime") => runtime = PathBuf::from(value),
            Some("--game") => explicit_game = Some(PathBuf::from(value)),
            Some("--locale") => {
                locale = Some(
                    value
                        .into_string()
                        .map_err(|_| usage_error("invalid --locale", CHECK_RUNTIME_USAGE))?,
                );
            }
            _ => return Err(usage_error("unknown option", CHECK_RUNTIME_USAGE)),
        }
    }

    resolve_runtime_pack(
        &mut runtime,
        explicit_game.as_deref(),
        locale.as_deref(),
        CHECK_RUNTIME_USAGE,
    )?;
    check_practice_runtime(&runtime)?;
    let graphs_path = runtime.join("data/game_graphs_174.json.gz");
    if check_graphs || graphs_path.is_file() {
        GraphStore::load(&graphs_path)?;
        println!(
            "StateScript graph loader accepted {}.",
            graphs_path.display()
        );
    }
    if runtime.join(MANIFEST).is_file() {
        println!(
            "Runtime manifest present at {}.",
            runtime.join(MANIFEST).display()
        );
    }
    println!(
        "Runtime verification passed for {} (derivations key {DERIVATIONS_KEY}).",
        runtime.display()
    );
    Ok(())
}

fn cmd_doctor(mut args: impl Iterator<Item = OsString>) -> io::Result<bool> {
    let mut explicit_game: Option<PathBuf> = None;
    let mut explicit_runtime: Option<PathBuf> = None;
    let mut relay_dll: Option<PathBuf> = None;
    let mut locale: Option<String> = None;

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("{DOCTOR_USAGE}");
            return Ok(true);
        }
        let value = args
            .next()
            .ok_or_else(|| usage_error("missing option value", DOCTOR_USAGE))?;
        match arg.to_str() {
            Some("--game") => explicit_game = Some(PathBuf::from(value)),
            Some("--runtime") => explicit_runtime = Some(PathBuf::from(value)),
            Some("--relay-dll") => relay_dll = Some(PathBuf::from(value)),
            Some("--locale") => {
                locale = Some(
                    value
                        .into_string()
                        .map_err(|_| usage_error("invalid --locale", DOCTOR_USAGE))?,
                );
            }
            _ => return Err(usage_error("unknown option", DOCTOR_USAGE)),
        }
    }

    println!("=== ORPHEUS Doctor v{BUILD_VERSION} (1.74.0.0.{BUILD} / key {DERIVATIONS_KEY}) ===");
    let mut ok = true;

    // 1. Game installation check
    let game = discover_game_install(explicit_game.as_deref());
    match &game {
        Some(path) => {
            let root = install_root(path);
            match BuildInfo::read(root) {
                Ok(info) => {
                    let version = info.get("Version").unwrap_or("unknown");
                    let exe = locate_client_program(root);
                    if version.ends_with(BUILD) {
                        println!(
                            "[OK]   Overwatch install: {} (version {version}, exe_present={})",
                            root.display(),
                            exe.is_file()
                        );
                        if let Some(loc) = detect_tank_locale(root, locale.as_deref()) {
                            println!("[OK]   Detected client locale: {loc}");
                        }
                    } else {
                        println!(
                            "[FAIL] Overwatch install {} is version {version}; requires 1.74.0.0.{BUILD}",
                            root.display()
                        );
                        ok = false;
                    }
                }
                Err(error) => {
                    println!("[FAIL] Overwatch install {}: {error}", root.display());
                    ok = false;
                }
            }
        }
        None => {
            if explicit_game.is_some() {
                println!("[FAIL] Specified --game path is not a valid Overwatch 1.74 install");
                ok = false;
            } else {
                println!("[WARN] No Overwatch 1.74 install configured (pass --game <dir>)");
            }
        }
    }

    // 2. Runtime pack check
    let runtime = explicit_runtime
        .clone()
        .or_else(|| env::var_os("ORPHEUS_RUNTIME_DIR").map(PathBuf::from))
        .or_else(default_runtime_dir);
    match &runtime {
        Some(dir) if dir.is_dir() => {
            if let Some(game_path) = &game {
                match is_pack_current(game_path, locale.as_deref(), dir) {
                    Ok(true) => println!(
                        "[OK]   Runtime cache stamp matches ORPHEUS_DERIVATIONS_KEY ({DERIVATIONS_KEY})"
                    ),
                    Ok(false) => println!(
                        "[WARN] Runtime pack at {} is not stamped for current key ({DERIVATIONS_KEY}); next run with --game will refresh it automatically",
                        dir.display()
                    ),
                    Err(error) => println!("[WARN] Could not compare runtime stamp: {error}"),
                }
            }
            match check_practice_runtime(dir) {
                Ok(()) => println!("[OK]   Runtime preflight passed: {}", dir.display()),
                Err(error) => {
                    println!(
                        "[FAIL] Runtime preflight failed for {}: {error}",
                        dir.display()
                    );
                    ok = false;
                }
            }
            let graphs = dir.join("data/game_graphs_174.json.gz");
            if graphs.is_file() {
                match GraphStore::load(&graphs) {
                    Ok(_) => println!("[OK]   StateScript GraphStore loaded cleanly"),
                    Err(error) => {
                        println!("[FAIL] StateScript GraphStore failed: {error}");
                        ok = false;
                    }
                }
            }
        }
        Some(dir) => {
            if explicit_runtime.is_some() || game.is_none() {
                println!("[FAIL] Runtime pack directory not found: {}", dir.display());
                ok = false;
            } else {
                println!(
                    "[WARN] Runtime pack not yet derived at {} (will auto-derive on first `orpheus play` / `orpheus serve`)",
                    dir.display()
                );
            }
        }
        None => {
            println!("[FAIL] Cannot resolve runtime directory");
            ok = false;
        }
    }

    // 3. Client TLS relay check
    let repo_root = env::current_dir()
        .ok()
        .filter(|dir| dir.join("rust/crates/relay/Cargo.toml").is_file());
    if let Some(dll) = find_existing_relay_dll(relay_dll.as_deref(), repo_root.as_deref()) {
        println!("[OK]   Client TLS relay DLL: {}", dll.display());
    } else if repo_root.is_some() {
        println!(
            "[WARN] owwfd_relay.dll not yet built (will auto-build pure-Rust `orpheus-relay` on launch)"
        );
    } else {
        println!("[WARN] owwfd_relay.dll not found (pass --relay-dll <path> for client launch)");
    }

    // 4. Loopback port availability check
    for (label, port) in [
        ("Battle.net stall TCP", 1119u16),
        ("Lobby TCP", 3724u16),
        ("Relay RPC TCP", 21119u16),
    ] {
        if is_tcp_port_in_use(port) {
            println!("[WARN] {label} 127.0.0.1:{port} is currently in use");
        } else {
            println!("[OK]   {label} 127.0.0.1:{port} available");
        }
    }
    match UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 3730))) {
        Ok(_) => println!("[OK]   Game UDP 127.0.0.1:3730 available"),
        Err(_) => println!("[WARN] Game UDP 127.0.0.1:3730 is currently in use"),
    }

    Ok(ok)
}

pub(crate) fn print_server_banner(
    server: &Server,
    debug_control_enabled: bool,
    ai_script_configured: bool,
) -> io::Result<()> {
    println!(
        "ORPHEUS v{BUILD_VERSION} · native lobby {} · game {} · Battle.net {} / {}",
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
    Ok(())
}

pub(crate) fn run_interactive_loop(
    server: &Server,
    ai_script_configured: bool,
    mod_script_configured: bool,
) -> io::Result<()> {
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
                            eprintln!("orpheus: AI reload failed (rolled back): {error}");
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
                            eprintln!("orpheus: Mod reload failed (rolled back): {error}");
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
        let _ = io::stdin().read_line(&mut String::new())?;
    }
    Ok(())
}

fn is_tcp_port_in_use(port: u16) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok()
}

pub(crate) fn parse_port(value: OsString, usage: &str) -> io::Result<u16> {
    value
        .to_str()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| usage_error("invalid port", usage))
}

pub(crate) fn parse_host(value: OsString, usage: &str) -> io::Result<Ipv4Addr> {
    let value = value
        .into_string()
        .map_err(|_| usage_error("invalid --host address", usage))?;
    bind_host(&value).map_err(|error| usage_error(&error.to_string(), usage))
}

pub(crate) fn usage_error(message: &str, usage: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("{message}\n\n{usage}"))
}
