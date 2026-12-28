---
name: winrust-perf-profile
description: "Benchmark, sample, and optimize WinRust hot paths, memory, disk I/O, and compile times with verified baselines."
license: MIT OR Apache-2.0
metadata:
  owner: "David-Martel/WinRust"
  version: "1.0.0"
---

# WinRust Performance and Profiling

Use this skill when benchmarking, CPU-sampling, reducing allocations, tuning HDD/SSD/NVMe I/O, or diagnosing compile-time bloat in WinRust. Background specs: [build-and-test.md](../../../docs/agents/build-and-test.md) and [windows-internals-and-hdd.md](../../../docs/agents/windows-internals-and-hdd.md).

## Measurement Workflow

Prefer the pure-Rust harness ([test-bench-architecture.md](../../../docs/agents/test-bench-architecture.md)) for repeatable runs, low-level telemetry, PE section sizes, variance flags, and baseline diffs:

```powershell
cargo run --locked -p winrust-bench -- doctor --format json
cargo run --locked -p winrust-bench -- run --case bench-search-exclusions --iterations 5 --warmup 1 --template compact-llm
cargo run --locked -p winrust-bench -- run --case bench-search-exclusions --iterations 2 --warmup 1 --profile llvm-lines --template pr-summary
cargo run --locked -p winrust-bench -- run --case self-probe --iterations 3 --warmup 1 --profile hyperfine --template compact-llm
cargo run --locked -p winrust-bench -- run --case self-probe --iterations 1 --profile timings
cargo run --locked -p winrust-bench -- run --case self-probe --iterations 5 --warmup 1 --cooldown-ms 20 --update-baseline target/baseline.json
cargo run --locked -p winrust-bench -- compare target/baseline.json target/candidate.json --max-latency-pct 10 --max-ram-pct 10
```

1. **Profile configuration:** Use `[profile.bench]` from [.cargo/config.toml](../../../.cargo/config.toml) (`debug = "line-tables-only"`, `strip = "none"`). Shipping release settings stay unchanged.
2. **Run one exact synthetic selector at a time:** Never run the entire ignored suite on a live desktop. Example in-memory search benchmark:

```powershell
cargo test --locked --manifest-path plugins/rust-search/Cargo.toml --profile bench --bin rs tests::bench_exclusions_over_1_5m_names_six_folders_deep -- --exact --ignored --nocapture
```

3. **Separate processes and warm-up:** Discard one warm-up run, then measure multiple fresh processes (for example, 7) and report median plus range. Record peak working set and exact output/match counts alongside wall time.
4. **CPU sampling:** Build with `--no-run`, then record with Samply against the exact test binary:

```powershell
samply record --save-only --output target/query.json -- <exe> <selector> --exact --ignored --nocapture
```

   Keep the matching PDB beside the trace. Never symbolize a trace with a PDB rebuilt from another commit. Keep traces, dumps, and PDBs local and untracked.
5. **Compile-time and codegen tracking:**

```powershell
cargo build --manifest-path plugins/rust-search/Cargo.toml --locked --bin rs --timings --target-dir target/probe
cargo llvm-lines --locked --manifest-path plugins/rust-search/Cargo.toml --bin rs --target-dir target/ir
```

   Treat `llvm-lines` output as code-generation volume, not runtime latency.

## Proven WinRust Optimization Patterns

- **Bound per-worker allocations:** On top-K queries (such as `rust-search` page 1–10 blocks), count every match while retaining only the best `K` candidates per worker chunk with deterministic tie-breaking. Cap hard-link/alias worker fan-out separately.
- **Event-driven over polling:** Prefer `SetWinEventHook` (scoped to `idProcess` when only Explorer matters), `FindFirstChangeNotificationW`, and `MsgWaitForMultipleObjectsEx` over `thread::sleep` loops or short periodic timers.
- **Schedule I/O per physical disk:** Use [common/src/storage/parse.rs](../../../common/src/storage/parse.rs) (`MediaKind::recommended_workers`): `Ssd | Nvme` = `cpus.clamp(1, 8)`, `UnknownConservative` = `cpus.clamp(1, 2)`, `Hdd` = `1`. Never promote USB bridges or virtual disks to SSD. Use `IoPriorityHintVeryLow` only for background work the user does not wait on.
- **Verify exact parity:** Every optimization must match the baseline output counts, ordering, and pagination on edge cases before claiming a win.
- **Windows PGO and `sccache` hygiene (from `uutils-windows`):**
  - If a binary exits via `std::process::exit` (`ExitProcess`), CRT `atexit` handlers do not run and `.profraw` files stay 0 bytes; link a `.CRT$XLY` TLS flush callback only into the `-Cprofile-generate` build and verify non-empty profiles before merging.
  - Disable `sccache` during `-Cprofile-use` (`.profdata` contents are not hashed), pass explicit `--target` so build scripts/proc-macros are not instrumented, and train on inputs separate from timed benchmarks.
  - Keep release builds portable x86-64 by default; opt into `-C target-cpu=native` only locally so fleet binaries stay portable and share `sccache` keys with CI.

## Required Evidence in a Performance PR

- Commit SHAs compared (before vs. after), Rust compiler version, job count, and target freshness.
- Median and range across runs, peak working set, and exact hit/row counts.
- Explicit scope boundary stating what was *not* measured (for example, live disk, service IPC, UI responsiveness, or ARM64).
