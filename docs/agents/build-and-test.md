# Build and test

Use rustup with the [pinned compiler](../../rust-toolchain.toml) and Visual Studio C++ Build Tools with a Windows SDK.
From the checkout root in PowerShell, the last command exercises an in-memory search without installing a plugin.

```powershell
rustup show active-toolchain
./build.ps1
./build.ps1 check
./build.ps1 cargo test --locked --manifest-path plugins/rust-search/Cargo.toml --profile bench --bin rs tests::bench_exclusions_over_1_5m_names_six_folders_deep '--' --exact --ignored --nocapture
```

## The build entry and the network cache

[build.ps1](../../build.ps1) (or [build.sh](../../build.sh) from Git Bash) is the way to build, check and test WinRust and its tools.
`build.ps1 cargo <arguments>` runs any cargo command the same way. Every script calls cargo through `Invoke-WinRustCargo` in
[build-env.ps1](../../scripts/build-env.ps1). Without CargoTools, as in [CI](../../.github/workflows/build.yml), that is plain cargo.
With CargoTools it applies the [session setup](../../scripts/enter-fleet.ps1) to that one call, so that every compile goes through the
network sccache and finds what the other PCs built. sccache compares the compiler's arguments and the `CARGO_` variables, so:

- the linker is `rust-lld` on every x64 PC, and CargoTools' own switches (`CARGO_USE_LLD` and others) are hidden from cargo;
- the crates live in `%LOCALAPPDATA%\WinRust-build\cargo-home`, which holds no `config.toml`. A PC's own one outranks this repository:
  on one PC it turned `profile.release` to `panic = "abort"`, which the search service must not have, and dropped the static CRT.

Measured on two PCs with `cargo build -p winrust-bench` and an empty local cache: 0 of 44 crates came from the network before, 43 after
(63 s in place of 275 s on the slower one). Keep the target folder inside the checkout: a path outside it goes into the keys of crates that
read `OUT_DIR`. An empty variable counts as well, so a switch must be removed, not blanked.

`build.ps1 cache` says whether the network cache is in use, and each run ends with the number of crates it reused from there.
When the store does not answer, the build warns and goes on with the local cache.
The [tests](../../scripts/build-env.Tests.ps1) (`Invoke-Pester ./scripts/build-env.Tests.ps1`) need neither CargoTools nor a store.

## Windows fleet builds

### Offload one package from a trusted Windows checkout

Use PowerShell 7.4 or later on both ends and Windows OpenSSH. Review the committed source first. Build scripts and tests
run as the remote account. Configure trusted workers with verified SSH host keys, CargoTools
0.9.2 or newer, an initialized queue, the pinned compiler, MSVC and cached dependencies.
Substitute the SSH alias, computer name and minimum available GiB. Add one entry per worker
in preference order. Reserve more memory for machines running shared services.

```powershell
git config --local --add winrust.worker 'builder-usb=builder,12'
pwsh -NoProfile -File ./scripts/check.ps1 -Fleet -p winrust-bench
Invoke-Pester ./scripts/fleet-check.Tests.ps1
```

[check.ps1](../../scripts/check.ps1) runs [placement](../../scripts/fleet-check.ps1) only with
`-Fleet`. It requires a clean checkout, sends a Git archive of HEAD and verifies SHA-256 before
extracting into a fresh directory. Ignored inputs, nested repositories, uncommitted edits and
packaging are outside this mode. Both strict Clippy and standard tests must pass. Use the regular
workspace and search checks below for full validation. CI and Git Guard keep their existing calls.

The first matching idle worker needs CPU load at most 50%, its configured available RAM,
two more GiB than that in commit headroom and 10 GiB free on both user and cache volumes.
Missing counters, build processes and queue tickets block placement. A worker already building
or running an Actions job returns only its hostname and busy count to avoid loading CargoTools
for a rejection. A confirmed running build skips later aliases for that computer during this
selection only. Connection failures, identity mismatches and insufficient memory leave alternative
routes available. An idle worker measures all counters and checks the process list again after setup.

The probe checks disk space and queue tickets under the worker's CargoTools cache root.
It uses `CARGOTOOLS_CACHE_ROOT` first and considers `PCAI_CACHE_ROOT` only if the first is unset
or empty. If the chosen directory is absent, CargoTools falls back to the machine configuration.
Use absolute local drive paths without wildcards. A missing ticket directory blocks placement.
The [queue and route tests](../../scripts/fleet-check.Tests.ps1) use local fixtures.

