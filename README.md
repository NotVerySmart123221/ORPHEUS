# ORPHEUS

[![Rust 1.85+](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Public source checks](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml/badge.svg?branch=rust)](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml?query=branch%3Arust)
[![Latest Release](https://img.shields.io/github/v/release/leafall903/ORPHEUS)](https://github.com/leafall903/ORPHEUS/releases)
[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/tqukqjAk7)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

[简体中文](README.zh-CN.md) · [Releases](https://github.com/leafall903/ORPHEUS/releases) · [Architecture](docs/NATIVE_SERVER_ARCHITECTURE.md) · [Runtime Data](data/README.md) · [Lua Mod API](docs/LUA_MOD_API.md) · [State](docs/STATE.md) · [Roadmap](docs/ROADMAP.md)

**ORPHEUS** is an open-source, 100% pure-Rust dedicated server reimplementation for **Overwatch 1 (retail build 1.74.0.0.104319)**.

- **Native ECS & StateScript (`orpheus-sim`, `orpheus-statescript`):** 62.5 Hz single-world Bevy ECS simulation on dedicated per-room OS threads (`orpheus-room-<id>`) with multi-capsule hurtboxes, projectiles, barriers, and generic 32-hero StateScript execution.
- **Zero-Dependency 104319 CASC Auto-Derivation (`orpheus-casc`, `orpheus-stu`, `orpheus-assets`):** Derives and caches the full runtime pack directly from your local Overwatch 1.74 install — no `.NET`, Python, or packet captures needed — alongside pure-Rust `orpheus-relay` (`owwfd_relay.dll`).
- **Three-Layer Modding (`orpheus-workshop`, `orpheus-lua-mod`):** Composes native OW1 Workshop rules (`--workshop-script`) underneath stacked sandboxed Lua 5.4 Super-Mods (`--mod-script`, ABI v3, bilingual `!skin <name-or-GUID>`, live `reload`).
- **Loopback 3D Inspector (`orpheus-inspector`):** Zero-dependency Web 3D Scene Viewer & Host Console (`--debug-port 3726 --debug-control`).

[![Scene Inspector preview](docs/assets/scene-inspector.gif)](docs/assets/scene-inspector.png)

---

## How to Launch & Enter the Game

### Prerequisites

You only need a local **Overwatch 1 (build 1.74.0.0.104319)** client folder (the directory containing `.build.info` and `_retail_\Overwatch.exe`).

### Option 1: Prebuilt GitHub Release (Recommended — No Rust Required)

1. Download the latest `orpheus-v*-windows-x86_64.zip` from [GitHub Releases](https://github.com/leafall903/ORPHEUS/releases) and extract it. Keep `orpheus.exe`, `owwfd_relay.dll`, and `assets/` in the same folder.
2. Open PowerShell in the extracted folder and run:

```powershell
# First launch (pass --game once if your 1.74 install is not auto-detected; ORPHEUS remembers it)
.\orpheus.exe play --game "D:\Overwatch" --windowed --debug-port 3726 --debug-control

# Every launch after that
.\orpheus.exe play --windowed --debug-port 3726 --debug-control
```

3. **Entering the game:**
   - On the first run, ORPHEUS automatically derives and caches the 104319 runtime pack under `%LOCALAPPDATA%\ORPHEUS\runtime-104319`, starts the local server, injects `owwfd_relay.dll`, and launches `Overwatch.exe`.
   - When the game window opens, it connects locally to `127.0.0.1` (if a login box appears, type any username/password and click **Log In** — no real Battle.net account is used).
   - From the main menu, enter **Practice Range**, **Junkenstein's Revenge**, or **Game Browser / Custom Game**.
   - Open `http://127.0.0.1:3726` in your browser for the live 3D Scene Viewer & Host Console.

### Option 2: Build & Run from Source (For Developers)

Requires **Windows**, **Git**, **Rust `>= 1.85.0`**, and **Visual Studio x64 MSVC Build Tools**.

> **Important:** Always run `cargo` from the **repository root** (`ORPHEUS\`). Do **not** pass `--manifest-path rust/Cargo.toml`.

```powershell
git clone https://github.com/leafall903/ORPHEUS.git
cd ORPHEUS

# Vanilla launch (auto-derives runtime, builds, starts server + Overwatch.exe)
cargo run --profile playtest --features "inspector,lua-mods" --bin orpheus -- play `
  --windowed --debug-port 3726 --debug-control

# Launch with Workshop (.ow) + Lua 5.4 Super-Mods
cargo run --profile playtest --features "inspector,lua-mods" --bin orpheus -- play `
  --windowed --debug-port 3726 --debug-control `
  --workshop-script assets/workshop/parkour_and_arena.ow `
  --mod-script assets/mods/custom_skins.lua `
  --mod-script assets/mods/one_key_ultimate.lua
```

Type `reload` + Enter in the server console to hot-reload Lua mods across live rooms. See [data/README.md](data/README.md) for runtime cache details and [docs/LUA_MOD_API.md](docs/LUA_MOD_API.md) for scripting.

### Option 3: Dedicated Server, LAN, Proton & Diagnostics

```powershell
# Verify install, runtime cache, relay DLL, and local ports
.\orpheus.exe doctor --game "D:\Overwatch"

# Check the exact synchronized build version (auto-updated per compile & per merged PR)
.\orpheus.exe --version

# Dedicated server only on a LAN IP (defaults to 127.0.0.1)
.\orpheus.exe serve --host 192.168.1.10 --debug-port 3726 --debug-control --log-level info

# Host / join a LAN server / Linux Proton helper
.\orpheus.exe host
.\orpheus.exe join 192.168.1.10:1119
orpheus proton --help
```

---

## Versioning & Releases

- Every build embeds a synchronized version (`0.1.X+r<rev>.<sha>`, plus `.dev.<hash>` for local uncommitted edits) via `rust/build.rs`.
- Every Pull Request merged into `rust` automatically bumps the workspace version in `Cargo.toml` / `Cargo.lock`, syncs the commit & tag back to `rust`, publishes a new Windows x64 [GitHub Release](https://github.com/leafall903/ORPHEUS/releases), and prunes older releases so only the latest release is kept.

## Testing

The public workspace suite runs without any game installation:

```powershell
cargo test --locked --workspace
cargo run --bin orpheus -- test-affected --run
```

For prepared 104319 runtime tests (`--ignored`) and CI lanes, see [CONTRIBUTING.md](CONTRIBUTING.md).

---

## Documentation & License

- **Branches:** [`rust`](https://github.com/leafall903/ORPHEUS/tree/rust) (default active branch) · [`python`](https://github.com/leafall903/ORPHEUS/tree/python) (archived reference). [Branch guide](docs/BRANCH_TRANSITION.md)
- **Docs:** [Architecture](docs/NATIVE_SERVER_ARCHITECTURE.md) · [Behavior Contracts](docs/BEHAVIOR_CONTRACTS.md) · [Proton Guide](docs/PROTON_HELPER.md) · [State & Parity](docs/STATE.md) · [Roadmap](docs/ROADMAP.md) · [Contributing](CONTRIBUTING.md)
- **License:** [MIT](LICENSE). Upstream research attributions are in [CREDITS.md](CREDITS.md). ORPHEUS is an independent preservation project unaffiliated with Blizzard Entertainment. Never commit game binaries, commercial assets, keys, credentials, or raw captures.
