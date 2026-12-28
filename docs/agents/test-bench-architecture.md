# WinRust Test, Benchmark, Profiling, and Telemetry Suite

This document specifies the architecture, execution lanes, telemetry schema (`winrust.harness.v1`), replacement-target parity matrix, and expansion rules for [`tools/winrust-bench`](../../tools/winrust-bench/Cargo.toml).

The harness is a standalone Rust crate inside the main workspace. It is not listed in [`payload.txt`](../../payload.txt) and never ships inside `plugin-launcher.exe`. It adds zero new registry dependencies beyond `winrust-common`, `serde_json`, and `windows-sys`, preserving `sha2` and `zip` version parity with [`plugins/rust-search/Cargo.lock`](../../plugins/rust-search/Cargo.lock).

## 1. Testing Pyramid and Execution Lanes

Every test or benchmark case in [`tools/winrust-bench/targets.json`](../../tools/winrust-bench/targets.json) declares one execution lane and explicit `requires_admin`, `requires_live_vm`, and positive `timeout_secs` fields. Catalog parsing fails closed on missing gates, `e2e-vm` cases with `requires_live_vm: false`, non-string `args`, empty `cwd`, or unknown object keys.

| Lane | Execution mode | Safety gate | Purpose |
|---|---|---|---|
| `unit` | Parallel (`min(cpus, avail_ram_gib / 2, media_workers)`) | Safe on any host | Pure logic, parser, layout, and contract tests across both locked Cargo roots |
| `functional` | Parallel (bounded same as `unit`) | Safe on any host | Standalone package feature checks, CLI contracts, and synthetic temp-dir round trips |
| `bench` | Exclusive (1 worker) | Safe on any host | Prebuilt direct-binary latency, throughput, RAM, I/O, and binary-size measurements with warm-up discard |
| `differential` | Exclusive (1 worker) | Safe on any host | Output parity and speedup vs. reference baselines on deterministic synthetic fixtures |
| `e2e-isolated` | Exclusive (1 worker) | Private desktop / temp dir | Real Win32 UI windows inside `CreateDesktopW` or headless render probes; never touches the live user desktop |
| `e2e-vm` | Exclusive (1 worker) | Human authorization + `--allow-live-vm` | Install, uninstall, rollback, reboot, and shell-replacement tests on a disposable Windows 11 VM |

`--allow-live-vm` is a safety interlock for an already-authorized disposable VM, never a substitute for human authorization. Without `--allow-live-vm`, every `e2e-vm` case reports explicit `SKIP`. Unimplemented adapters report `NOT_IMPLEMENTED` even when `--allow-live-vm` is passed.

### Exit Codes

| Code | Meaning |
|---|---|
| `0` | At least one `PASS` (or `--dry-run`) and no failures, regressions, or missing candidates |
| `1` | Any `FAIL`, `REGRESSION`, or `MISSING_CANDIDATE` |
| `2` | Bad CLI args, schema error, duplicate/missing report IDs, or `run --catalog` without `--allow-custom-catalog` |
| `3` | Non-dry `run` or `compare` completed with zero passing/comparable cases (e.g., all `SKIP` or `NOT_IMPLEMENTED`) |

`list`, `plan`, and `gaps` accept `--catalog <path>` read-only. `run --catalog <path>` requires `--allow-custom-catalog` so untrusted catalogs cannot execute arbitrary commands silently.

## 2. Resource-Aware Scheduling and Prebuild Isolation

At startup `winrust-bench doctor` probes:

- Logical processor count (`std::thread::available_parallelism`).
- Total and available physical RAM (`GlobalMemoryStatusEx`).
- Windows build number (`winrust_common::windows_build()`).
- Storage media class for the checkout drive (`winrust_common::storage::probe_volume` / `MediaKind::recommended_workers`).

Parallel lanes use:

```text
workers = min(cpus, max(1, avail_ram_gib / 2), media_workers)
```

