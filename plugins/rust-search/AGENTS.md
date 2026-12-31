# rust-search (`rs`)

An own Cargo project (not in the workspace): it needs `panic = "unwind"` so that service threads cannot take the process down.
It has its own `target\` and `Cargo.lock`. Test with `cargo test` in this folder or `scripts\check.ps1`.

Installing it **disables Windows Search** and blocks SearchHost. Do not run `rs --serve`, `rs --install` or `rs-launcher` unless a person asked.

## Search performance on the David-Martel fork

The [ReFS watcher](src/refs/watch.rs) asks for 512 KiB per fixed drive to absorb file bursts during
index updates. Windows keeps a second buffer of the same size, and
[fixes the queue size on the first read](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-readdirectorychangesw);
the only documented limit is 64 KiB over a network. If opening or arming fails, the watcher retries with a fresh handle
and 512 KiB, then 64 KiB. Other drive types, including network and unknown drives, use 64 KiB directly.

An overflow says nothing about where events were lost, so the [whole drive is walked again](src/refs/mod.rs), by the
rules in [`pace.rs`](src/refs/pace.rs): 2 s after the first overflow, one walk's length after the second, and from the third
in a row at least three, so walking takes at most a quarter of the time (never over 15 minutes; back to 2 s after 5 quiet
minutes). The watch armed for that walk is 2 MiB, 8 MiB after overflows in a row.
[`follow.rs`](src/refs/follow.rs) reads the watch during the pause and during the walk, so a new file is normally found
within a fraction of a second. **A file whose event was lost is found by the next walk**: within 2 minutes after a single
overflow (walks under a minute) and under repeated ones while a walk takes under 25 s; else at most five walks later,
about 5 minutes with 55 s walks and 25 with 300 s walks. Meanwhile the index does not call itself complete, so a folder
search walks the folder itself. How long each walk took and each pause are written to `rs-search\refs-X.log` next to the
index (the service has no console).

A walk never writes the snapshot itself: the periodic writer does, at the pace of [`save_pause`](src/ntfs.rs).
The ReFS USN journal, which would not overflow like this, is not read.

Run `cargo test --locked --bin rs local_watch_retains_a_burst` with a writable local temp directory.
The test queues 384 creates before draining notifications and checks every name. For live comparisons,
record overflows, worker CPU time and bytes written over comparable workloads on the same volume.

For offsets below 1,000, [candidate selection](src/search/candidates.rs) keeps at most 1,000 tuples per
[scan chunk](src/index.rs), counts every eligible match and uses the slot ID to break ties.
[Pagination](src/search.rs) still ranks the global block by path. Deep pages use the full candidate list.
The two tables each start at most eight workers. Exclusion state still scales with the index.

Use the [in-memory benchmark](../../docs/agents/build-and-test.md) and compare peak process working set as well as
latency. Run `cargo test --locked --bin rs` here for the [candidate tests](src/search/candidates.rs) and
[page and exclusion checks](src/main.rs). Include both narrow and broad hit counts in a performance PR.

The [snapshot reader](src/index/snapshot.rs) takes ownership of the serialized bytes
on NTFS and ReFS. It checks table lengths, live counts, links and UTF-8 before moving
the name arena over the decoded tables. Keep the RSIDX002 format and arena-relative
offsets stable. A snapshot the journal has run past still answers at the start while the drive is scanned again, so
[`save_pause`](src/ntfs.rs) can write large indexes less often: about 11 GB a day at most per drive.
Run `cargo test --locked --bin rs snapshot` for round trips and malformed
inputs. From the repository root, measure peak working set including the original
index with `cargo run --locked -p winrust-bench -- run --case bench-search-snapshot --warmup 2 --iterations 11`.
This [fixture](src/main.rs) uses synthetic names and needs no running search service.

## Two programs

- `rs.exe` (`src/main.rs` + `src/{index,links,ntfs,search,install}.rs`): `rs <term>` searches file names. `rs --serve` keeps the index in memory, follows the USN journal and
  answers queries over one named pipe per NTFS drive. `rs --install` makes the server a SYSTEM scheduled task. Index slot = MFT record number.
- `rs-launcher.exe` (`src/bin/rs-launcher/`): the Alt+Space search card, Run mode, the mod runtime and the mod store window, split into focused submodules (`main`, `state`, `lifecycle`, `launch`, `mods`, `hotkeys`, `input`, `wndproc`, `menu`, `purge`, `format`, `ime`, `render_purge`, `render`).

The client side of the pipe is in `common/src/search/`; topbar uses it too. rust-explorer searches one folder with `\u{2}folder\u{2}\u{2}text`
(`search/folder.rs`, answered by `search.rs::list_named`); the reply says whether it has all names. If not (an older
service, or the journal is not read up to its end), it walks the folder after that.

| File / folder under `src/` | What |
|---|---|
| `main.rs`, `index.rs` (`index/snapshot.rs`), `ntfs.rs`, `search.rs` (`search/folders.rs`: which folders a request may show), `install.rs` | `rs.exe` named-pipe server, compact MFT index, USN journal tailing, query engine, and scheduled-task install |
| `refs/` | ReFS drives (no MFT): `walk.rs` builds the index, `watch.rs` and `tracker.rs` follow changes, `follow.rs` and `pace.rs` as above, `mod.rs` the service thread |
| `availability.rs` | the service waits for a volume that is attached or unlocked (BitLocker) after the boot tasks start; only access denied and a bad parameter end the wait |
| `io_prio.rs` | best-effort `IoPriorityHintVeryLow` (`SetFileInformationByHandle` with 8-byte-aligned `FILE_IO_PRIORITY_HINT_INFO`) for background scan/tail/snapshot-write handles, and `FILE_FLAG_SEQUENTIAL_SCAN` snapshot read/atomic-write helpers; interactive CLI scans stay at normal priority |
| `bin/rs-launcher/` | `rs-launcher.exe` UI, window procedure, input/IME, launch/mods/hotkeys, context menu, purge flow, and GDI/GDI+ rendering |
| `links.rs` | further names of hard linked files: read from the file table on the first scan (`common/src/mft_read.rs`), asked for again when the journal reports a change |
| `watch.rs` | breaks off a pipe client that sends no request or does not read its answer |
| `common.rs` | NTFS drive list and helpers shared by both programs; a cloud drive that looks like a disk (`winrust_common::location`) is neither offered, indexed by its boot task, nor listed |
| `quick.rs` | instant rows above file results: calculator, Windows tools and settings by name |
| `recent.rs` | search history |
| `run.rs`, `run/suggest.rs` | Run mode (Win+R through topbar), history, and suggestion ranking |
| `regsweep.rs` | registry traces of a deleted file: scan, back up to a `.reg`, then delete |
| `mods_rt.rs`, `mods_rt/{dispatch,kb,pace}.rs` | the runtime: `every` / `at` timers, `on` events, hooks, search rows, and text expansion (non-blocking `WH_KEYBOARD_LL` queue + pure `kb.rs` matcher on a worker thread) |
| `script.rs`, `script/{host,syntax,engine}.rs`, `script_host.rs` | the Rhai mod language, syntax preprocessor, sandboxed engine, and Win32 host bindings |
| `signed.rs` | checks `mods/verified.txt` against `mods/verified.sig` ("checked by a moderator") |
| `store_win.rs`, `store_win/{wnd,paint}.rs` | the mod store window, drawn by hand |
| `apps_win.rs`, `apps_win/paint.rs`, `apps_win/actions.rs` | the WinRust app store window; `actions.rs`: install and remove with their confirmations |
| `store_scroll.rs` | the wheel, keys and scroll bar of both store windows |
| `issue_win.rs` | in-app issue reporting dialog |

## Mods

`.rhai` mods run in a sandbox (`script.rs` and `script/{host,engine}.rs` decide what they may do); `.txt` mods (`common/src/mods.rs`) can run any command.
`mods/index.txt` must list every mod. Files in `mods/` are signed by the owner only after review: do not edit `verified.*` or run `scripts\sign-mods.ps1`.
