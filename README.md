# ORPHEUS

[![Rust 1.85+](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Public source checks](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml/badge.svg?branch=rust)](https://github.com/leafall903/ORPHEUS/actions/workflows/public-checks.yml?query=branch%3Arust)
[![Discord](https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white)](https://discord.gg/tqukqjAk7)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

[简体中文](README.zh-CN.md) · [Quick Start & Launch](#quick-start-build-runtime--play-windows) · [Web 3D Viewer](#interactive-web-3d-scene-viewer--live-inspector) · [Lua 5.4 Mods](#lua-54-mod--workshop-system) · [Current status](#current-status) · [Contribute](#contributing) · [Discord](https://discord.gg/tqukqjAk7)

**ORPHEUS is an independent, open-source Rust dedicated server reimplementation for Overwatch 1 (retail build 1.74.0.0.104319).** Designed for protocol research, custom Workshop modding, and game preservation, it features a high-rate Bevy ECS combat simulation, an embedded **Interactive Web 3D Scene Viewer**, and a **Sandboxed Lua 5.4 Workshop / Mod VM**.

- **Rust ECS Simulation & Generic StateScript VM.** Pure-data Bevy ECS (`orpheus-sim`) drives 62.5 Hz room physics on dedicated per-room OS threads (`orpheus-room-<id>`) with a unified `EntityScriptHost`, multi-capsule skeletal hurtboxes, projectiles, barriers, and generic startup/abilities across all 32 heroes, backed by pure-Rust `orpheus-wire`, `orpheus-collision`, `orpheus-runtime`, `orpheus-statescript`, and `orpheus-relay` (`owwfd_relay.dll`) crates.
- **Interactive Web 3D Scene Viewer & Host Console (`--debug-port`, `--debug-control`).** Zero-install browser 3D Orbit (`X / Y / Z`) + orthographic Top/Elevation inspector for live map collision meshes, 3D AABB bounds, actor capsules, hitscan/script raycasts, AI patrol routes, StateScript VM states, room pause / single-step controls, and a loopback-guarded Host Console (broadcast, kick, clear bots, live `time_scale`/phase control, and one-click Workshop / Lua Super-Mod hot-reload).
- **Three-Layer Zero-Conflict Modding (`orpheus-workshop` + `orpheus-lua-mod` ABI v3).** Native OW1 Workshop engine (rules, variables, Arrays, HUD Text, Chase Variable Over Time / At Rate) composed deterministically underneath stacked sandboxed Lua 5.4 Super-Mods with bilingual EN/ZH skin name lookup (`!skin <name-or-GUID>`), golden weapon overrides, one-key ultimates, and instant hot-reload.
- **Try the source without a game install.** The public workspace regression suite runs entirely on synthetic fixtures.

[![Scene Inspector preview showing patrol routes, ray hits, collision geometry, and worker timing on a synthetic arena](docs/assets/scene-inspector.gif)](docs/assets/scene-inspector.png)

*The project’s Web Scene Viewer & Inspector rendered with a synthetic arena and example timing data. [Open the static screenshot](docs/assets/scene-inspector.png).*

**Branches.** [`rust`](https://github.com/leafall903/ORPHEUS/tree/rust) is the GitHub default branch and the target for all active development. [`python`](https://github.com/leafall903/ORPHEUS/tree/python) preserves the archived Python server, legacy launcher, extractors, and reference tests. [Branch guide](docs/BRANCH_TRANSITION.md)

---

## Interactive Web 3D Scene Viewer & Live Inspector

Build with `--features inspector` (enabled automatically by `scripts/setup_and_play.ps1`) and open **`http://127.0.0.1:3726/`** in any browser to inspect live 3D server simulation state over loopback HTTP with zero external dependencies:

- **3D Perspective Orbit + Dual Orthographic Views:** Drag to rotate and scroll to zoom inside the full-width **3D Orbit (`X / Y / Z`)** viewport, synchronized with **Top (`X / Z`)** and **Elevation (`X / Y`)** projections.
- **3D Map Collision & Raycast Forensics:** Sample arbitrary `(X, Y, Z)` regions or follow any live player/bot to render map collision triangles, 3D broad-phase contact bounds, ground probes, surface normals, weapon/StateScript raycasts, and dual-engine `/api/debug/v1/collision-compare` checks.
- **Live StateScript VM & Telemetry Panels:** Inspect active StateScript graph instances, states, and synced variables per entity, plus worker tick/scheduling latency percentiles and isolated room fault logs.
- **Live Room Time-Travel & Host Console Controls (`--debug-control`):** Pause any active match room, advance deterministic simulation ticks (`1..60` steps at a time), broadcast system chat, kick players, clear bots, adjust live `time_scale`/match phase, and hot-reload Workshop & Lua Super-Mods directly from the loopback browser toolbar.

```powershell
cargo run --locked --features inspector,lua-mods --bin orpheus -- serve --data-dir 'C:\path\to\local-state' --debug-port 3726 --debug-control --log-level info
```

---

## Three-Layer Zero-Conflict Modding: Native OW1 Workshop + Lua 5.4 Super-Mods (ABI v3)

ORPHEUS runs a strict, deterministic **three-layer extension architecture** so retail modes, native Overwatch 1 Workshop scripts, and high-privilege Lua 5.4 Super-Mods compose cleanly with **zero conflict**:

1. **Layer 1 — Pure-Data ECS & Retail 104319 StateScript** (`orpheus-sim`, `orpheus-statescript`): Authoritative 62.5 Hz simulation running on dedicated per-room worker threads with a Windows 1ms timer guard and immediate bare ACK.
2. **Layer 2 — Native OW1 Workshop Engine (`--workshop-script <file.ow>`, `orpheus-workshop`)**: Parses authentic OW1 Workshop syntax (`settings`, `variables`, `rule`, `Ongoing - Global`, `Ongoing - Each Player`, `Player Dealt/Took Damage`, Arrays: `Empty Array`/`Append`/`Remove`/`Filtered Array`/`Count Of`/`Value In Array`, `Create/Destroy HUD Text`, `Chase Variable Over Time / At Rate`, `Wait`, `Abort If`, `Apply Impulse`, `Heal`, etc.) — see [`assets/workshop/parkour_and_arena.ow`](assets/workshop/parkour_and_arena.ow).
3. **Layer 3 — Privileged Lua 5.4 Super-Mod Overlay (repeatable `--mod-script <file.lua>`, `orpheus-lua-mod` ABI v3)**: Build with `--features lua-mods` (or `inspector,lua-mods`) and stack multiple sandboxed Lua 5.4 Super-Mods (512 KiB heap cap per VM, 16,384-instruction budget, zero OS/FS/network access, atomic `reload`). ABI v3 adds **live in-match custom skin & golden weapon overrides** (`set_skin` with bilingual EN/ZH name & GUID lookup via `extracted_items.json`, built-in `!skin <name-or-GUID>`, `set_weapon_skin`, `clear_skin_override`) and **button-edge one-key ultimate / instant ability triggers** (`on_button`, `trigger_ultimate`, `trigger_ability`), while keeping full ABI v1/v2 compatibility. Full reference: **[docs/LUA_MOD_API.md](docs/LUA_MOD_API.md)**.

- **Bundled ABI v3 Super-Mods & OW1 Workshop Examples:**
  - [`assets/workshop/parkour_and_arena.ow`](assets/workshop/parkour_and_arena.ow) — Native Layer 2 OW1 Workshop parkour boost & vampiric lifesteal ruleset
  - [`assets/mods/custom_skins.lua`](assets/mods/custom_skins.lua) — Layer 3 ABI v3 custom skin & golden weapon override (`!skin <0xGUID>`, `!gold on|off`, `!clearskin`)
  - [`assets/mods/one_key_ultimate.lua`](assets/mods/one_key_ultimate.lua) — Layer 3 ABI v3 one-key ultimate (press Interact `F` or `!ult` to charge 100% and fire ultimate immediately)
  - [`assets/mods/dance_party_workshop.lua`](assets/mods/dance_party_workshop.lua) — Full ABI v2 interactive showcase (`!danceall`, `!hero`, `!bot`, `!fireball`, `!slowmo`, `!grav`, `!ult`, `!tp`, `!stun`)
  - [`assets/mods/low_gravity_arena.lua`](assets/mods/low_gravity_arena.lua) / [`assets/mods/headshot_only_practice.lua`](assets/mods/headshot_only_practice.lua)

```bash
# Run Native OW1 Workshop + stacked Lua 5.4 Super-Mods simultaneously with zero conflict:
cargo run --profile playtest --features "inspector,lua-mods" --bin orpheus -- play \
  --workshop-script assets/workshop/parkour_and_arena.ow \
  --mod-script assets/mods/custom_skins.lua \
  --mod-script assets/mods/one_key_ultimate.lua
```

Type `reload` + Enter in the server console at any time to hot-reload your Lua mod across live rooms without restarting the server or client.

---

## Quick Start: Build Runtime & Play (Windows)

All you need is your own local **Overwatch 1 (build 1.74.0.0.104319)** installation on Windows. ORPHEUS builds a single self-contained, verified runtime pack (Practice Range `0688`, Junkenstein's Revenge `06C9`, all 32 heroes, 1:1 skeletal multi-capsule hurtboxes, emotes/greetings, localized voice lines, 65 retail status/aura scripts, and map environments) automatically — **no external protocol tables, packet captures, private keys, or optional zip packs are required**.

The builder also exports placements, mode filters, spawn points, and collision caches for every retail map variant with authored modes. Escort, Hybrid, Assault, and Control also get their objective and spawn-room data.

### Prerequisites

Install the following once (everything works in built-in **Windows PowerShell 5.1**; neither Python nor the `.NET 8 SDK` is required to build or run ORPHEUS):

1. **Overwatch 1.74.0.0.104319** local game folder (the folder containing `.build.info` and `_retail_\Overwatch.exe`).
2. **Git**.
3. **Stable Rust (`>= 1.85.0`)** + **Visual Studio / x64 MSVC C++ Build Tools** and **Windows SDK**.

### Step 1 — Clone the repository (`rust` branch)

```powershell
git clone https://github.com/leafall903/ORPHEUS.git
cd ORPHEUS
```

### Step 2 — Launch (automatic pure-Rust first-run runtime derivation)

Replace `"C:\Games\Overwatch"` with your local Overwatch 1.74 install folder:

```powershell
# Unified CLI: auto-derive 104319 runtime, start server, and launch Overwatch.exe
cargo run --release --locked --features "inspector,lua-mods" --bin orpheus -- play --game "C:\Games\Overwatch"

# Dedicated server only (auto-derives runtime when --game or saved game_path.txt is present)
cargo run --release --locked --features "inspector,lua-mods" --bin orpheus -- serve --game "C:\Games\Overwatch"

# Diagnose local install, ORPHEUS_DERIVATIONS_KEY cache, relay DLL, and ports
cargo run --release --locked --bin orpheus -- doctor --game "C:\Games\Overwatch"

# Derive / verify the 104319 runtime pack and StateScript GraphStore
cargo run --release --locked --bin orpheus -- check-runtime --graphs --game "C:\Games\Overwatch"

# Or double-click scripts\PLAY_ORPHEUS.cmd on Windows:
.\scripts\PLAY_ORPHEUS.cmd -GameExe "C:\Games\Overwatch"

# Launch with the bundled ABI v2 Workshop Mod + Web 3D Viewer:
.\scripts\PLAY_ORPHEUS.cmd -ModScript assets\mods\dance_party_workshop.lua
```

**What happens automatically on first run (and after updates):**
- Pure-Rust `orpheus-casc` + `orpheus-stu` + `orpheus-assets` reads your local 104319 CASC installation directly and atomically caches the derived runtime pack at `%LOCALAPPDATA%\ORPHEUS\runtime-104319` (or `$XDG_DATA_HOME/ORPHEUS/runtime-104319` on Linux).
- Each derived pack records `ORPHEUS_DERIVATIONS_KEY` in `derived.txt`, so pulling new derivation logic automatically refreshes the cached pack on next launch without manual rebuild commands.
- Compiles the unified release CLI (`target\release\orpheus.exe` with `inspector,lua-mods`) and builds/injects the pure-Rust TLS relay (`owwfd_relay.dll`) if needed.
- Runs `check-runtime` preflight, starts the server on `127.0.0.1`, launches `Overwatch.exe` connected to your local server, and serves the live **Web 3D Scene Viewer** at `http://127.0.0.1:3726/`.
- Persists your profile, settings, cosmetics, and career stats under `%LOCALAPPDATA%\ORPHEUS\state`.

See the [Runtime data guide](data/README.md) for pure-Rust derivation cache details and troubleshooting.

### Native server on a private LAN

Run `orpheus serve` with `--host <ipv4>` (or `orpheus host`) to opt in to a specific
local RFC 1918 address. Replace `192.168.50.10` with the address assigned to
your LAN interface. Replace the two example paths with your runtime and state directories:

```powershell
orpheus serve --runtime 'C:\Path\To\Runtime' --data-dir 'C:\Path\To\State' --host 192.168.50.10 --log-level info
```

Without `--host`, the server still binds to `127.0.0.1`. Lobby, game UDP, stall
and RPC use the selected address; match referrals advertise the bound UDP
endpoint. The inspector stays on loopback. Wildcard and public binds are not
supported.

---

## Public Rust Tests (No Game Files Required)

Install **Git** and **stable Rust** (`>= 1.85.0`). On Windows, install the **x64 MSVC Build Tools** and **Windows SDK** for Rust's MSVC toolchain (`.cargo/config.toml` automatically enables `rust-lld.exe` parallel linking).

```powershell
git clone https://github.com/leafall903/ORPHEUS.git
cd ORPHEUS
cargo test --locked --workspace --all-targets
```

<details>
<summary>Optional Lua AI patrol override and additional CI checks</summary>

Build with `--features lua-debug` and pass `--ai-script <file>` to override StateScript bot patrol decisions with hot-reloadable Lua. The [contribution guide](CONTRIBUTING.md) covers Clippy, Inspector, Lua, MSRV, and shared StateScript contract checks in public CI.

</details>

---

## Current Status

| Area | Implemented (`rust`) | Next Steps |
| --- | --- | --- |
| **Login, Profiles & Gallery** | Native Battle.net RPC, JAM lobby, profile settings persistence (`profile-settings-v1`), career stats flush, and Hero Gallery loadout previews (including 23 NPC previews). | Expand lobby flows and polish Hero Gallery framing. |
| **Practice Range & 32-Hero Combat** | Bevy ECS simulates bots, projectiles, multi-capsule hurtboxes, barriers, deployables, On-Fire HUD, Killcam/POTG, voice/emote/wheel cues, and 32/32 generic retail hero startup & combat kits (including Reinhardt & Zarya tank/barrier/ground-wave foundations contributed by [memcpy](https://github.com/memorycpy)). | Continue live-client edge-case polish across all 32 heroes and multi-client matches. |
| **PvE & PvP Modes** | Unified data-driven matchmaking (`game_queues_174.json`: Practice Range, Quick Play, Vs AI, Competitive, all playable Arcade cards including 14 Junkenstein cards with celebration map variants, and Custom Games), pure-Rust `0x0D8` `game_params_174.json`, and composable PvP mode contracts (`pvp_mode.rs`: Escort, Assault, Hybrid, Control). | Expand live multi-player PvP/PvE match edge-case polish. |
| **Web 3D Viewer & Modding** | Embedded Web 3D Orbit/Top/Elevation Scene Viewer + Loopback Host Console (`debug_http/`), dual-collision compare API, room step-debugger, native OW1 Workshop (`orpheus-workshop`), and stacked Lua 5.4 Super-Mod ABI v3 (`orpheus-lua-mod` + `!skin <name>`). | Expand world-icon overlays and community Workshop/Mod examples. |

See the [architecture](docs/NATIVE_SERVER_ARCHITECTURE.md), [Lua Mod API](docs/LUA_MOD_API.md), [evidence and status](docs/STATE.md), [behavior contracts](docs/BEHAVIOR_CONTRACTS.md), and [roadmap](docs/ROADMAP.md).

---

## Architecture and Workspace Layout

```mermaid
flowchart LR
    Client["104319 client"] <--> Server["Native server / orpheus-wire"]
    Server --> ECS["Bevy ECS room simulation"]
    Runtime["Prepared runtime data"] --> Server
    ECS --> Collision["3D Collision & Hurtboxes"]
    ECS --> StateScript["StateScript VM"]
    ECS <--> LuaMod["Sandboxed Lua 5.4 Mod / Workshop VM"]
    ECS -.-> Inspector["Web 3D Scene Viewer & Live Inspector"]
```

| Path | Role |
| --- | --- |
| `rust/src/` (`orpheus`) | Single unified CLI (`orpheus`: `play`/`serve`/`host`/`join`/`proton`/`doctor`/`check-runtime`/`script-query`/`test-affected`), table-driven `LobbyRouter`, per-room OS threads (`orpheus-room-<id>`), replication, unified ECS combat (`game_combat/` + `SceneScriptWorld`), and Lua Mod host (`mod_script.rs`) |
| `rust/crates/casc/`, `stu/`, `assets/` | Pure-Rust 104319 CASC storage reader (`orpheus-casc`), STUv1/v2 decoder (`orpheus-stu`), and full 382-file runtime derivation (`game_queues_174.json`, `0x0D8` `game_params_174.json`, `pve_voice_174.json`, `npc_combat_profiles_174.json`, `.003` `entity_mirror_components`) & `ORPHEUS_DERIVATIONS_KEY` cache manager (`orpheus-assets`) |
| `rust/crates/core/`, `wire/`, `bnet/`, `content/` | Acyclic foundation & structured logger (`orpheus-core`, `ORPHEUS_LOG`/`--log-level`), JAM cipher/framing/handshake (`orpheus-wire`), local Battle.net RPC (`orpheus-bnet`), and catalogs/heroes/progression/bilingual `SkinResolver` (`orpheus-content`) |
| `rust/crates/lobby/` (`orpheus-lobby`) | Decoupled lobby session, `QueueCatalog`, accounts, collection, parties, ranked, custom rooms, templates, and match handoff (zero dependency on `sim`/`physics`/`statescript`/`inspector`) |
| `rust/crates/sim/`, `workshop/`, `lua-mod/` | Pure-data ECS components, `EntityRegistry`, & unified `EntityScriptHost` (`orpheus-sim`), native OW1 Workshop engine (`orpheus-workshop`), and sandboxed Lua 5.4 ABI v3 Super-Mod VM (`orpheus-lua-mod`) |
| `rust/crates/inspector/` (`orpheus-inspector`) | Optional decoupled loopback HTTP 3D Scene Viewer & Host Console API crate (`--features inspector`) |
| `rust/crates/physics/`, `collision/` | Unified 3D collision cache/ray/GJK solver (`orpheus-collision`), character mover/kinematics/posture, and `0x12` navigation chunk loader (`orpheus-physics`) |
| `rust/crates/statescript/` (`orpheus-statescript`) | Portable StateScript graph loader, lazy bytecode expression evaluator (`CompiledExpr`), codec tables, and decoupled VM core |
| `rust/crates/runtime/` (`orpheus-runtime`) | Runtime manifest inventory, preflight checks, and `prepare_server_runtime` CLI |
| `rust/crates/launcher/`, `relay/` | Cross-platform Overwatch 1.74 launcher (`orpheus-launcher`) and pure-Rust `cdylib` WFD TLS relay + Hero Gallery preview/roster DLL (`orpheus-relay` → `owwfd_relay.dll`, no runtime `cl.exe` required) |
| `assets/{mods,workshop,ai}/` | Bundled Layer 2 OW1 Workshop rulesets, Layer 3 Lua 5.4 Super-Mods, and Lua AI patrol scripts |
| `rust/assets/inspector/` | Zero-dependency Web 3D Orbit + Top/Elevation Scene Viewer frontend (`index.html`, `debug.js`, `debug.css`) |
| `fixtures/behavior/`, `docs/specs/`, `scripts/` | JSON behavior fixtures, protocol/replay specification texts (`docs/specs/`), `setup_and_play.ps1` one-click launcher, and cross-language verifier scripts |

## Contributing

- **Rust and protocol.** Extend shared hero abilities and StateScript delivery to clients. [Delivery coverage example (#166)](https://github.com/leafall903/ORPHEUS/issues/166)
- **Web 3D Viewer, Lua Mods & ECS.** Expand 3D visualization overlays, Workshop scripting hooks, and navigation building on [#62](https://github.com/leafall903/ORPHEUS/issues/62), [#63](https://github.com/leafall903/ORPHEUS/issues/63), and [#65](https://github.com/leafall903/ORPHEUS/issues/65).
- **Gameplay feedback.** Play Practice Range, Workshop mods, or Junkenstein's Revenge locally with build 104319 and report reproducible gameplay or protocol discrepancies. [Roadmap](docs/ROADMAP.md)

See the [contribution guide](CONTRIBUTING.md), browse [open issues](https://github.com/leafall903/ORPHEUS/issues?q=is%3Aissue+is%3Aopen), or join [Discord](https://discord.gg/tqukqjAk7).

## License & Credits

The source is [MIT-licensed](LICENSE). Upstream research and contributor credits — including [memcpy](https://github.com/memorycpy) (Reinhardt & Zarya mechanics, tank StateScript primitives, and lobby chat) — are documented in [CREDITS.md](CREDITS.md). ORPHEUS is an independent research and preservation project with no affiliation to Blizzard Entertainment. Never commit game clients, commercial assets, signing inputs, keys, credentials, or raw packet captures.