The worker checks again under an exclusive user lock before each phase. It limits Cargo, CMake and tests to two jobs,
uses one CargoTools slot and builds offline. Provision missing locked crates separately.
A busy pool returns a failure without a local compile. A transfer, admission or build error
after selection stops the run. Check the printed job ID on that worker before retrying.

The worker keeps a private target and per-job logs in `~/.local/state/WinRust/checks`.
A failed or interrupted job can leave its job directory there and its ZIP in the worker home.
Inspect logs, outstanding processes and tickets before retiring inputs. Never share the
writable target over a network. Remove local routing with `git config --local --unset-all winrust.worker`.
The [Pester checks](../../scripts/fleet-check.Tests.ps1) exercise admission and fallback without a live worker.

### Local session

`build.ps1` needs none of this. To call cargo directly in a shell of your own, run the [session setup](../../scripts/enter-fleet.ps1)
first, in a fresh `pwsh -NoProfile` with CargoTools (tested with 0.9.2). Close that shell to discard its environment.

```powershell
./scripts/enter-fleet.ps1 -Jobs 8
Get-SccacheRemoteStatus | Select-Object Configured, StoreReachable, ExpectedLevels
sccache --show-stats
```

Omit `-Jobs` on shared or memory-constrained hosts to retain the host limit. CargoTools discovers the cache roots,
MSVC and sccache backend. Check the actual server's cache levels and error counters before and after a build.
When working offline, use a fresh shell with the ordinary rustup proxy and cached crates.
Keep credentials, cache addresses and host paths outside this repository.

The session puts the rustup Cargo proxy first because [packaging](../../scripts/build-plugins.ps1) parses JSON
and validates paths from [the payload list](../../payload.txt). It clears target directory environment overrides,
disables incremental compilation for sccache and selects bundled LLD on x64 MSVC hosts.
Packaging passes each workspace's own `target` directory explicitly. That keeps a Cargo home
`build.target-dir` setting from sending the installer and plugins into a shared output directory.
To check this on a redirected host, compare `cargo metadata --locked --no-deps --format-version 1`
with the paths from [build-all](../../scripts/build-all.ps1). The installer must land under
`target/release`, the search pair under `plugins/rust-search/target/release`, and every payload
file must match the build's reported executable. Regular test builds can still use the shared target.
The [root Cargo configuration](../../.cargo/config.toml) supplies the static CRT flag once, including when
building inside [Rust Search](../../plugins/rust-search/Cargo.toml). Keep its separate lockfile, target directory
and unwind policy. Registry dependencies omit debug data in dev and test builds. Workspace code keeps its
normal debug settings. The bench profile keeps source lines and symbols without changing shipping builds.

## Check dependency reuse and profile a build

Run `./scripts/check.ps1 -DependenciesOnly` to check both lockfiles for missing, duplicate or mismatched
sha2 and zip versions. The full check includes this step. See [fork maintenance](fork.md) for the optional
Git Guard integration and the upstream review workflow.

For a compiler-cache replay, run the following command twice with different unused target directories,
then repeat the second directory for a Cargo freshness check. Compare the reports in each target's
`cargo-timings` directory and the change in sccache counters. Other builds sharing that server affect the counters.

```powershell
cargo build --manifest-path plugins/rust-search/Cargo.toml --locked --bin rs --timings --target-dir target/probe
```

The [search benchmark](../../plugins/rust-search/src/main.rs) at the top must run exactly one test.
Expect 11,110 narrow and 1,499,900 broad matches, with and without exclusions.
To measure serialization instead, replace the selector with `tests::bench_snapshot_of_1_5m_names`.
For CPU sampling, add `--no-run` before the test filter and pass the reported test executable to
`samply record --save-only --output target/query.json -- <exe> <selector> --exact --ignored --nocapture`.
Keep its matching PDB. Never run the entire ignored suite on a live machine.

### Check benchmark inputs before timing

Run `cargo test --locked -p winrust-bench catalog::tests` and
`cargo clippy --locked -p winrust-bench --all-targets -- -D warnings`.
The [parser](../../tools/winrust-bench/src/catalog/parse.rs) denies panic shortcuts,
unchecked indexing, truncating casts and discarded must-use results. Use a fallible
conversion and return the case or target index and field on failure. Omit optional
strings to select defaults. Null, blank or mistyped strings are errors, as are
blank output checks and handle budgets outside `1..=u32::MAX`. Empty child arguments
remain valid. Case IDs must be unique ignoring ASCII case, with no outer spaces,
and follow the [Windows name rules](../../common/src/store/install.rs) for artifact safety.
The [boundary test](../../tools/winrust-bench/src/catalog/mod.rs)
checks both sides without launching the configured commands. See the
[benchmark architecture](test-bench-architecture.md) for execution and reporting.

