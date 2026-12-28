---
name: winrust-test-verify
description: "Write selector-documented tests and run WinRust verification gates before claiming work complete."
license: MIT OR Apache-2.0
metadata:
  owner: "David-Martel/WinRust"
  version: "1.0.0"
---

# WinRust Testing and Verification

Use this skill when adding tests, reviewing test quality, or running pre-PR verification in WinRust. See also [qa.md](../../../docs/agents/qa.md) and [build-and-test.md](../../../docs/agents/build-and-test.md).

## Test Authoring Standard

Above every new or changed test selector (or named parameter group), add a short comment stating:

- **Protects:** the behavior, risk, or contract guarded.
- **Detects:** the concrete failure caught and its user impact.
- **Needs:** prerequisites (`none`, temp dir, isolated desktop, live VM); report missing prerequisites as skip/unsupported, never as pass.
- **Breadcrumb:** source file path exercised.

Name tests after observable behavior (for example, `failed_decode_keeps_only_the_current_file_identity`), not generic function numbers.

## Anti-Reward-Hacking Rules

- Write regression tests to fail first against the buggy code, then pass with the fix; quote the failing-first output in the PR.
- Never weaken an assertion, widen a tolerance, add `#[ignore]`, or swallow errors just to pass a gate.
- Every checker, hook, or gate ships with at least one failing (negative) input and one passing (positive) control.
- Call the real implementation under test; avoid mock-everything tests and tautological assertions.

## WinRust-Specific Test Rules

- **Localization:** Unit tests always run with Russian text active. Use `lang!()` / `en!()` in tested code instead of `lang()`.
- **Installer tests:** `plugin-launcher` sets `test = false` (admin manifest). Place pure installer logic in modules registered as `[[test]]` targets in [Cargo.toml](../../../Cargo.toml) using only `std` and `t!`/`tf!`.
- **No live shell mutations:** Never run `topbar`, `rs --serve`, `rust-explorer --desktop`, or `plugin-launcher install|uninstall|update|rollback` unless a person explicitly asked.
- **Safe UI checks:** Use `scripts/shot-window.ps1 <app> out.png` or `scripts/shot-all.ps1` for visual checks.
- **Feature isolation:** When modifying `Cargo.toml` features or imports, run `cargo check --locked -p <pkg> --all-targets` so workspace feature unification cannot mask missing dependencies.

## Pre-PR Verification Stack

```powershell
pwsh -NoProfile -File scripts/check.ps1
pwsh -NoProfile -File scripts/check.ps1 -DependenciesOnly
cargo run --locked -p winrust-bench -- run --tier fast --template pr-summary
uv run python -X utf8 scripts/check-adr-lines.py --base origin/main
uv run python -B -X utf8 scripts/test_check_adr_lines.py
```

See [test-bench-architecture.md](../../../docs/agents/test-bench-architecture.md) for lane gates, `--template compact-llm|pr-summary`, `--update-baseline`, and `compare`.

Keep Git Guard's ast-grep blocking trio clean on touched `.rs` files: `avoid-static-mut`, `no-glob-reexport`, and `unsafe-with-panic`. In your final handoff, cite exact commands run, pass/fail/ignored counts, and any untested surfaces (live VM, multi-monitor, ARM64).
