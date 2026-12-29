# WinRust Test, Benchmark, Profiling, and Telemetry Suite

This document specifies the architecture, execution lanes, telemetry schema (`winrust.harness.v1`), profiler integrations, output templates, CLI controls, replacement-target parity matrix, and expansion rules for [`tools/winrust-bench`](../../tools/winrust-bench/Cargo.toml).

The harness is a standalone Rust crate inside the main workspace. It is not listed in [`payload.txt`](../../payload.txt) and never ships inside `plugin-launcher.exe`. It depends only on `winrust-common`, `serde_json`, `sha2` (already pinned in `Cargo.lock`), and `windows-sys`, preserving `sha2` and `zip` version parity with [`plugins/rust-search/Cargo.lock`](../../plugins/rust-search/Cargo.lock).

## 1. Testing Pyramid and Execution Lanes

Every case in [`tools/winrust-bench/targets.json`](../../tools/winrust-bench/targets.json) declares one execution lane plus explicit `requires_admin`, `requires_live_vm`, and positive `timeout_secs` fields. Catalog parsing (`catalog/parse.rs`) fails closed on missing gates, `e2e-vm` cases with `requires_live_vm: false`, non-string `args`, empty `cwd`, or unknown keys.

| Lane | Execution mode | Safety gate | Purpose |
|---|---|---|---|
| `unit` | Parallel (`min(cpus, avail_ram_gib / 2, media_workers)`) | Safe on any host | Pure logic, parser, layout, and contract tests across both locked Cargo roots |
| `functional` | Parallel (bounded same as `unit`) | Safe on any host | Standalone package feature checks, CLI contracts, and synthetic temp-dir round trips |
| `bench` | Exclusive (1 worker) | Safe on any host | Prebuilt direct-binary latency, throughput, RAM, CPU cycles, I/O, and binary-size measurements |
| `differential` | Exclusive (1 worker) | Safe on any host | Offline parity checks and speedup vs. reference baselines on deterministic synthetic fixtures |
| `e2e-isolated` | Exclusive (1 worker) | Private desktop / temp dir | Real Win32 UI windows inside `CreateDesktopW` or headless render probes; never touches the live desktop |
| `e2e-vm` | Exclusive (1 worker) | Human authorization + `--allow-live-vm` | Install, uninstall, rollback, reboot, and shell-replacement tests on a disposable Windows 11 VM |

`--allow-live-vm` is a safety interlock for an already-authorized disposable VM, never a substitute for human authorization. Without `--allow-live-vm`, every `e2e-vm` case reports explicit `SKIP`. Unimplemented adapters report `NOT_IMPLEMENTED` even when `--allow-live-vm` is passed.

### Exit Codes

| Code | Meaning |
|---|---|
| `0` | At least one `PASS` (or `--dry-run`) and no failures, regressions, or missing candidates |
| `1` | Any `FAIL`, `REGRESSION`, `MISSING_CANDIDATE`, or refused `--update-baseline` |
| `2` | Bad CLI args, schema error, duplicate/missing report IDs, or `run --catalog` without `--allow-custom-catalog` |
| `3` | Non-dry `run` or `compare` completed with zero passing/comparable cases (e.g., all `SKIP` or `NOT_IMPLEMENTED`) |

## 2. Resource-Aware Scheduling, Process Safety, and Prebuild Isolation

At startup `winrust-bench doctor` probes logical CPUs (`available_parallelism`), physical RAM (`GlobalMemoryStatusEx`), Windows build (`winrust_common::windows_build()`), checkout drive media class (`common::storage::MediaKind::recommended_workers`), and available profiler/runner binaries on `PATH` (`samply`, `cargo-nextest`, `cargo-llvm-lines`, `cargo-llvm-cov`, `cargo-bloat`, `hyperfine`, `wpr`, `llvm-size`).

Parallel lanes use:

```text
workers = min(cpus, max(1, avail_ram_gib / 2), media_workers)
```

where `media_workers` comes from [`common/src/storage/parse.rs`](../../common/src/storage/parse.rs): `Ssd | Nvme` = `cpus.clamp(1, 8)`, `UnknownConservative` = `cpus.clamp(1, 2)`, and `Hdd` = `1`. Passing `--max-jobs N` caps the worker count further and divides that single global job budget across concurrent children (`max(1, global_budget / workers)`). Exclusive lanes always run with `workers = 1` and `CARGO_BUILD_JOBS=1`.

### Process Tree Cleanup and Bounded Capture

