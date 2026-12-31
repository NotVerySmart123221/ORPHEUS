# Linux Proton relay helper (`orpheus proton`)

`orpheus proton` is a manual Linux CLI helper that resolves the active Proton runtime, `WINEPREFIX`, and Wine sync flags (`WINEFSYNC`, `WINEESYNC`, `WINE_NTSYNC`, `PROTON_ENABLE_NTSYNC`, `WINEFUTEX2`) from a running game process and invokes a small x64 Windows helper (`owwfd_inject.exe`) inside that Wine session.

This is a single-shot developer CLI, not a background daemon or one-click launcher. Keep compiled `.exe`/`.dll` binaries, game installations, runtime packs, and local logs out of Git.

## Prerequisites

| Requirement | Version / Notes | Check command |
| --- | --- | --- |
| Rust toolchain | `>= 1.85.0` | `rustc --version` |
| MinGW-w64 (Linux) | x86_64 cross-linker for `owwfd_inject.exe` and `owwfd_relay.dll` | `x86_64-w64-mingw32-gcc --version` |
| Steam + Proton | Verified to main-menu login on Proton 10.0, 11.0, Experimental, Hotfix | Steam compatibility settings |
| Retail client & relay DLL | Build `1.74.0.0.104319` + local x64 `owwfd_relay.dll` built from `orpheus-relay` (`rust/crates/relay`) | Local runtime directory |

## Build

### 1. Build the Linux host binary (`orpheus`)

Verified on Linux:

```sh
cargo build --locked --bin orpheus
```

### 2. Build the injector and the relay DLL

Both are pure Rust: `owwfd_inject.exe` comes from `orpheus-launcher` (`rust/crates/launcher`) and `owwfd_relay.dll` from `orpheus-relay` (`rust/crates/relay`).

```sh
rustup target add x86_64-pc-windows-gnu
cargo build --locked --release -p orpheus-launcher -p orpheus-relay --target x86_64-pc-windows-gnu
# Output: target/x86_64-pc-windows-gnu/release/owwfd_inject.exe
#         target/x86_64-pc-windows-gnu/release/owwfd_relay.dll
```

`orpheus proton` looks for both files there when it runs from the repository root. To use other copies, pass `--inject-exe` and `--relay-dll`.

## Step-by-step usage

1. Start the native Rust server (`orpheus serve`) and launch Overwatch `1.74.0.0.104319` under Steam/Proton with `--BNetServer=127.0.0.1:1119` until the login screen appears.

2. List matching Windows processes in the active Proton session:

   ```sh
   cargo run --locked --bin orpheus -- proton --list
   ```

   Expect one line per matching process:

   ```text
   win_pid=316	creation_time=134398083798092920	path=Z:\path\to\Overwatch\_retail_\Overwatch.exe
   ```

   If multiple Linux `Overwatch.exe` processes exist, pass `--runtime-pid <linux-pid>` to choose which process supplies `WINEPREFIX`, Proton tool, and Wine sync flags.

3. Inject explicitly using the exact `win_pid`, `creation_time`, and `path` printed by `--list`:

   ```sh
   cargo run --locked --bin orpheus -- proton \
     --win-pid 316 \
     --creation-time 134398083798092920 \
     --game-exe 'Z:\path\to\Overwatch\_retail_\Overwatch.exe'
   ```

   Confirm that stdout reports:

   ```text
   Loaded Z:\path\to\owwfd_relay.dll into win_pid=316 at base=0x... (target process alive at check; verify relay readiness in game/logs).
   ```

   - **DLL load vs. working connection:** exit code `0` and the `Loaded ...` line confirm that the DLL was found loaded in the bound process, which was alive at the final check. If the DLL was already loaded, the helper does not call `LoadLibraryW` again. This does **not** prove that the relay installed its socket hooks or connected to `orpheus_server`. Confirm relay readiness separately by checking `log/wfd.log` relative to the DLL directory for hook/swap entries and by logging into the main menu in-game. For a non-default `ORPHEUS_RELAY_RPC_PORT`, the log is `log/wfd-<port>.log`. Logs are appended, so check the current process's startup entry rather than relying on old entries.

## CLI reference

| Option | Required | Description |
| --- | --- | --- |
| `--list` | One of `--list` or inject args | Enumerate matching Windows processes (`win_pid`, `creation_time`, `path`). |
| `--inject-exe <path>` | Optional (default `ORPHEUS_INJECT_EXE`, then `target/x86_64-pc-windows-gnu/release/owwfd_inject.exe`) | Path to x64 `owwfd_inject.exe`. |
| `--relay-dll <path>` | Optional (default `target/x86_64-pc-windows-gnu/release/owwfd_relay.dll`) | Path to x64 `owwfd_relay.dll`. |
| `--runtime-pid <pid>` | Optional | Linux PID used **only** to resolve `WINEPREFIX`, Proton tool, and sync env. |
| `--win-pid <pid>` | Inject mode | Explicit Windows PID from `--list`. |
| `--creation-time <u64>` | Inject mode | Exact Windows `FILETIME` creation timestamp from `--list`. |
| `--game-exe <win-path>` | Inject mode | Expected full Windows executable path from `--list`. |
| `--exe-name <name>` | Optional (default `Overwatch.exe`) | Process name filter for `--list` and Linux PID scan. |
| `--timeout <secs>` | Optional (default `30.0`) | Positive decimal loader wait in seconds, rounded up to milliseconds (maximum `4294967.294`); scientific notation exponents must fit a signed 32-bit integer. The Wine subprocess wait deadline includes a two-second grace period. The wait deadline also applies to `--list`, but does not bound output collection if a descendant inherits a pipe. |

