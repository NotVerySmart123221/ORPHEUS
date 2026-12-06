# Contributing to ORPHEUS (`rust`)

Contributors are welcome across Rust implementation, behavior contracts, collision and navigation research, and 104319 client testing. Check [open issues](https://github.com/leafall903/ORPHEUS/issues?q=is%3Aissue+is%3Aopen) for tasks and the [roadmap](docs/ROADMAP.md) for behaviors that still need verification.

- **`rust`:** Default branch and target for native Rust contributions.
- **`python`:** Archived Python reference server with reference tests, launchers, and data extractors.

---

## Development Setup

Install **Git**, **stable Rust** (`>= 1.85.0`) with `rustfmt` and `clippy`. On Windows, install **x64 MSVC Build Tools** and the **Windows SDK** for Rust's MSVC toolchain:

```powershell
git clone --branch rust https://github.com/leafall903/ORPHEUS.git
cd ORPHEUS
```

To inspect the Python reference, clone with `git clone --branch python https://github.com/leafall903/ORPHEUS.git`. Use `rust` as the base for Rust pull requests. [Branch guide](docs/BRANCH_TRANSITION.md)

---

## Public Source Checks (CI Gate)

Every PR targeting `rust` must keep formatting, the `default`, `inspector`, and `lua-debug` lanes, MSRV (`1.85.0`), portable Linux tests, and all shared contracts green:

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --features default -- -D warnings
cargo test --locked --workspace --all-targets --features default
cargo clippy --locked --workspace --all-targets --features inspector -- -D warnings
cargo test --locked --workspace --all-targets --features inspector
git diff --check
```

Optional local checks matching the other GitHub Actions lanes:

```powershell
# Opt-in Lua override
cargo test --locked -p orpheus --features lua-debug --lib

# MSRV check (if toolchain 1.85.0 is installed)
cargo +1.85.0 check --locked --workspace --all-targets --features inspector

# Portable crates, pure-Rust relay, & automated code-quality guardrails
cargo test --locked --test code_quality_gates
cargo test --locked -p orpheus-relay
cargo test --locked --all-targets -p orpheus-collision -p orpheus-golden-trace -p orpheus-runtime -p orpheus-statescript -p orpheus-wire
python -B -m unittest discover -s scripts/tests -p "test_*.py" -v
```

The Windows default lane runs the full workspace (including `code_quality_gates` enforcing `< 1,500`-line non-test `.rs` files, zero `*partN.rs`, zero production `.unwrap()`, strict crate DAG boundaries, `#![forbid(unsafe_code)]` outside `launcher`/`relay`, and valid relative Markdown links) and verifies that all named shared Rust contracts passed. The Inspector, `inspector,lua-mods`, and Lua debug lanes cover their optional features. Linux runs the portable crate checks and `code_quality_gates`. Public checks run on pull requests to `rust`. Use `ORPHEUS_LOG=debug` or `--log-level debug` for structured server/room diagnostics.

To compare local cross-language gameplay evidence, see [the trace format, command and synthetic example](docs/GOLDEN_COMPARISON.md).

---

## Prepared-Runtime Tests (`--ignored`)

Regressions that require a real 104319 runtime pack are marked `#[ignore]`. Pass your local pack path and run specific tests by name:

```powershell
$env:ORPHEUS_RUNTIME_DIR = 'C:\path\to\authorized-base-runtime'
$env:ORPHEUS_BNET_DESCRIPTORS = Join-Path $env:ORPHEUS_RUNTIME_DIR 'bnet/descriptors.pb'
cargo run --locked --bin orpheus -- check-runtime
cargo test --locked -p orpheus --lib prepared_worker_delivers -- --ignored
```

For two-room release timing benchmarks, see `docs/NATIVE_SERVER_ARCHITECTURE.md#two-room-headless-workload`.

---

## Architecture & Behavior Contract Guidelines

For a focused VM walkthrough, the pinned action regression and synthetic performance harness, see [StateScript development](docs/STATESCRIPT_DEVELOPMENT.md).

- **Respect workspace boundaries:** Keep `orpheus-wire`, `orpheus-collision`, and `orpheus-runtime` free of server/ECS/socket dependencies (`cargo tree --locked -p <crate>`).
- **Shared contracts:** Keep protocol, World-query, profile-settings, and VM semantics aligned with Python via `fixtures/behavior/*.json` ([docs/BEHAVIOR_CONTRACTS.md](docs/BEHAVIOR_CONTRACTS.md)).
- **Original-client observations:** Keep fixture/headless results clearly separate from live 1.74.0.0.104319 client testing ([gameplay report form](https://github.com/leafall903/ORPHEUS/issues/new?template=gameplay-verification.yml)).
- **Pull requests & security:** Open PRs from a topic branch against `rust`, use [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/), disclose AI assistance (`Assisted-by:`), and never commit game binaries, keys, dumps, or private logs.
