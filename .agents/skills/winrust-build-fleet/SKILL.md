---
name: winrust-build-fleet
description: "Build, check, and package WinRust across its three Cargo projects and opt-in Windows fleet cache."
license: MIT OR Apache-2.0
metadata:
  owner: "David-Martel/WinRust"
  version: "1.0.0"
---

# WinRust Build and Fleet Caching

Use this skill when building, checking, packaging, or diagnosing compiler/linker/lockfile behavior in WinRust. Canonical detail: [build-and-test.md](../../../docs/agents/build-and-test.md).

## Three Cargo Projects

| Project | Manifest | Panic strategy | Output |
|---|---|---|---|
| Main workspace (installer, `common`, `ReShell`, plugins, tools) | [Cargo.toml](../../../Cargo.toml) | `abort` in `[profile.release]` (dev/test unwind) | `target/release/` |
| Search service and launcher (`rs`, `rs-launcher`) | [plugins/rust-search/Cargo.toml](../../../plugins/rust-search/Cargo.toml) | `unwind` (all profiles) | `plugins/rust-search/target/release/` |
| Liquid Glass renderer (optional, excluded, no tracked lockfile) | [vendor/rust-glass/Cargo.toml](../../../vendor/rust-glass/Cargo.toml) | standalone | `vendor/rust-glass/target/` |

Keep `plugins/rust-search` separate with its own `Cargo.lock` and `target/`. Service worker panics must unwind instead of terminating `rs.exe`.

## Toolchain and Shared Config

- Compiler pin: [rust-toolchain.toml](../../../rust-toolchain.toml) (`1.101.0`, `minimal`, `clippy`, `rustfmt`).
- Shared build flags: [.cargo/config.toml](../../../.cargo/config.toml) sets `-C target-feature=+crt-static` once for both the workspace and `plugins/rust-search`, disables registry-dependency debug info in dev (`debug = false`), and enables `line-tables-only` in `[profile.bench]`.
- Formatting: [rustfmt.toml](../../../rustfmt.toml) disables `cargo fmt`. Match surrounding lines instead of reformatting files.
- Keep `rhai = "1.27.0"` (caret requirement; `plugins/rust-search/Cargo.lock` currently pins `1.27.0`) until the multiline behavior test in `plugins/rust-search/src/script.rs` is updated explicitly.

## Opt-In Windows Fleet Session

In a fresh `pwsh -NoProfile` shell with CargoTools installed:

```powershell
./scripts/enter-fleet.ps1 -Jobs 8
Get-SccacheRemoteStatus | Select-Object Configured, StoreReachable, ExpectedLevels
sccache --show-stats
```

Omit `-Jobs` on shared or memory-constrained hosts. [enter-fleet.ps1](../../../scripts/enter-fleet.ps1) puts the rustup Cargo proxy first, clears `CARGO_TARGET_DIR` overrides for packaging, disables incremental compilation for `sccache`, and enables `rust-lld` when available. Do not commit host paths, cache endpoints, credentials, or Defender rules.

## Core Commands

| Goal | Command |
|---|---|
| Strict clippy + tests (both locked roots) | `pwsh -NoProfile -File build.ps1 check` |
| Offload a trusted committed package to an eligible Windows worker | `pwsh -NoProfile -File scripts/check.ps1 -Fleet -p <pkg>` after [local configuration](../../../docs/agents/build-and-test.md#offload-one-package-from-a-trusted-windows-checkout). Defer if all are busy. |
| One workspace package | `pwsh -NoProfile -File build.ps1 check -p <pkg>` |
| Shared lockfile parity (`sha2`, `zip`) | `pwsh -NoProfile -File scripts/check.ps1 -DependenciesOnly` |
| Plugins into `payload/` | `pwsh -NoProfile -File build.ps1 plugins` |
| Full installer (`plugin-launcher.exe`) | `pwsh -NoProfile -File build.ps1` |
| Standalone package feature check | `pwsh -NoProfile -File build.ps1 cargo check --locked -p <pkg> --all-targets` |

`vendor/rust-glass` is excluded from the workspace and has no tracked standalone `Cargo.lock`; run `cargo test` inside that directory only when modifying it.

## Guardrails

- Never leave `CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR`, or `CARGO_BUILD_TARGET` set when running [build-plugins.ps1](../../../scripts/build-plugins.ps1) or [build-all.ps1](../../../scripts/build-all.ps1); packaging verifies exact executable provenance from Cargo JSON artifacts against [payload.txt](../../../payload.txt) before copying into `payload/`.
- Always pass `--locked` for CI and reproducible checks. Run the dependency parity check after touching either `Cargo.lock`.
- Close a running `plugin-launcher.exe` before rebuilding it.
- Use isolated repo-local target directories for concurrent agent builds or benchmark runs; never share one target directory between two writers.
- `cargo-nextest` can accelerate local unit/integration loops, but keep `cargo test --locked` as the authoritative gate because it also covers doc tests and matches CI.