### Exit codes

- `0`: `--list` succeeded with all candidates readable, or DLL loaded into the bound process.
- `1`: Runtime resolution, process binding, or DLL load failed (or `--list` found no matches / unreadable candidates).
- `2`: Invalid or missing CLI arguments.
- `3`: Injection outcome unknown after the Wine subprocess times out, terminates without an exit code, or cannot be waited for, or after the helper reports a remote thread wait failure. Do not retry automatically. The helper retains the remote path buffer on loader wait failure; the host leaves the existing Wine session and `wineserver` untouched. A `--list` timeout or wait failure exits `1` instead.

Other Wine/helper exit codes are passed through when available. After the subprocess exits, output collection can still block if a descendant keeps stdout or stderr open; the wait deadline does not cover this case.

## Isolated Wine verification (no game or user prefix)

Verify `owwfd_inject.exe` in a disposable prefix without touching an existing game or Steam prefix:

```sh
TMP=$(mktemp -d)
WINEPREFIX="$TMP/pfx" HOME="$TMP/home" WINEFSYNC=1 \
  "/path/to/Proton/files/bin/wine" "Z:/path/to/owwfd_inject.exe" \
  --list --exe-name owwfd_inject.exe
rm -rf "$TMP"
```

Confirm exit code `0` and output containing `win_pid=`, `creation_time=`, and `path=`.

## Troubleshooting

| Symptom | Cause | Action |
| --- | --- | --- |
| `none of the STEAM_COMPAT_TOOL_PATHS candidates are mapped` | Target PID is not running under any listed Proton tool or `/proc/<pid>/maps` is unreadable | Verify `--runtime-pid` points to the live `Overwatch.exe` process. |
| `creation time ... does not match expected` | Original process exited and Windows/Wine reused its PID | Re-run `--list` and pass the new process identity. |
| `gallery_preview` logs `error=87` in `wfd.log` | Seen with the retired C++ relay (PR #209), whose `VirtualProtect` call failed with `ERROR_INVALID_PARAMETER` | Use the Rust relay. On `Proton 11.0` it falls back to `PAGE_EXECUTE_WRITECOPY` and logs `NPC preview resources installed`. |
| `timed out; outcome unknown` (exit `3`) | Loader thread did not finish before deadline | Do not retry automatically; check `wfd.log` or restart the game client cleanly. |

## Scope, verification status, and known risks

- **Manual selection only:** `--runtime-pid` resolves the Wine environment only and does not assert Linux-to-Windows PID identity.
- **Verified in an isolated Wine prefix (Rust `owwfd_inject.exe`, `Proton 11.0`, stand-in process instead of the game):** listing, loading `owwfd_relay.dll`, a repeated run on a loaded DLL, refusal of a wrong creation time or image path, a DLL that refuses to load (exit `1`), and a loader timeout (exit `3`).
- **Verified live with the Rust injector and relay (`Proton 11.0`, `1.74.0.0.104319`):** `orpheus proton` loaded the relay on the first attempt, the client logged in to the main menu, and a short play session worked. The relay log shows `guard-primary` and the `gallery_preview` patches installed. The Hero Gallery was not checked on screen.
- **Verified live with the retired C++ injector and relay (PR #209):** manual login to the main menu on `Proton 10.0`, `Proton 11.0`, `Proton Experimental`, and `Proton Hotfix`.
- **Retired C++ relay only:** `gallery_preview` failed with `error=87` on all four Proton versions above.
- **Open residual risks (not resolved):**
  - *Wine heap address gap:* `inHeap()` does not admit addresses from `0x80000000` inclusive to `0x10000000000` exclusive, including for scanning and outbound-buffer checks. Relevant Wine allocations in this range have not been observed in the tested runs.
  - *Object lifecycle races in the scanner:* on non-MSVC builds, scanner probes use `ReadProcessMemory`/`WriteProcessMemory` to handle inaccessible memory without directly dereferencing it. This does not protect every relay memory access or make the read-verify-write sequence atomic with respect to game threads mutating or freeing socket/stream objects.
  - *Partial network hook installation:* if only a subset of hooks installs or another hook fails at runtime, there is no atomic rollback or unified degradation signal.
- **Not verified:** the Rust injector and relay on Proton versions other than `11.0`, Steam Deck / SteamOS, `GE-Proton`, `CachyOS Proton`, non-default container-isolated Steam runtimes, and full matches under Proton.