Child processes run inside a kill-on-close Win32 Job Object (`CreateJobObjectW` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`):

- Live volatile metrics (`handles`, `gdi_objects`, `user_objects`, `peak_working_set_kib`, `peak_pagefile_kib`, `private_bytes_kib`) are polled every 15 ms while the child is alive.
- On timeout or exit, the Job Object is terminated and closed **before** draining stdout/stderr readers, and reader draining is bounded by `mpsc::recv_timeout(2s)` so descendants inheriting pipes cannot hang the harness.
- Both Cargo `--no-run` prebuilding (`prebuild.rs`) and profiler invocations (`profiler/mod.rs`) run through the same timeout-bounded executor outside measured benchmark `wall_ms`.

### Cargo JSON `--no-run` Prebuilding

Benchmark and isolated-desktop cases declare a `prebuild` block instead of timing `cargo test` wrapper overhead:

1. Runs `cargo test --locked --no-run --message-format=json` with `--prebuild-timeout-secs`.
2. Selects the single `compiler-artifact` line with `profile.test == true` for the exact `target_kind` and `target_name`. On non-zero prebuild exit, extracts up to 3 structured `compiler-message` error diagnostics (`error[code]: message (file:line:col)`) from Cargo JSON stdout (falling back to the last 6 stderr lines).
3. Inspects the binary's exact byte size, SHA-256 digest (`binary_sha256`), and PE/COFF section virtual sizes (`pe_sections`: `.text`, `.rdata`, `.data`, `.rsrc`, etc.).
4. Executes the compiled binary directly, separating process `wall_ms` from parsed `inner_ms` (supports `rust-search`, `zipx`, and `winrust-picker` CSV output).

## 3. Telemetry Schema (`winrust.harness.v1`)

All additive Phase 2 fields keep `schema: "winrust.harness.v1"` backward-compatible with Phase 1 reports. JSON/JSONL keys and status strings remain strictly language-independent while human-facing CLI usage, errors, and Markdown/template labels route through `winrust_common`'s `t!`/`tf!` macros.

Each `run` report includes:

- `metadata`: `git_rev`, `rustc_version`, `arch`, `sccache_active`, `harness_cpu_ms`, and `reproducibility` (`catalog_sha256`, `requested_jobs`, `requested_affinity_mask`, `requested_priority`, `cooldown_ms`, `profile_mode`, `runner_mode`, `iterations`, `warmup`, `redact_paths`, `deterministic_sort`).
- `host`: CPU count, RAM MiB, Windows build, drive letter, media kind, media worker cap, and `tools` availability map.
- `scope_limits`: explicit list of surfaces **not** measured by the run.
- `results[]`:
  - Identity & status: `id`, `target_id`, `lane`, `status`, `reason`, `iterations`, `sample_count`, `warmup`, `percentiles_descriptive_only` (`sample_count < 20`), `job_object_used`, `affinity_applied`, `priority_applied`, `effective_jobs`, `output_drain_timed_out`.
  - Latency & stability (`wall_ms`): `min`, `p25`, `p50`, `p75`, `p95`, `p99`, `max`, `mean`, `stddev`, `iqr`, `cv_pct`, `outlier_count` (Tukey 1.5x IQR fences), `high_variance` (`n >= 3 && cv_pct > 15%`).
  - Inner metrics (`inner_ms`): parsed operation medians (including `picker_ready_ms`, `picker_listed_ms`, `picker_closed_ms`, `rust-search` hit/exclusion timings, and `zipx` timings).
  - Execution & hardware counters: `cpu_user_ms`, `cpu_kernel_ms`, `cpu_utilization_pct`, `cpu_cycles` (`QueryProcessCycleTime`), `total_processes` (Job Object `JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION`).
  - Memory & I/O: `peak_working_set_kib`, `peak_pagefile_kib`, `private_bytes_kib`, `page_faults`, `read_ops`, `write_ops`, `read_bytes`, `write_bytes` (full Job Object tree when assigned).
  - OS objects: `handles`, `gdi_objects`, `user_objects` (`null` when unavailable, never fake `0`).
  - Artifact & provenance: `tests_passed`, `binary_bytes`, `binary_sha256`, `pe_sections`, `fixture` (`{ seed, count }`), `budget_violations`.
  - Optional profiler report (`profile`): `mode`, `status`, `message`, `artifact_path`, `syms_path`, `pdb_path`, `pdb_sha256`, `binary_sha256`, `wall_ms`, `total_lines`, `total_copies`, `file_bytes`, `text_bytes`, `coverage_scope`, `coverage_line_pct`, `coverage_region_pct`, `coverage_fn_pct`, `hotspots`.

## 4. Profiler Integrations and CLI Controls

Opt-in profiler modes (`--profile <mode>`, artifacts saved under `--profile-dir`, default `target/winrust-bench-profiles`):

| Mode | Tool | Captures |
|---|---|---|
| `samply` | `samply record --save-only --cswitch-markers --unstable-presymbolicate` | Trace `.json.gz`, `.syms.json` sidecar, matching `.pdb` path & SHA-256, binary SHA-256 |
| `llvm-lines` | `cargo llvm-lines --locked` (`CARGO_RAW=1`) | Total LLVM IR lines/copies and top 10 monomorphization hotspots |
| `bloat` | `cargo bloat --locked --message-format json -n 15` (`CARGO_RAW=1`) | File size, `.text` size, and top 10 largest functions |
| `timings` | `cargo build --locked --timings --target-dir <dir>/target-scratch` | Copies `cargo-timing.html` to run dir, records `artifact_size_bytes` and `pruned_target_dir`, deletes `target-scratch` unless `--profile-keep-target` |
| `llvm-cov` | `cargo llvm-cov --locked --json --summary-only` | Line, region, and function coverage percentages |
| `hyperfine` | `hyperfine --shell=none --warmup <W> --runs <N> --export-json` | Mean, stddev, median, min, max, user, system ms and JSON artifact path |
| `flamegraph` | `cargo flamegraph --output <run_dir>/<case>.svg` | SVG flamegraph path & size for `SELF` or prebuilt `target_kind: "test"` targets with exact `cwd` and `-- <argv>` (`UNSUPPORTED` for prebuilt `bin` unit-test harnesses, raw commands, or missing/ETW-blocked tools) |
| `wpr-cpu` | `wpr -start CPU` / `-stop <run_dir>/<case>.etl` | Opt-in serialized ETW CPU trace with unique instance name requiring start, target exit/expectations, stop, and non-empty ETL (`UNSUPPORTED` when unelevated; cancels and surfaces cleanup errors on failure) |

The [Hyperfine parser](../../tools/winrust-bench/src/profiler/parse.rs) reads flat seconds from 1.x and
`summary.time_wall_clock` from 2.x. It converts seconds to milliseconds and keeps user and system
CPU means separate. Missing CPU measurements stay unavailable. An unknown wall unit or overflow
invalidates the profile. Run `cargo test --locked -p winrust-bench hyperfine` to check both formats.

Every profiler invocation writes into a unique per-run subdirectory (`<profile_dir>/<case>-run-<ts>-<pid>-<seq>`). Prior traces, `.syms.json` sidecars, and timing reports are never deleted; cross-run pruning is intentionally disabled pending explicit ownership markers.

`doctor` also probes `sccache --show-stats --stats-format json` (`metadata.sccache_stats`, including computed `hit_rate_pct` rounded to 1 decimal) and reports expanded tool availability (`cargo-flamegraph`, `cargo-audit`, `cargo-deny`, `cargo-asm`, `cargo-machete`, `cargo-geiger`, `cargo-udeps`, `cargo-semver-checks`, `xperf`). When `dhat:` allocation summary lines appear in test output, `result.heap_stats` captures `total_bytes`, `total_blocks`, `tgmax_bytes`, and `tend_bytes`.

### Windows PGO and `sccache` Hygiene

The [cache probe](../../tools/winrust-bench/src/resources.rs) reads cumulative server counters across languages.
Other jobs can contribute, so this rate cannot measure one build's cache reuse.
The report keeps valid counters and leaves an aggregate unknown when a language count is malformed
or their sum overflows. A missing counter, an empty sample or an overflowing denominator leaves
`hit_rate_pct` unknown. Run `cargo test --locked -p winrust-bench cache_counters_` to check these
boundaries with synthetic JSON, including the 66.7% rounding control.

Review of `cache_counters_require_every_language` and `cache_counters_check_totals_before_division`
in Git blob `f0f3cf5ba02ee1d3557ca78d441d666d664a43e6` passed. The reviewer confirmed
that both failure paths preserve valid counters and the positive control exercises rounding.

Lessons proven in `David-Martel/uutils-windows` when tuning Windows Rust binaries:

- **`ExitProcess` skips CRT `atexit` handlers:** Binaries that exit through `std::process::exit` can leave 0-byte `.profraw` files under `-Cprofile-generate`. Link a `.CRT$XLY` TLS callback flushing `__llvm_profile_write_file()` on `DLL_PROCESS_DETACH` only into the instrumented build (never shipped binaries).
- **Disable `sccache` during `-Cprofile-use`:** `sccache` does not hash `.profdata` file contents, so cached artifacts can silently omit PGO optimization.
- **Pass explicit `--target` when instrumenting:** Avoids instrumenting build scripts and proc-macros.
- **Separate train vs. benchmark data and require measurable wins:** Gate PGO adoption on byte-identical output parity plus a reproducible speedup over a control build, using interleaved rounds to cancel thermal/background drift.
- **Keep release builds portable by default:** Use `-C target-cpu=native` only as an explicit local opt-in; copying native binaries across fleet CPUs risks illegal-instruction crashes and splits `sccache` keys from CI.

If a profiler binary is missing or ETW access is denied, the harness reports `UNSUPPORTED` by default or `FAIL` when `--require-profile-tools` is set.

### Key CLI Controls

- `--template <standard|compact-llm|pr-summary|detailed-md>`: standardized output templates with fixed section order (use `compact-llm` for token-bounded LLM ingestion, `pr-summary` for collapsible GitHub PR comments, and `detailed-md` for full dispersion/PE/I/O/profiler dumps).
- `--runner <cargo-test|nextest>`: optionally run `cargo test` unit cases via `cargo nextest run`.
- `--cooldown-ms <0..=30000>`, `--affinity <mask>`, `--priority <normal|above-normal|below-normal>`: reproducible benchmark pinning and thermal/IO settle delay.
- `--timeout-scale <factor>`, `--prebuild-timeout-secs <N>`, `--fail-fast`: execution budget overrides.
- `--update-baseline <file>`: atomic temp-write + rename **only** when every selected case finishes `PASS` (refuses on `SKIP`, `FAIL`, or `--dry-run`).
- `--redact-paths`: replaces repo root and user profile prefixes with `<REPO>` / `<USER>` in emitted reports.

## 5. Baseline Comparison and Standardized Workflows

```powershell
cargo run --locked -p winrust-bench -- doctor --format json
cargo run --locked -p winrust-bench -- run --case self-probe --iterations 5 --warmup 1 --cooldown-ms 20 --affinity 0x0F --priority above-normal --template compact-llm --update-baseline target/baseline.json
cargo run --locked -p winrust-bench -- run --case bench-search-exclusions --iterations 2 --warmup 1 --profile llvm-lines --template pr-summary --redact-paths
cargo run --locked -p winrust-bench -- compare target/baseline.json target/candidate.json --max-latency-pct 10 --max-ram-pct 10 --format markdown
```

`compare` rejects missing or duplicate `id`s (exit `2`) and evaluates the **union** of baseline and candidate IDs: candidate `FAIL`/`REGRESSION` propagates first, baseline-only IDs report `MISSING_CANDIDATE` (exit `1`), a `PASS` baseline degraded to `SKIP`/`UNSUPPORTED`/`NOT_IMPLEMENTED` reports `REGRESSION` (exit `1`), and optional `cpu_cycles` and `binary_bytes` deltas are reported alongside latency and RAM.

## 6. Replacement-Target Parity and Expansion Guide

`winrust-bench gaps --format markdown` prints the live catalog from [`tools/winrust-bench/targets.json`](../../tools/winrust-bench/targets.json) across `implemented`, `partial`, `planned`, and `future-unscoped` targets (`services.msc`, `taskschd.msc`, `resmon.exe`, `msinfo32.exe`, Print Queue/OCR, Console/Terminal host).

Offline cases included in Phase 2: `diff-search-paging` (prebuilt `rs` pagination & exclusion tests), `unit-rtaskmgr`, `unit-wintools`, and `unit-topbar`, in addition to `self-probe`, `deps-parity`, `unit-workspace`, `unit-rust-search`, `feature-check-photoview`, `bench-search-exclusions`, `bench-search-snapshot`, `bench-zipx-core`, `e2e-picker-isolated`, and gated `vm-install-rollback`.

To add a new target or adapter:

1. Add the target entry to [`tools/winrust-bench/targets.json`](../../tools/winrust-bench/targets.json) with unique `id`, `component`, `windows_target`, `parity`, `implemented_capabilities`, `missing_capabilities`, and optional positive `budgets`.
2. Add cases with explicit `lane`, `tier`, `cwd`, positive `timeout_secs`, `requires_admin`, `requires_live_vm` (`true` for `e2e-vm`), and either `prebuild` or argv `program`/`args`.
3. Add `expect` assertions (`exact_tests_passed`, `min_tests_passed`, `output_contains`, `expected_search_hits`) so zero-test selectors fail loudly.
4. Annotate every new test selector with `Protects`, `Detects`, `Needs`, and `Breadcrumb` comments (see [`winrust-test-verify`](../../.agents/skills/winrust-test-verify/SKILL.md)).
5. Run `pwsh -NoProfile -File scripts/check.ps1 -p winrust-bench` and `python -X utf8 scripts/check-adr-lines.py --base origin/main`.

Related documentation: [`build-and-test.md`](build-and-test.md), [`qa.md`](qa.md), [`windows-internals-and-hdd.md`](windows-internals-and-hdd.md), [`ADR-0001`](../adr/0001-module-size-and-structure.md), and [`skills-and-tooling.md`](skills-and-tooling.md).
