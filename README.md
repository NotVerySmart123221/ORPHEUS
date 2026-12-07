# ORPHEUS

[![Rust 1.85+](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Public source checks](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml/badge.svg?branch=rust)](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml?query=branch%3Arust)
[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/tqukqjAk7)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

[简体中文](README.zh-CN.md) · [Architecture](docs/NATIVE_SERVER_ARCHITECTURE.md) · [Runtime Data](data/README.md) · [Lua Mod API](docs/LUA_MOD_API.md) · [State](docs/STATE.md) · [Roadmap](docs/ROADMAP.md)

**ORPHEUS** is an open-source, pure-Rust dedicated server reimplementation for **Overwatch 1 (build 1.74.0.0.104319)**.

- **Native ECS & StateScript (`orpheus-sim`, `orpheus-statescript`):** 62.5 Hz Bevy ECS simulation on dedicated per-room OS threads (`orpheus-room-<id>`) with multi-capsule hurtboxes, projectiles, barriers, and generic 32-hero startup/combat.
- **Zero-Dependency 104319 CASC Auto-Derivation (`orpheus-casc`, `orpheus-stu`, `orpheus-assets`):** Derives and caches the full runtime pack directly from your local Overwatch 1.74 install — no `.NET`, Python, or packet captures needed — alongside pure-Rust `orpheus-relay` (`owwfd_relay.dll`).
- **Three-Layer Modding (`orpheus-workshop`, `orpheus-lua-mod`):** Composes native OW1 Workshop rules (`--workshop-script`) underneath stacked sandboxed Lua 5.4 Super-Mods (`--mod-script`, ABI v3, bilingual `!skin <name-or-GUID>`, live `reload`).
- **Loopback 3D Inspector (`orpheus-inspector`):** Zero-dependency Web 3D Scene Viewer & Host Console (`--features inspector --debug-port 3726 --debug-control`).

[![Scene Inspector preview](docs/assets/scene-inspector.gif)](docs/assets/scene-inspector.png)

---

## Quick Start

Requires **Windows**, **Git**, **Rust `>= 1.85.0`**, **x64 MSVC Build Tools**, and a local **Overwatch 1.74.0.0.104319** install.

```powershell
# One-click auto-derive runtime, build, start server, and launch Overwatch.exe
.\scripts\PLAY_ORPHEUS.cmd

# Or run the unified CLI directly with Workshop + Lua Super-Mods
cargo run --profile playtest --features "inspector,lua-mods" --bin orpheus -- play `
  --workshop-script assets/workshop/parkour_and_arena.ow `
  --mod-script assets/mods/custom_skins.lua `
  --mod-script assets/mods/one_key_ultimate.lua
```

**Dedicated / LAN / Linux Proton:**

```powershell
# Dedicated server on a local LAN interface (defaults to 127.0.0.1)
orpheus serve --host 192.168.1.10 --debug-port 3726 --debug-control --log-level info

# Host / join / Linux Proton helpers
orpheus host
orpheus join 192.168.1.10:1119
orpheus proton --help
```

Type `reload` + Enter in the server console to hot-reload Lua mods across live rooms. See [data/README.md](data/README.md) for runtime pack details and [docs/LUA_MOD_API.md](docs/LUA_MOD_API.md) for scripting.

---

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
