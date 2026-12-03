# Linux Proton relay helper (`orpheus_proton`)

`orpheus_proton` is a manual Linux CLI helper that resolves the active Proton runtime, `WINEPREFIX`, and Wine sync flags (`WINEFSYNC`, `WINEESYNC`, `WINE_NTSYNC`, `PROTON_ENABLE_NTSYNC`, `WINEFUTEX2`) from a running game process and invokes a small x64 Windows helper (`owwfd_inject.exe`) inside that Wine session.

This is a single-shot developer CLI, not a background daemon or one-click launcher. Keep compiled `.exe`/`.dll` binaries, game installations, runtime packs, and local logs out of Git.

## Prerequisites

| Requirement | Version / Notes | Check command |
| --- | --- | --- |
| Rust toolchain | `>= 1.85.0` | `rustc --version` |
| MinGW-w64 C++ (Linux) | x86_64 target for `owwfd_inject.exe` and `owwfd_relay.dll` | `x86_64-w64-mingw32-g++ --version` |
| Steam + Proton | Verified to main-menu login on Proton 10.0, 11.0, Experimental, Hotfix | Steam compatibility settings |
| Retail client & relay DLL | Build `1.74.0.0.104319` + local x64 `owwfd_relay.dll` built from `relay/owwfd_relay.cpp` | Local runtime directory |

## Build

### 1. Build the Linux host binary (`orpheus_proton`)

Verified on Linux:

```sh
cargo build --locked --bin orpheus_proton
```

### 2. Build the x64 Windows/Wine helper (`owwfd_inject.exe`)

- **Linux (MinGW-w64 — verified):**

  ```sh
  x86_64-w64-mingw32-g++ -O2 -Wall -Wextra -municode -static \
    -o /path/outside/repo/owwfd_inject.exe relay/owwfd_inject.cpp
  ```

  `-static` is required so MinGW does not leave a runtime dependency on `libwinpthread-1.dll` inside Wine (without it, Wine exits with code `53`).

- **Windows (MSVC x64 Native Tools Command Prompt — not verified on a Windows host):**

  ```bat
  cl /nologo /O2 /W3 /EHsc /DUNICODE /D_UNICODE relay\owwfd_inject.cpp /Fe:owwfd_inject.exe
  ```

Place `owwfd_inject.exe` outside version control and pass its path with `--inject-exe` or `ORPHEUS_INJECT_EXE`.

### 3. Build the x64 relay DLL (`owwfd_relay.dll`)

- **Linux (MinGW-w64 — verified to compile and reach main-menu login under Proton):**

  ```sh
  x86_64-w64-mingw32-g++ -O2 -Wall -Wextra -shared -static \
    -o /path/outside/repo/owwfd_relay.dll relay/owwfd_relay.cpp -lws2_32
  ```

  Run from the repository root so `relay/gallery_roster.h` and `relay/gallery_preview.h` resolve alongside `relay/owwfd_relay.cpp`. `-lws2_32` links Winsock2, and `-static` avoids missing MinGW runtime DLLs (`libwinpthread-1.dll`, `libgcc_s_seh-1.dll`, `libstdc++-6.dll`) inside Wine.

- **Windows (MSVC x64 Native Tools Command Prompt — not verified on a Windows host after the MinGW/Wine changes):**

  ```bat
  relay\build.bat
  ```

Place `owwfd_relay.dll` outside version control and pass its path with `--relay-dll`.

## Step-by-step usage

1. Start the native Rust server (`orpheus_server`) and launch Overwatch `1.74.0.0.104319` under Steam/Proton with `--BNetServer=127.0.0.1:1119` until the login screen appears.