## The check that decides if a change is good

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1 check            # clippy (warnings are errors) + tests, both Cargo projects
powershell -ExecutionPolicy Bypass -File build.ps1 check -p topbar  # one workspace package
```

It covers the workspace and `plugins/rust-search`. If `payload\` has no exes it builds the plugins first, because
the installer embeds them (`build.rs`) and does not compile with an empty payload.

`rc.exe` from the Windows SDK has to be reachable: `plugins\rust-explorer\build.rs` compiles `app.rc` with it. When the
check stops with `Are you sure you have RC.EXE in your $PATH or ${RC_$TARGET} or $RC is set?`, add the SDK's
`bin\<version>\x64` folder to `PATH` or set `RC` to the full path of `rc.exe` for the session.

`vendor/rust-glass` is a separate project: run `cargo test` inside it if you change it.

## Build

| Goal | Command |
|---|---|
| Everything (plugins, then `payload\`, then the installer) | `powershell -ExecutionPolicy Bypass -File build.ps1` |
| Only the plugins | `build.ps1 plugins` |
| Only the installer (needs a filled `payload\`) | `build.ps1 cargo build --release -p plugin-launcher` |

Every workspace exe lands in `target\release`. Close a running `plugin-launcher.exe` before rebuilding. The embedded exe list is
`payload.txt`.

## Tests

- `cargo test --workspace` for the workspace, `cargo test` inside `plugins\rust-search`.
- Plain `cargo test` at the root runs only the installer's extra test targets (see `docs/agents/gotchas.md`).
- Put logic that needs no Windows call in small pure modules with tests (examples: `plugins/topbar/src/pinmatch.rs`, `fit.rs`).
- Tests expect Russian texts: use `lang!()` / `en!()`.

## Look at a window

```powershell
powershell -ExecutionPolicy Bypass -File scripts\shot-window.ps1 rust-settings out.png
powershell -ExecutionPolicy Bypass -File scripts\shot-window.ps1 rust-explorer out.png C:\Windows
```

All of them in light and dark at once, into `target\shots`: `scripts\shot-all.ps1`. The QA checklist is in `qa.md`.

## Update an installed plugin (needs a person)

```powershell
powershell -ExecutionPolicy Bypass -File scripts\update-plugin.ps1 <rust-search|rtaskmgr-win32|topbar|rust-explorer|wiztree|photoview|rust-settings|debloat>
```

It rebuilds the plugins, refreshes `payload\` and runs `plugin-launcher update <plugin>` through `explorer.exe`. A UAC window opens:
the person presses Yes. Do not bypass UAC or change its settings. Afterwards:

1. Read the end of `%ProgramData%\plugin-launcher\install.log` (UTF-8). Success is `<plugin>: updated`; warnings follow `|`; failure is `ERROR`.
2. Check the process runs (`Get-Process topbar,reshell` and so on). For topbar, compare `Get-FileHash payload/topbar.exe` with the hash of `(Get-Process topbar).Path` and confirm the process restarted. The [installer](../../src/install/topbar.rs) swaps each watched executable under the update lock before stopping it. Otherwise the supervisor can reopen the old file before the copy finishes. [The regression tests](../../tests/update_engine.rs) simulate an immediate restart and a failed replacement.
3. If there is no `updated` or there is an error, show the text to the person. Do not delete files or repair the registry yourself.

`update` is only for a plugin that is already installed. `install`, `uninstall` and `rollback` only on a direct request.

## Add a plugin

1. A crate in `plugins/` and a line in `members` of the root `Cargo.toml`.
2. A line in `payload.txt`.
3. A file in `src/install/` with the install and uninstall pair; save old values in the journal before changing anything.
4. An entry in `PLUGINS` (`src/main.rs`), plus `targets()` and (if not `CLEANUP`) `plugin_files()` in `src/update/release_targets.rs`, and its window on the installer's desktop: a place in `src/ui/layout.rs` (a test asks for it), a picture in `art()` of `src/ui/desk.rs`.
5. Texts through `t!`/`tf!`; mention the plugin in the READMEs.