where `media_workers` comes from [`common/src/storage/parse.rs`](../../common/src/storage/parse.rs): `Ssd | Nvme` = `cpus.clamp(1, 8)`, `UnknownConservative` = `cpus.clamp(1, 2)`, and `Hdd` = `1`. Passing `--max-jobs N` caps the computed worker count further. Parallel runners divide that single global job budget across concurrent child processes (`max(1, global_budget / workers)`). Exclusive lanes always run with `workers = 1` and pass `CARGO_BUILD_JOBS=1` to child processes.

### Cargo JSON `--no-run` Prebuilding

Benchmark and isolated-desktop cases declare a `prebuild` block instead of timing `cargo test` wrapper overhead:

1. `winrust-bench` runs `cargo test --locked --no-run --message-format=json` once before warm-up.
2. It matches the single `compiler-artifact` line with `profile.test == true` for the exact `target_kind` and `target_name`, verifies the file exists, and measures its exact byte size (never a stale `target/release/*.exe`).
3. Timed iterations execute the compiled test binary directly, separating process `wall_ms` from inner benchmark timings parsed into `inner_ms`.
4. Output capture is bounded (256 KiB per stream) and never discarded. `expect` rules (`exact_tests_passed`, `min_tests_passed`, `output_contains`, `expected_search_hits`) reject zero-test selectors, wrong numeric hit pairs (plain and excluded counts checked separately), and missing fixture output.

## 3. Telemetry Schema (`winrust.harness.v1`)

All commands emit deterministic JSON (`--format json`) or JSONL (`--format jsonl`) for LLMs and CI diffing, and compact tables (`--format markdown`) for humans and PR descriptions.

Each `run` report carries:

- `schema`: `"winrust.harness.v1"`
- `command`: `"run"`
- `metadata`: `git_rev`, `rustc_version`, `arch`, `sccache_active`, `harness_cpu_ms` (measured separately via `GetCurrentProcess`)
- `host`: logical CPUs, total/available RAM MiB, Windows build, drive letter, media kind, media worker cap
- `scope_limits`: explicit list of surfaces **not** measured by the run
- `results[]`: per-case record with:
  - `id`, `target_id`, `lane`, `status` (`PASS | FAIL | SKIP | UNSUPPORTED | REGRESSION | NOT_IMPLEMENTED`)
  - `reason`, `iterations`, `sample_count`, `warmup`, `percentiles_descriptive_only` (`true` when `sample_count < 20`), `job_object_used`
  - `wall_ms`: `{ min, p50, p95, p99, max }` (linearly interpolated; resource medians use matching midpoint semantics on even counts)
  - `inner_ms`: map of inner benchmark timings parsed from combined stdout/stderr (ms)
  - `cpu_user_ms`, `cpu_kernel_ms`: `number | null` (`null` when unavailable, never fake `0`)
  - `peak_working_set_kib`, `private_bytes_kib`, `page_faults`: `number | null` sampled while live and at exit
  - `read_ops`, `write_ops`, `read_bytes`, `write_bytes`: `number | null`
  - `handles`, `gdi_objects`, `user_objects`: `number | null` peak sampled while the child process is alive
  - `tests_passed`: parsed Cargo test summary count (`number | null`)
  - `binary_bytes`: exact executable byte length when prebuilt or `artifact` exists
  - `fixture`: optional `{ seed, count }` provenance block
  - `budget_violations`: exact-byte binary budget checks (`bytes > max_kib * 1024`); unavailable `peak_working_set_kib`, `handles`, or `binary_bytes` fail when a corresponding budget is declared.

Child processes run inside a Win32 Job Object (`CreateJobObjectW` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) to account for child-tree metrics and prevent orphan processes after timeouts. Nested non-breakaway environments record `job_object_used: false` and fall back to direct child counters.

### Profiler and Coverage Integrations

Use these tools opt-in on local runs (never enabled in default CI):

