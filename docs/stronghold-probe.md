# One Keychain unlock for maiTerm credentials

2026-12-13 · **No-go for Tauri Stronghold snapshots as tested.** Keep the
shared Rust credential API plan. Retain the existing keyring backend while
evaluating storage. No production data or signing configuration changed.

## What worked

The [probe](../scripts/stronghold-probe.rs) started 11 threads together, one
per synthetic MCP record (10 OAuth-shaped placeholders and one token).
A process-local `OnceLock<Result<…>>` shared both successful and failed opens.
The single read comes from this coordination. Stronghold itself does not
manage the OS keyring or combine simultaneous opens.

Two hardened Developer ID executables used the same test identifier and
different teams (ENAGIC and Flexmark). They used a unique synthetic service
in the login Keychain. No existing maiTerm item was read or migrated.

| macOS scenario | Explicit keyring reads | Observation |
| --- | ---: | --- |
| Fresh profile, 11 callers | 1 miss | One create, 11 records verified, UI disabled |
| Same signer in a new process | 1 | 11 verified, no prompt with UI enabled |
| New signer, interaction disabled | 1 | All 11 stopped on the shared error |
| New signer, interaction enabled | 1 attempted | One additional SecurityAgent window in 6.5 seconds, then test terminated |

Reads count calls to `Entry::get_secret`, excluding cleanup. The interrupted
attempt reached the prompt before the process could print its final counter.
The window remained visible after process exit. The operator later reported
approving the prompt for the second executable (`replacement`). The probe
did not receive that result. This does not test Always Allow persistence,
count further prompts after approval, or eliminate one-time reads of old
items during migration.

## Why hold adoption

On Apple silicon, the release probe with a 423-byte compressed snapshot took
1.080 s to read the key and verify 11 records on restart, peaking at 524 MiB
resident. A first save took 1.079 s and the creating process peaked at
528 MiB. Across 51 opens **without** the keyring, the median was 1.002 s
and p95 was 1.012 s. The wrong key failed. A debug save and reopen took
38.6 s and 39.1 s respectively. These are standalone measurements, not
whole-app startup or steady-state memory. The placeholders compress well.

The [Rust wrapper](https://docs.rs/tauri-plugin-stronghold/2.3.2/tauri_plugin_stronghold/stronghold/struct.Stronghold.html)
worked without registering a Tauri plugin or exposing any webview commands.
Disabling its optional password hashing still leaves the file format's scrypt
step. In the resolved sources, `iota_stronghold` calls `snapshot::encrypt_file`
in `src/types/snapshot.rs`. The engine's `src/snapshot/logic.rs` uses the
default work factor and reserves changing it for tests. The measured cost
would recur on each durable save, including rotating OAuth refreshes.
Caching an open vault only removes repeat opens. Revisit if upstream offers
a supported fast path for random keys, or compare another maintained backend
under the same workload. Do not lower the work factor in production.

## Compatibility and maintenance

- On a copy of maiTerm's manifest and lockfile, plugin 2.3.2 with default
  features off added 86 locked package versions and removed none. It kept
  Tauri 2.11.3. Plugin 2.4.0 requires Tauri 2.12 or later and resolved to
  2.13.1 here (186 added, 110 removed). Counts include platform-specific
  packages. Neither dependency was added to the app.
- The local crates.io index showed plugin releases in August and September
  2026. Both versions resolved to IOTA Stronghold 2.1.0, engine 2.0.1 and
  runtime 2.0.1, whose latest stable releases in the index were May 2024.
  Track the engine separately from the wrapper.
- Linux ARM64 passed build, save, restart, read and cleanup with a disposable
  GNOME Keyring over D-Bus. Windows x64 MSVC passed `cargo check`. A Windows
  x64 GNU executable linked after compiling the bundled libsodium source with
  the matching MinGW compiler and setting `SODIUM_LIB_DIR`. The prebuilt
  archive required an unavailable `memset_explicit` on Debian Bookworm.
  No native Windows runtime or full application build was tested.

## Reproduce in an empty temporary directory

Copy the probe to `src/main.rs` and seed `Cargo.lock` from the app lockfile.
Use this standalone `Cargo.toml` and verify the resolved versions before
comparing measurements.

```toml
[package]
name = "maiterm-stronghold-probe"
version = "0.0.0"
edition = "2021"
publish = false

[dependencies]
tauri-plugin-stronghold = { version = "=2.3.2", default-features = false }
keyring = "=4.2.0"
```

Build with `cargo build --release`. Use only synthetic data. On macOS sign
the executable with a dedicated test identifier before creating the item.
Use one fresh 16-digit random hex profile for all commands in a run.
Run `seed PROFILE`, then `open PROFILE` in another process and `bench PROFILE`
for the keyring-free timings. Use `/usr/bin/time -l` on macOS for peak RSS.
Only `interactive PROFILE` enables macOS dialogs. To count a signer change,
use a second signed copy for that step and dismiss the test prompt with Deny.
Run `clean PROFILE` with the original signer to delete the synthetic item
and check its absence before discarding the test directory.
