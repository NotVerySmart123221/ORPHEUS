# Native Server Architecture & Migration Guide

Target build: **Overwatch 1 retail 1.74.0.0.104319**.
This document defines the Rust workspace boundaries, simulation authorities, scripting host, optional 3D inspector, and Python-to-Rust migration rules. Track current parity and test coverage in [STATE.md](STATE.md) and open milestones in [ROADMAP.md](ROADMAP.md).

---

## Rust Contribution Rules

1. **Dedicated server authority:** Rust owns sockets, encryption, protocol codecs, tick scheduling, lifetimes, collision queries, and command validation.
2. **One room authority & single StateScript host:** Keep bots (`BotState`), player bodies (`PlayerBodyState`), autonomous pets (`RoomPet`), deployables (`RoomDeployable`), physical projectiles, and Junkenstein gate/encounter state (`GateComponent`, `EncounterComponent`) natively inside `orpheus-sim`'s room-local `bevy_ecs::world::World` indexed by generation-safe `EntityRegistry` handles, driven through the workspace's sole production `impl World` host `RoomScriptWorld` (`rust/crates/sim/src/room_script_world/`) ([#65](https://github.com/leafall903/ORPHEUS/issues/65)).
3. **Data & script-driven gameplay:** Use authored StateScript graphs (`orpheus-statescript` under `rust/crates/statescript/`) and pure-Rust 104319 CASC derivations (`orpheus-assets`) for hero, NPC, voice, and mode logic. The server-owned patrol policy graph chooses the next route slot and wait duration. Rust owns pathfinding, steering, collision, and per-tick movement. The optional `lua-debug` feature enables local patrol overrides (`assets/ai/patrol.lua`).
4. **Fault isolation & dedicated per-room threads:** Each live match room owns a full-lifecycle OS thread (`orpheus-room-<id>` in `game_service/room_thread.rs`) with an independent 16 ms grid clock while the main UDP thread handles light routing, cipher ops, and immediate bare ACK. Errors and panics in one room retire only that room and revoke its links, leaving sibling rooms running (`fixtures/behavior/room-isolation-v1.json`).
5. **Non-intrusive diagnostics & structured logging:** The optional loopback web inspector crate (`orpheus-inspector`, enabled via `--features inspector`) reads bounded, tick-stamped projections off the simulation thread without mutating match state. Zero-dependency structured logging (`orpheus_core::log`, controlled via `ORPHEUS_LOG` or `--log-level`) governs server/room diagnostics.
6. **MSRV, portability, safety & quality gates:** Keep the workspace compiling cleanly on Rust **1.85.0**, enforce `#![forbid(unsafe_code)]` everywhere except `orpheus-launcher` and `orpheus-relay`, keep zero production `.unwrap()` calls and `< 1,500` lines per non-test `.rs` file with zero `*partN.rs` files (`rust/tests/code_quality_gates.rs`), and verify shared semantics via `fixtures/behavior/*.json` ([BEHAVIOR_CONTRACTS.md](BEHAVIOR_CONTRACTS.md)).

---

## Workspace Crates & Module Boundaries

The Cargo workspace separates 18 focused crates plus the root `orpheus` server/CLI crate (`Cargo.toml`):

| Crate | Path | Role |
| --- | --- | --- |
| `orpheus-core` | `rust/crates/core/` | Shared primitives, TCP framing helpers, zero-dependency structured logger (`ORPHEUS_LOG` / `--log-level`) |
| `orpheus-wire` | `rust/crates/wire/` | Bits, JAM cipher/framing/codecs, commands, game UDP framing |
| `orpheus-casc` | `rust/crates/casc/` | Pure-Rust Battle.net CASC/TACT archive reader |
| `orpheus-stu` | `rust/crates/stu/` | Pure-Rust Overwatch `104319` STU/TE binary deserializer |
| `orpheus-collision` | `rust/crates/collision/` | `.col`/`.rays.col` cache decoding, spatial triangle grid, static rays, GJK/EPA solver, navigation queries |
| `orpheus-runtime` | `rust/crates/runtime/` | Pack manifest validation, `--check-runtime`, `prepare_server_runtime` binary |
| `orpheus-assets` | `rust/crates/assets/` | Automatic pure-Rust 104319 CASC runtime pack deriver (381 derived files + `manifest.json`) |
| `orpheus-statescript` | `rust/crates/statescript/` | Portable StateScript graph loader, expression evaluator, codec tables, and decoupled VM core |
| `orpheus-physics` | `rust/crates/physics/` | Character mover, contact solver, and projectile flight physics |
| `orpheus-sim` | `rust/crates/sim/` | Pure-data Bevy ECS simulation core, 7-stage command-frame pipeline, combat/bots/PvE/PvP/replication runtime, `scene_assets`, `script_player`/`script_enemy`, and unified `RoomScriptWorld` (acyclic from lobby/bnet/casc/inspector/assets) |
| `orpheus-content` | `rust/crates/content/` | Retail catalog, hero/map/queue metadata, and asset lookup |
| `orpheus-bnet` | `rust/crates/bnet/` | Battle.net protobuf RPC & stall service |
| `orpheus-lobby` | `rust/crates/lobby/` | Accounts, collection, gallery, arcade, ranked, custom room, and lobby protocol services |
| `orpheus-workshop` | `rust/crates/workshop/` | Layer 2 native OW1 Workshop parser & deterministic 16 ms rule VM (Arrays, HUD Text, Chase Variables) |
| `orpheus-lua-mod` | `rust/crates/lua-mod/` | Layer 3 sandboxed Lua 5.4 Super-Mod VM (ABI v1–v3, 512 KiB cap, hot-reload) |
| `orpheus-inspector` | `rust/crates/inspector/` | Optional loopback HTTP 3D Scene Viewer & Host Console API (`--features inspector`) |
| `orpheus-launcher` | `rust/crates/launcher/` | Windows process launch, DLL injection, and 1 ms high-resolution timer guard |
| `orpheus-relay` | `rust/crates/relay/` | Pure-Rust `owwfd_relay.dll` TLS/lobby client relay & gallery preview policy |
| `orpheus-golden-trace` | `rust/crates/golden-trace/` | Streaming gameplay trace comparator |
| `orpheus` (root) | `rust/src/` | Thin server/CLI/UDP shell: unified `orpheus` CLI (`play`/`serve`/`host`/`join`/`proton`/`doctor`/`check-runtime`/`script-query`/`test-affected`), table-driven `LobbyRouter`, `game_connection`, `game_service` per-room OS threads, and inspector adapter |

Verify crate dependency boundaries and automated architectural guardrails at any time with:

```powershell
cargo test --locked --test code_quality_gates
cargo tree --locked -p orpheus-collision -p orpheus-runtime -p orpheus-statescript -p orpheus-sim -p orpheus-wire
```

### Modularized Subsystems inside `rust/crates/statescript/`, `rust/crates/sim/`, & `rust/src/`

- **`orpheus-statescript` (`rust/crates/statescript/`):** portable `script_graph`, `script_wire`, `script_codecs`, `script_expr/`, `script_entity_state`, `script_destination`, `script_modifiers`, `script_runtime`, `script_voice`, and `script_init/` VM core (`&mut dyn World` / `&mut dyn Context` de-monomorphized, 100% STU-field-driven with zero graph/node/hero allowlists; tested on Linux in `rust-portable-tests`).
- **`orpheus-sim` (`rust/crates/sim/src/`):** houses the full simulation runtime (`game_combat/`, `game_bots/`, `game_hitscan/`, `projectile_flight/`, `pve_encounter/`, `pvp_mode/`, `script_player/`, `script_enemy/`, `room_script_world/`, `scene_assets/`, `game_replication/`, `script_snapshot_wire/`) with zero dependency on `orpheus-lobby`, `orpheus-bnet`, `orpheus-casc`, `orpheus-inspector`, or `orpheus-assets`.
- **`game_service/` (`rust/src/game_service/`):** light UDP router, dedicated per-room OS threads (`orpheus-room-<id>`), input turn budgets, and room panic/fault retirement.

---

## Known Architectural Boundary Splits (Open Work)

| Current Gap | Impact | Tracked Issue |
| --- | --- | --- |
| Player bodies and Junkenstein gate and encounter state live under `RoomSimulation` ECS. StateScript selects Practice Range patrol decisions. Local Lua overrides support safe-boundary reload and rollback. | Closed in [#65](https://github.com/leafall903/ORPHEUS/issues/65) and [#120](https://github.com/leafall903/ORPHEUS/pull/120). | [#65](https://github.com/leafall903/ORPHEUS/issues/65) |
| Navigation relies on Practice Range map hints and Junkenstein searches rather than a general NavMesh. | Maps without cached nav data (e.g. King's Row) lack general AI pathfinding. | [#63](https://github.com/leafall903/ORPHEUS/issues/63) |
| Combat wall queries use legacy `CollisionScene` while movement uses `ContactWorld`. | Discrepancies between contact bounds and wall rays must be diagnosed via inspector before changing masks. | [#62](https://github.com/leafall903/ORPHEUS/issues/62) |

---

## Room Authority & Worker Scheduling

- **Peer scheduling:** `game_service` processes incoming commands round-robin (up to `16` poses/events per peer, `64` per event-loop turn; `96`-frame lead limit) to prevent one noisy peer from starving others.
- **Room ECS tick:** steps patrolling/pursuing bots via `BotQueries`, queries room-owned `PlayerBodyState` and `BotState` components directly for combat targets/hitscan/projectiles/defenders (with friendly and dead pass-through and hostile blocking), advances projectile flight, executes scheduled respawns, records rewind poses (`TargetHistory`), and prepares encrypted owner/observer deltas.
- **Room-owned player authority vs. per-peer `WorldDelivery` state:**
  - **`RoomSimulation` (`bevy_ecs`):** owns shared gameplay truth per active player body (`PlayerBodyState`): `BodyId` / `PlayerBodyHandle`, owner wire ID, team/slot/hero, `Mover` physics, rewind `TargetHistory`, `OwnerBodyRuntime` VM & `Vitals`, active `BioticField`s, admitted `launches`, and posed `hitscan` shots, plus `PlayerBodyEvent` observer create/retire notifications.
  - **Room-owned gate & encounter state (`game_combat/encounter.rs`):** `RoomSimulation` owns `GateComponent` (`JunkensteinGate`, `SpawnAnchors`, `GateRuntime` with `0CA7` VM & `GateHealth`/`GateDamageStage`) and `EncounterComponent` (`0C8C` mode VM, `SpawnSearches`, `EncounterPhase`, `boss_pause`) behind `GateHandle` / `encounter_entity`, preserving exact E1..E10 `step_encounter` VM order (with `InitFault` encounter retirement that keeps `GateComponent.definition` intact) and FT1 ECS handle validation in `finish_tick`.
  - **Generation-safe handles and lifecycle.** `next_player_generation(owner, floor)` reads the next candidate generation. `spawn_player_body` records the generation only on successful publication. Owner and wire histories survive switches, leaves, and reconnects. The room binds `(entity, generation)` inside `PlayerBodyHandle` and rejects stale generations.
  - **Body replacement.** The switch projects and encodes the candidate's initial owner and observer snapshots with the same datagram check used by delivery. A startup rejection keeps the current body and the controller stream. A successful room insertion commits the controller update and queues possession and retirement records.
  - **Practice Range actor selection.** Prepare each catalog body's static graph layout off the worker. The chosen runtime starts with the current spawn, admitted roster, and frozen spatial context. Each startup and both baseline checks run before the switch commits any room or delivery state.
  - **`WorldDelivery` / `BodyScript`:** stays per-peer and owns transport/projection concerns only — wire entity prerequisite tracking (`bodies`, `remote_players`, `bots`), delta/stream cursors (`BodyStream`), predicted projectile leases (`OwnerProjectiles`), and prediction `CorrectionHistory`.
- **Fault retirement:** all room ticks run inside typed error/panic guards (`panic=unwind`). On error or panic, only that room is retired (all seats/links detached and up to `64` bounded fault records stored for inspector viewing).

---

## Patrol policy and optional Lua host

- Each prepared room runs the bundled `patrol.statescript.json` policy in an isolated StateScript component. It receives spawn, release, and next-waypoint notifications and returns a wait or map route slot. The policy preserves the server's existing cadence and cyclic route selection.
- With `--features lua-debug` and `--ai-script <file>`, each room creates an isolated vendored Lua 5.4 VM (`mlua 0.11.6`, `StdLib::NONE`, `ChunkMode::Text`, empty `_ENV` table) with filesystem, sockets, dynamic libraries, and wall-clock time disabled.
- With `--features lua-mods` and repeatable `--mod-script <file>`, `orpheus-lua-mod` (`MOD_ABI_VERSION = 3`, backwards-compatible with v1/v2) hosts per-room sandboxed Lua 5.4 Super-Mod scripts (`StdLib::NONE`, 512 KiB heap cap, bounded instruction hooks, pure `math`/`vec3` helpers, and atomic `reload` rollback) composed cleanly above Layer 2 `orpheus-workshop` rules.
- `rust/src/ai_script.rs` defines the versioned `think(snapshot, events) -> commands` bridge (`AI_ABI_VERSION = 2`) with named, documented caps (`AI_MEMORY_LIMIT_BYTES` = 256 KiB, `AI_INSTRUCTION_HOOK_INTERVAL` = 64, `AI_INIT_HOOK_BUDGET` = 32 hooks, `AI_THINK_HOOK_BUDGET` = 64 hooks, `AI_MAX_SNAPSHOT_TARGETS` = 32, `AI_MAX_EVENTS_PER_TICK` = 16, `AI_MAX_COMMANDS_PER_TICK` = 8, `AI_MAX_WAIT_SECONDS` = 60.0) and raw-table validation returning deterministic `AiScriptError` values without panicking or hanging.
- `validate_player_body_handle` / `query_body_handle` reject stale, zero-generation, and unknown `BodyId` handles against `RoomSimulation`'s Stage 1 generation model without mutating ECS state, and Lua faults disable only the failing bot or faulted room while sibling rooms keep running.
- `rust/src/patrol_script.rs` dispatches both backends through the same wait and route-choice interface. `assets/ai/patrol.lua` is an example override. The Lua reload path validates replacements before installing them at a safe boundary. [#120](https://github.com/leafall903/ORPHEUS/pull/120)

---

## Live 3D Inspector (`--features inspector`) & Benchmarks

Disabled in default builds. Enable `--features inspector --debug-port 3726` to serve a loopback HTTP viewer (assets live under `rust/assets/inspector/`):
- Displays a read-only `48 x 32 x 48` m window of ground/hitscan triangle layers (`4,096` triangles max per sample), broad-phase contact bounds (`256` max), active actors, and fraction-limiting bot sweep clips.
- Shows worker tick timing histograms (`p95`/`p99` bin bounds and missed ticks) and up to `64` room retirement records without exposing credentials or local file paths.
- Exposes `timing.turn_work` with separate histograms for request handling, receive batches, and input processing. `poll_lateness_us` samples positive wake lateness after a timed poll. Use these alongside tick timing to distinguish work before simulation from delayed wakeups.
- Planned overlays (raycast/hitscan lines, AI navigation paths, and live StateScript state) are tracked in [#62](https://github.com/leafall903/ORPHEUS/issues/62).

### Multi-Map Packing & Two-Room Workload Benchmark

```powershell
# Prepare a unified runtime pack containing both Practice Range (0688) and Junkenstein (06C9)
cargo run --locked -p orpheus-runtime --bin prepare_server_runtime -- `
    --source 'C:\path\to\prepared-source' `
    --destination 'C:\path\to\unified-runtime' `
    --map 0688 --map 06C9 --game-graphs 'C:\path\to\tagged-graphs.json.gz'

# Two-room encrypted worker timing benchmark (default ports on server runs: TCP 3724, 1119/21119; UDP 3730)
$env:ORPHEUS_TIMING_BENCH_RUNTIME = 'C:\path\to\authorized-base-runtime'
$env:ORPHEUS_TIMING_BENCH_SECONDS = '60'
cargo test --locked --release --lib prepared_worker_timing_two_solo_rooms -- --ignored --nocapture
```

---

## Cutover & Provenance Rules

1. **Reference pinning:** Use the maintained Python server on `main` as a behavioral reference. Rust gameplay parity requires matching or exceeding the verified Python hero and mode coverage plus original-client validation on the audited public checkout. Compare both using identical prepared `104319` packs, collision caches, commands, and packet-loss schedules.
2. **Legacy path comments:** Older Rust modules occasionally cite `ow174/...` paths from Python `74f36cd`, which predate `main`'s reorganization into `src/ow174/`, `tests/public/`, and `tests/runtime/`. Inspect a separate `main` checkout (or `git show 74f36cd:<path>`) when cross-checking those notes.
