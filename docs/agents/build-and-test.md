# Build and test

Use rustup with the [pinned compiler](../../rust-toolchain.toml) and Visual Studio C++ Build Tools with a Windows SDK.
From the checkout root in PowerShell, the last command exercises an in-memory search without installing a plugin.

```powershell
rustup show active-toolchain
./scripts/build-all.ps1
./scripts/check.ps1
cargo test --locked --manifest-path plugins/rust-search/Cargo.toml --profile bench --bin rs tests::bench_exclusions_over_1_5m_names_six_folders_deep -- --exact --ignored --nocapture
```

## Windows fleet builds

In a fresh `pwsh -NoProfile` with CargoTools (tested with 0.9.2), run the
[session setup](../../scripts/enter-fleet.ps1) before the commands above. Close that shell to discard its environment.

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
and validates paths from [the payload list](../../payload.txt). It clears shared target directory overrides,
disables incremental compilation for sccache and selects bundled LLD on enabled x64 MSVC hosts.
The [root Cargo configuration](../../.cargo/config.toml) supplies the static CRT flag once, including when
building inside [Rust Search](../../plugins/rust-search/Cargo.toml). Keep its separate lockfile, target directory
and unwind policy. Registry dependencies omit debug data in dev and test builds. Workspace code keeps its
normal debug settings. The bench profile keeps source lines and symbols without changing shipping builds.

## Check dependency reuse and profile a build

After changing either lockfile, run this check from the root. Both trees must resolve the same single version
of each shared crate. Cargo rejects ambiguous inverse dependencies. Check for missing rows too.

```powershell
$prior = $null
foreach ($manifest in 'Cargo.toml', 'plugins/rust-search/Cargo.toml') {
    $tree = cargo tree --locked --manifest-path $manifest --workspace --depth 0 --prefix none -i sha2 -i zip
    $versions = @($tree | Where-Object { $_ -match '^(sha2|zip) v' } | Sort-Object)
    if ($LASTEXITCODE -or $versions.Count -ne 2 -or $versions[0] -notlike 'sha2 v*' -or $versions[1] -notlike 'zip v*') {
        throw "Missing or ambiguous dependency in $manifest"
    }
    if ($prior -and (Compare-Object $prior $versions)) { throw 'Shared versions differ' }
    $prior = $versions
}
$prior
```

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

## The check that decides if a change is good

```powershell
powershell -ExecutionPolicy Bypass -File scripts\check.ps1            # clippy (warnings are errors) + tests, both Cargo projects
powershell -ExecutionPolicy Bypass -File scripts\check.ps1 -p topbar  # one workspace package
```

It covers the workspace and `plugins/rust-search`. If `payload\` has no exes it builds the plugins first, because
the installer embeds them (`build.rs`) and does not compile with an empty payload.

`vendor/rust-glass` is a separate project: run `cargo test` inside it if you change it.

## Build

| Goal | Command |
|---|---|
| Everything (plugins, then `payload\`, then the installer) | `powershell -ExecutionPolicy Bypass -File scripts\build-all.ps1` |
| Only the plugins | `scripts\build-plugins.ps1` |
| Only the installer (needs a filled `payload\`) | `cargo build --release -p plugin-launcher` |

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
2. Check the process runs (`Get-Process topbar,reshell` and so on).
3. If there is no `updated` or there is an error, show the text to the person. Do not delete files or repair the registry yourself.

`update` is only for a plugin that is already installed. `install`, `uninstall` and `rollback` only on a direct request.

## Add a plugin

1. A crate in `plugins/` and a line in `members` of the root `Cargo.toml`.
2. A line in `payload.txt`.
3. A file in `src/install/` with the install and uninstall pair; save old values in the journal before changing anything.
4. An entry in `PLUGINS` (`src/main.rs`), plus `targets()` and (if not `CLEANUP`) `plugin_files()` in `src/update/release_targets.rs`, and its window on the installer's desktop: a place in `src/ui/layout.rs` (a test asks for it), a picture in `art()` of `src/ui/desk.rs`.
5. Texts through `t!`/`tf!`; mention the plugin in the READMEs.