2. List matching Windows processes in the active Proton session:

   ```sh
   cargo run --locked --bin orpheus_proton -- \
     --list --inject-exe /path/to/owwfd_inject.exe
   ```

   Expect one line per matching process:

   ```text
   win_pid=316	creation_time=134398083798092920	path=Z:\path\to\Overwatch\_retail_\Overwatch.exe
   ```

   If multiple Linux `Overwatch.exe` processes exist, pass `--runtime-pid <linux-pid>` to choose which process supplies `WINEPREFIX`, Proton tool, and Wine sync flags.

3. Inject explicitly using the exact `win_pid`, `creation_time`, and `path` printed by `--list`:

   ```sh
   cargo run --locked --bin orpheus_proton -- \
     --inject-exe /path/to/owwfd_inject.exe \
     --relay-dll /path/to/owwfd_relay.dll \
     --win-pid 316 \
     --creation-time 134398083798092920 \
     --game-exe 'Z:\path\to\Overwatch\_retail_\Overwatch.exe'
   ```

   Confirm that stdout reports:

   ```text
   Loaded Z:\path\to\owwfd_relay.dll into win_pid=316 at base=0x... (target process alive at check; verify relay readiness in game/logs).
   ```

   - Omit `--start-worker` for `owwfd_relay.dll` built from `rust` `relay/owwfd_relay.cpp` (where `worker` is `static` and starts from `DllMain`). Pass `--start-worker` only for a separate relay DLL build that exports `worker` (such as builds from `main` PR #22) if Wine's loader lock delays the `DllMain` thread.
   - **DLL load vs. working connection:** exit code `0` and the `Loaded ...` line confirm that the DLL was found loaded in the bound process, which was alive at the final check. If the DLL was already loaded, the helper does not call `LoadLibraryW` again. This does **not** prove that the relay installed its socket hooks or connected to `orpheus_server`. Confirm relay readiness separately by checking `log/wfd.log` relative to the DLL directory for hook/swap entries and by logging into the main menu in-game. For a non-default `ORPHEUS_RELAY_RPC_PORT`, the log is `log/wfd-<port>.log`. Logs are appended, so check the current process's startup entry rather than relying on old entries. In the tested setup (MinGW relay from PR #209 on `Proton 10.0`, `11.0`, `Experimental`, and `Hotfix`), `gallery_preview` logged `error=87`; main-menu login still succeeded. Other Proton versions and environments were not verified.

## CLI reference

| Option | Required | Description |
| --- | --- | --- |
| `--list` | One of `--list` or inject args | Enumerate matching Windows processes (`win_pid`, `creation_time`, `path`). |
| `--inject-exe <path>` | Yes (or `ORPHEUS_INJECT_EXE`) | Path to x64 `owwfd_inject.exe`. |
| `--relay-dll <path>` | Inject mode (default `relay/owwfd_relay.dll`) | Path to x64 `owwfd_relay.dll`. |
| `--runtime-pid <pid>` | Optional | Linux PID used **only** to resolve `WINEPREFIX`, Proton tool, and sync env. |
| `--win-pid <pid>` | Inject mode | Explicit Windows PID from `--list`. |
| `--creation-time <u64>` | Inject mode | Exact Windows `FILETIME` creation timestamp from `--list`. |
| `--game-exe <win-path>` | Inject mode | Expected full Windows executable path from `--list`. |
| `--exe-name <name>` | Optional (default `Overwatch.exe`) | Process name filter for `--list` and Linux PID scan. |
| `--timeout <secs>` | Optional (default `30.0`) | Positive decimal loader wait in seconds, rounded up to milliseconds (maximum `4294967.294`); scientific notation exponents must fit a signed 32-bit integer. The Wine subprocess wait deadline includes a two-second grace period. The wait deadline also applies to `--list`, but does not bound output collection if a descendant inherits a pipe. |
| `--start-worker` | Optional | Also start exported `worker()` via remote thread after `LoadLibraryW`. |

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
| Wine exits with code `53` | `owwfd_inject.exe` was linked dynamically against `libwinpthread-1.dll` | Rebuild with `-static` as shown in Build step 2. |
| `none of the STEAM_COMPAT_TOOL_PATHS candidates are mapped` | Target PID is not running under any listed Proton tool or `/proc/<pid>/maps` is unreadable | Verify `--runtime-pid` points to the live `Overwatch.exe` process. |
| `creation time ... does not match expected` | Original process exited and Windows/Wine reused its PID | Re-run `--list` and pass the new process identity. |
| `export 'worker' not found in relay DLL` | `--start-worker` passed with `rust` `owwfd_relay.dll` (whose `worker` is `static`) | Re-run without `--start-worker`. |
| `gallery_preview` logs `error=87` in `wfd.log` | Observed in the tested setup (MinGW relay from PR #209 on `Proton 10.0`, `11.0`, `Experimental`, and `Hotfix`) when `VirtualProtect` failed with `ERROR_INVALID_PARAMETER` | Main-menu login still succeeded in that setup; `gallery_preview` did not install there. Other Proton versions and environments were not verified. |
| `timed out; outcome unknown` (exit `3`) | Loader thread did not finish before deadline | Do not retry automatically; check `wfd.log` or restart the game client cleanly. |

## Scope, verification status, and known risks

- **Manual selection only:** `--runtime-pid` resolves the Wine environment only and does not assert Linux-to-Windows PID identity.
- **Verified in isolated Wine prefixes (`owwfd_inject.exe`):** `Proton 10.0` (`proton-10.0-4b`) and `Proton 11.0` (`proton-11.0-2e-x86_64`), including live PID-reuse rejection via `creation_time`.
- **Verified live with current `rust` `relay/owwfd_relay.cpp` (MinGW-w64 build, PR #209):** manual login to the main menu (`1.74.0.0.104319`, `enUS`, native `orpheus_server`) on `Proton 10.0`, `Proton 11.0`, `Proton Experimental`, and `Proton Hotfix` **without `--start-worker`**. The runtime directory used for this matrix was a diagnostic copy with an unverified manifest; full in-match gameplay was not verified as part of this matrix, and `gallery_preview` returned `error=87`.
- **Earlier verification with a different relay build:** an earlier check reached main-menu login on `Proton 10.0`, `Proton 11.0`, `Proton Experimental`, and `Proton Hotfix` with `--start-worker` (plus `Proton Experimental` without `--start-worker`) using a separate relay DLL build that exported `worker`. Treat that result separately from the current `rust` MinGW relay build.
- **Observed limitation in the tested setup:** the MinGW relay from PR #209 on `Proton 10.0`, `11.0`, `Experimental`, and `Hotfix` logged `gallery_preview` `error=87`; main-menu login still succeeded, while `gallery_preview` did not install in those runs. The NPC roster extension is only attempted after preview installation succeeds, so it was not installed in those runs either. Other Proton versions and environments were not verified.
- **Open residual risks (not resolved):**
  - *Wine heap address gap:* `inHeap()` does not admit addresses from `0x80000000` inclusive to `0x10000000000` exclusive, including for scanning and outbound-buffer checks. Relevant Wine allocations in this range have not been observed in the tested runs.
  - *Object lifecycle races in the scanner:* on non-MSVC builds, scanner probes use `ReadProcessMemory`/`WriteProcessMemory` to handle inaccessible memory without directly dereferencing it. This does not protect every relay memory access or make the read-verify-write sequence atomic with respect to game threads mutating or freeing socket/stream objects.
  - *Partial network hook installation:* if only a subset of hooks installs or another hook fails at runtime, there is no atomic rollback or unified degradation signal.
- **Not verified:** Windows MSVC compilation or runtime of updated `relay/owwfd_relay.cpp` (`relay/build.bat`), Windows MSVC build of `relay/owwfd_inject.cpp`, Steam Deck / SteamOS, `GE-Proton`, `CachyOS Proton`, non-default container-isolated Steam runtimes, other relay builds, and full gameplay acceptance under Proton.
