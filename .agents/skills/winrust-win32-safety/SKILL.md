---
name: winrust-win32-safety
description: "Apply Win32, COM, unsafe, elevated-process, and ADR-0001 safety rules when editing WinRust Rust code."
license: MIT OR Apache-2.0
metadata:
  owner: "David-Martel/WinRust"
  version: "1.0.0"
---

# WinRust Win32, Unsafe, and Module Safety

Use this skill when writing or reviewing `unsafe` code, Win32/COM calls, GDI/ListView handles, shell hooks, elevated code paths, or installer modules in WinRust.

Primary references: [windows-internals-and-hdd.md](../../../docs/agents/windows-internals-and-hdd.md), [gotchas.md](../../../docs/agents/gotchas.md), [0001-module-size-and-structure.md](../../../docs/adr/0001-module-size-and-structure.md), and [pragmatic-rust-checklist.md](./references/pragmatic-rust-checklist.md).

## Soundness and `unsafe`

- Treat every `unsafe` block as an undefined-behavior proof obligation (`M-UNSAFE`, `M-UNSOUND`). Add a `// SAFETY:` comment stating the upheld invariants before each non-trivial `unsafe` block.
- Never allow unsound APIs, dangling pointers, unvalidated raw casts, aliasing violations, or `static mut`.
- Wrap OS handles (`HANDLE`, `HWND`, `HDC`, `HGDIOBJ`, `HIMAGELIST`) in RAII types implementing `Drop`, or pair creation and cleanup clearly in one narrow scope.
- **ListView image lists:** When a caller or test destroys an `HIMAGELIST` after destroying a `SysListView32` control, set `LVS_SHAREIMAGELISTS` before sending `LVM_SETIMAGELIST`; otherwise Windows frees the image list with the control and a later `ImageList_Destroy` double-frees it.
- Keep `winrust-common` and plugin modules free of leaked third-party types in internal seams where `std` types suffice.

## Panic Boundaries

- Workspace crates set `panic = "abort"` in `[profile.release]` (dev and test harnesses unwind). Do not rely on `Drop` cleanup after a panic in shipping builds of `topbar`, `rust-explorer`, or `wintools`. Never cloak foreign windows (`SetCloak`) without an external watchdog process to restore them.
- `plugins/rust-search` compiles with `panic = "unwind"`. Propagate worker thread panics with `std::panic::resume_unwind(payload)` so the service boundary handles them rather than silently returning partial counts or broken pagination.

## Windows 10/11 (24H2+) Rules

- Gate undocumented COM IIDs and vtable slots (`IVirtualDesktopManagerInternal`) on `(build, ubr)` via `ntdll!RtlGetVersion` plus registry `UBR`, and fail soft.
- Raised Desktop (26100+): check `WS_EX_NOREDIRECTIONBITMAP` on `Progman` before selecting the child `WS_EX_LAYERED` host vs. legacy `WorkerW`.
- Validate `Shell_TrayWnd` against the `explorer.exe` PID before trusting it (use the helper in `common/src/settings/explorer.rs`).
- Never make outgoing COM calls inside a sent message (`InSendMessage()`); post to your window first.
- Keep `WH_KEYBOARD_LL` callbacks lock-free and I/O-free: enqueue events onto a non-blocking channel and return immediately so Windows does not silently remove the hook.
- Never inject DLLs into `explorer.exe`/`dwm.exe`, never bypass `UCPD.sys` (degrade denied writes via `ucpd_soft`), and never disable `pagefile.sys`, `DefragSvc`, `DoSvc`, or `SysMain`.

## Elevated Process and Installer Safety

- Start elevated binaries with `winrust_common::launch::trust_env()`. Load optional DLLs with `LOAD_LIBRARY_SEARCH_SYSTEM32`. Pass `-q` first to `curl.exe`.
- Perform user-profile file mutations only inside `launch::as_user` so junctions cannot redirect elevated writes into system directories.
- Remember MSIX private HKCU virtualization: start installers/updaters through `explorer.exe` when invoked from a packaged shell.
- Record old values in the per-plugin change journal (`src/install/journal.rs`) before any system write. Never leave `FreeConsole()` invalid stdio handles inherited by child processes.

## Module Structure (ADR-0001)

- Target `<= 300` lines and never exceed `500` lines for new or refactored Rust files (excluding `#[cfg(test)]` and documented data-table/FFI exceptions).
- Split at real seams into feature submodules (`feature/mod.rs` + cohesive helpers). Keep pure Win32-free logic in small unit-testable modules.
- Do not touch `scripts/check-adr-lines.py` limits to silence growth; refactor instead.