- `samply record --save-only` with the matching PDB beside the trace; never symbolize a trace with a PDB from another revision.
- `cargo build --timings` against an unused target dir for unit-level compile bottleneck reports.
- `cargo llvm-lines --locked` to track code-generation volume (compile cost, not runtime latency).
- `cargo llvm-cov` for selector/module coverage summaries.

## 4. Baseline Comparison and Budgets

```powershell
cargo run --locked -p winrust-bench -- run --case self-probe --iterations 5 --warmup 1 --format json --out target/baseline.json
cargo run --locked -p winrust-bench -- compare target/baseline.json target/candidate.json --max-latency-pct 10 --max-ram-pct 10 --format markdown
```

`compare` rejects missing or duplicate `id`s (exit `2`) and evaluates the **union** of baseline and candidate IDs:

- Candidate `FAIL` or `REGRESSION` propagates first, even with no baseline match.
- Baseline-only IDs report `MISSING_CANDIDATE` (exit `1`).
- A `PASS` baseline that becomes `SKIP`, `UNSUPPORTED`, or `NOT_IMPLEMENTED` reports `REGRESSION` (exit `1`).
- Missing/non-positive `p50` values or non-`PASS` baselines report `UNCOMPARABLE`.
- New passing cases without a baseline report `MISSING_BASELINE`.

## 5. Replacement-Target Parity and Expansion Guide

`winrust-bench gaps --format markdown` prints the live catalog from [`tools/winrust-bench/targets.json`](../../tools/winrust-bench/targets.json) across four parity states: `implemented`, `partial`, `planned`, and `future-unscoped` (currently including `services.msc`, `taskschd.msc`, `resmon.exe`, `msinfo32.exe`, Print Queue/OCR, and Console/Terminal host).

To add a new replacement target or test adapter:

1. Add the target entry to [`tools/winrust-bench/targets.json`](../../tools/winrust-bench/targets.json) with unique `id`, `component`, `windows_target`, `parity`, `implemented_capabilities`, `missing_capabilities`, and optional positive `budgets`.
2. Add one or more cases with explicit `lane`, `tier`, `cwd`, positive `timeout_secs`, `requires_admin`, `requires_live_vm` (`true` for `e2e-vm`), and either `prebuild` (for test binaries) or argv `program`/`args`.
3. Add `expect` assertions (`exact_tests_passed`, `min_tests_passed`, `output_contains`) so zero-test selectors or truncated outputs fail loudly.
4. Annotate every new test selector with `Protects`, `Detects`, `Needs`, and `Breadcrumb` comments (see the `winrust-test-verify` skill in [PR #6](https://github.com/David-Martel/WinRust/pull/6)).
5. Prove each new check fails on an intentionally broken or slower input before relying on it.
6. Run `pwsh -NoProfile -File scripts/check.ps1 -p winrust-bench`.

## 6. Phase 2 Offline-First Differential Plan

Phase 2 adapters prioritize read-only, deterministic synthetic fixtures (exact count, ordering, late-winner, and exclusion parity) with zero live `WSearch`, desktop-hook, or service changes:

- Search differential lane: offline reference-result comparison over prebuilt synthetic name tables.
- Explorer/ZIP differential lane: `rust-explorer`/`zipx` parity against `IFileOperation`, `tar`, and `Expand-Archive` in temp directories.
- Task Manager lane: `rtaskmgr-win32` CPU-delta handling with explicit invalid/reversed counter gaps.
- Tools & Media lane: `wintools`, `photoview`, and `winrust-picker` latency, handle-leak, and GDI/USER object ceilings.
- CI & Cross-Repo lane: baseline artifact diffing and extracting the WinRust-agnostic telemetry/budget core for sibling Rust repositories.

Related documentation: [`build-and-test.md`](build-and-test.md), [`qa.md`](qa.md), [`windows-internals-and-hdd.md`](windows-internals-and-hdd.md), [`ADR-0001`](../adr/0001-module-size-and-structure.md), and the cross-agent skills guide in [PR #6](https://github.com/David-Martel/WinRust/pull/6).
