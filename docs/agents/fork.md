# Maintaining David-Martel/WinRust

Use the [build guide](build-and-test.md) on Windows. The fork tracks upstream changes for review.
Its main branch carries the [toolchain pin](../../rust-toolchain.toml), [build profiles](../../.cargo/config.toml)
and [CargoTools session](../../scripts/enter-fleet.ps1). Keep the search service's unwind behavior and the
static runtime. Test launcher scripting compatibility before updating Rhai beyond 1.27.

## Check Start row order before timing it

Run the [two cases](../../tools/winrust-bench/targets.json) from the workspace root.

```powershell
cargo run --locked -p winrust-bench -- run --case unit-start-order
cargo run --locked -p winrust-bench -- run --case bench-start-order --warmup 1 --iterations 7
```

[Upstream #4264](https://github.com/HuhDept/WinRust/pull/4264) moves grouping into
the [filter cache](../../plugins/topbar/src/fly/start/filter.rs). Drawing and row actions
must use the same app IDs. The [loader](../../plugins/topbar/src/fly/start/loader.rs)
discards singleton groups so a folder that shrinks to one shortcut loses its indentation.
The [layout](../../plugins/topbar/src/fly/start_pins_ui/layout.rs) refreshes settings.
Row lookup reuses the [loaded settings](../../plugins/topbar/src/start_prefs.rs).

The [fixtures](../../plugins/topbar/src/fly/start/start_tests.rs) check distinct row IDs even when labels repeat.
An isolated test process compares layout with action lookup before and after expanding a folder.
The benchmark checks every row
against a fixed order before timing, then repeats 128 times with 4,096 synthetic rows.
It includes allocating indices, computing Unicode headings, [stable sorting](../../plugins/topbar/src/fly/start/catalog.rs)
and checking output. The harness also measures process startup. These are CPU tests.
Before deployment, verify clicks, Enter, context-menu targets, style changes and folder
refresh in an isolated Windows desktop. Keep shell replacement out of automated tests.

| Reviewed selectors | Git blob | Review disposition |
|---|---|---|
| `row_parity_*`, `bench_start_sections` | `3befcc1f0f071a4d1df1372963b0951ac24e7993` | Rust reviewer accepted the positive folder control, independent order and child completion marker. |
| `unit-start-order`, `bench-start-order` | `c36ae1eea90a90f50e5ab84f6dd51409fcf48d34` | Rust reviewer accepted the exact three-test count and single ignored benchmark with its verification marker. |

## Check Task Manager memory accounting

Run `cargo run --locked -p winrust-bench -- run --case unit-memory-composition`
to verify [the memory bar](../../plugins/rtaskmgr-win32/src/draw/perf_items.rs)
without starting Task Manager. The [two fixtures](../../plugins/rtaskmgr-win32/src/draw/mod.rs)
check that modified pages count once and that separately sampled counters cannot
overfill either segment. The [catalog](../../tools/winrust-bench/targets.json) requires
both tests to pass. The sidebar reports total minus available, including modified
pages. The detailed in-use value excludes the separate modified segment.

## Configure a trusted checkout

Run these commands in a fresh clone of [the fork](https://github.com/David-Martel/WinRust).
If upstream already exists, verify its URL instead of adding it again.

```powershell
git remote add --no-tags upstream https://github.com/HuhDept/WinRust.git
git remote set-url --push upstream disabled://read-only
git config --local remote.pushDefault origin
git config --local push.default simple
git config --local pull.ff only
git config --local fetch.prune true
git remote -v
git config --show-origin --get core.hooksPath
```

Keep the standard branch fetch mapping on both remotes. A main-only refspec on even one
remote makes Git Guard 0.2.29 discard tracking evidence when computing the push range.
An initial topic push can then rescan already published history. For a main-only upstream,
run `git remote set-branches upstream '*'`, fetch both remotes and verify
`git rev-list HEAD --not --remotes=origin --count` before retrying. Investigate any
finding against the actual commit. Leave the scanner and signing checks enabled.

Check identity warnings against both histories. `git log --format='%h %G? %s' origin/main..HEAD`
distinguishes an unsigned original from a signed merge whose key is untrusted locally.
Compare imported objects with the pinned upstream hashes and check GitHub's verification result
on the matching repository. Keep the original authors. Never add keys to the trust store simply
to clear a warning. If identity enforcement rejects an import, stop and review the policy with the owner.

Use the ignored `worktrees/` directory for parallel checkouts. The
[search manifest](../../plugins/rust-search/Cargo.toml) declares its own workspace
so Cargo stops before reaching the outer checkout. Keep its separate lockfile and
unwind profile. To test this boundary, run `./scripts/check.ps1 -DependenciesOnly`
from the nested checkout after entering the fleet environment. Both locked trees
must report the same sha2 and zip versions.

On a Windows fleet machine with Git Guard, PowerShell 7 and CargoTools, review the
[downstream hook](../../.git-guard/pre-push.local), then run `git config --local winrust.fleetChecks true`.
Git Guard 0.2.29 replays the push refs after its identity, hygiene and policy checks.
The hook validates branch tips only from a clean tracked checkout at the pushed commit.
It runs the [dependency check](../../scripts/check.ps1) against both locked trees.
Tag operations and branch deletions do not build. Keep Git Guard's downstream retry cache off here
because the toolchain and ignored build inputs can change independently of the commit.
The full Windows checks still run separately before review and in [CI](../../.github/workflows/build.yml).

The [ADR self-test](../../scripts/test_check_adr_lines.py) commits only synthetic Rust files.
It copies the [checker](../../scripts/check-adr-lines.py) into the temporary checkout after each commit.
This prevents the host from linting an unrelated copy as part of each fixture. Real checker edits still
receive normal hooks. Run `uv run python -B -X utf8 scripts/test_check_adr_lines.py` for the self-test.

## Check advisories across workspace members

From the fork root, check the [workspace lockfile](../../Cargo.lock) with
`cargo audit` and `cargo deny --locked --workspace check advisories`.
Keep `--workspace` because the launcher alone misses dependencies of
[topbar](../../plugins/topbar/Cargo.toml) and
[oxid-settings](../../plugins/oxid-settings/Cargo.toml).
Both use [rust-glass](../../vendor/rust-glass/Cargo.toml), whose AccessKit
dependency pulls in D-Bus on Linux. Inspect that path from Windows with
`cargo tree --locked --workspace --target x86_64-unknown-linux-gnu -i zbus -i zvariant`.

For zbus 5.x, use 5.19.2 or later to address
[RUSTSEC-2026-0740](https://rustsec.org/advisories/RUSTSEC-2026-0740.html)
and use zvariant 5.15.2 or later to address
[RUSTSEC-2026-0741](https://rustsec.org/advisories/RUSTSEC-2026-0741.html).
Review the lockfile diff for unrelated changes to Windows dependency versions
and rerun `./scripts/check.ps1 -DependenciesOnly` after a targeted update.

## Select upstream changes

The [Monday review](../../.github/workflows/upstream-review.yml) compares both public branches
without checking out upstream files. Run it manually under Actions after a long idle period.
Its summary lists up to 100 candidate commits. A green comparison means the inventory succeeded.
Review merge resolutions and the full diff separately. Patch matching can miss squashed or rewritten equivalents.

```powershell
git fetch --all --prune
git switch main
git merge --ff-only origin/main
git log --right-only --cherry-pick --no-merges --reverse --oneline origin/main...upstream/main
git log --merges --oneline origin/main..upstream/main
git diff --stat origin/main...upstream/main
```

Inspect candidate patches and their prerequisites with `git show`. Prioritize correctness, crashes,
Windows compatibility and measured performance. Review changes to update keys, installers, workflows,
dependencies and scripts before executing anything. Create a topic branch from current main and use
`git cherry-pick -x <commit>` for independent changes. Keep the original author and cite the upstream
commit in the PR. For interdependent changes, merge a reviewed upstream tip on the topic branch and
inspect the resolutions. Never reset the fork to upstream. Avoid the GitHub sync button for selective updates.

When the full range passes review, preserve the upstream parent with a merge commit on the fork PR.
Verify `git merge-base --is-ancestor <reviewed-tip> origin/main` afterward. Squashing a whole
upstream range can make the weekly inventory list the same changes again.

## Qualify a change

Run the [full build and checks](build-and-test.md) on the exact candidate. Compare the payload to
[its manifest](../../payload.txt), run the relevant benchmark and record the compiler, job count,
target freshness, cache levels and exact output counts. Keep raw traces local. For suspected build bloat,
run `cargo llvm-lines --manifest-path plugins/rust-search/Cargo.toml --bin rs --target-dir target/ir`
with cargo-llvm-lines installed. IR lines indicate code-generation volume, not runtime cost.
Use [Samply](https://github.com/mstange/samply) with the matching bench PDB for CPU attribution.

Also test the affected package alone. For example, `pwsh -NoProfile -File scripts/check.ps1 -p photoview`
checks the [declared dialog features](../../plugins/photoview/Cargo.toml) without borrowing features
from another workspace member. The [decode result test](../../plugins/photoview/src/wndproc.rs)
checks the identity retained on an error screen. The [menu test](../../plugins/photoview/src/menu.rs)
checks that a replacement requires a reload. Neither test invokes the shell's recycle operation.

Push to origin and open a PR explicitly against David-Martel/WinRust. Check reviews and CI at its exact head.
Verify the merged tree against the tested commit before retiring the branch. The fork builds test artifacts.
The upstream developer release job is restricted to HuhDept. Keep installation, signing, update channels
and shell replacement separately authorized. Validate installation and rollback in a disposable Windows VM.

## Measure ZIP packing

From the repository root, run this [harness case](../../tools/winrust-bench/targets.json)
on each revision with the same [fixture](../../plugins/rust-explorer/src/jobs/archive.rs).
The harness needs Cargo on PATH and space for a 12 MiB source and its 96 MiB archive.

```powershell
cargo run --locked -p winrust-bench -- run --case bench-zip-pack-streams --max-jobs 8 --warmup 1 --iterations 7 --out target/zip-run.json
```

The fixture packs eight names from one deterministic source. It checks file and byte
counters, decompresses each named entry with an independent reader and compares every
block through EOF. A missing selector or completion marker fails the run. Compare peak
working set, CPU and wall time together. Wall time includes setup and validation.
The report's `inner_ms.zipx_pack_ours_ms` measures only the writer. Run `bench-zipx-core` separately for codec
throughput. Neither fixture measures shell responsiveness or spinning disk throughput.

The trial of [upstream #4341](https://github.com/HuhDept/WinRust/commit/bf45d787e006a768a1faf5af0a77cc6604259b5e)
against `f52f95ad` on Windows x64 with Rust 1.101.0 and warm bench binaries cut peak
working set from 244,492 to 23,564 KiB. Median elapsed time rose from 466 to 2,051 ms
over seven samples per revision. The writer alone went from 400 to 1,971 ms.
At 12 MiB the patch switches from parallel preparation to serial streaming. Keep the
fork's current writer pending a trial that limits total bytes in flight while retaining
parallelism. Check growing files, cancellation, small inputs, compressible content and
Windows ZIP compatibility before adopting a new cutover.
