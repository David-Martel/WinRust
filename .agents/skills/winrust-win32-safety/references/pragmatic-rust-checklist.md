# Pragmatic Rust Guidelines Checklist for WinRust

Condensed subset of Microsoft's Pragmatic Rust Guidelines mapped to WinRust conventions. Read when reviewing API design, `unsafe`, docs, or crate boundaries. Back to [SKILL.md](../SKILL.md).

## Applicable Rules

| ID | Rule | WinRust application |
|---|---|---|
| `M-DESIGN-FOR-AI` | Idiomatic APIs, clear docs, strong types, testable seams | Keep pure logic free of Win32 calls so unit tests run headless without shell changes. |
| `M-UNSAFE` / `M-UNSOUND` | Restrict `unsafe` to FFI, novel abstractions, or proven perf; never ship unsoundness | Every `unsafe` Win32/COM/MFT call requires invariants documented in `// SAFETY:` comments. |
| `M-UNSAFE-IMPLIES-UB` | Mark `fn` as `unsafe` only when misuse can cause UB | Safe wrappers must validate lengths, null pointers, UTF-16 slices, and handle lifetimes. |
| `M-ISOLATE-DLL-STATE` | Keep state portable across DLL/process boundaries | WinRust plugins are separate executables communicating via files, pipes, and registry rather than shared DLLs. |
| `M-STRONG-TYPES` | Prefer newtypes and `PathBuf` over raw primitives | Use typed `HWND`/`HANDLE` wrappers, `Shortcut`, `Stamp`, and `PathBuf` instead of raw integers or `String`. |
| `M-CANONICAL-DOCS` | Summary line plus `# Errors`, `# Panics`, `# Safety` where relevant | Apply to `common/` public items and new pure submodules. |
| `M-FIRST-DOC-SENTENCE` | Keep opening doc sentence concise (~15 words) | Helps skimmable module summaries and agent retrieval. |
| `M-LINT-OVERRIDE-EXPECT` | Prefer `#[expect(lint, reason = "...")]` over bare `#[allow]` | Use on new suppressions; leave existing workspace lint allows untouched unless cleaning that crate. |
| `M-MOCKABLE-SYSCALLS` | Abstract OS/clock/I/O calls when testing fragile paths | Inject callbacks/closures or traits (as in `photoview::menu::delete_target` or pure planners). |
| `M-FEATURES-ADDITIVE` | Keep Cargo features strictly additive | Verify changed crates standalone with `cargo check --locked -p <pkg>` to catch workspace feature-unification leaks. |
| `M-HOTPATH` / `M-THROUGHPUT` | Profile before optimizing; batch work; sleep when idle | Prefer event hooks, bounded per-worker buffers, and per-disk concurrency limits. |
| `M-SMALLER-CRATES` | Split coherent subsystems when compile times grow | Group feature files into submodules per [ADR-0001](../../../../docs/adr/0001-module-size-and-structure.md). |

## Intentional WinRust Divergences

- **Formatting:** [rustfmt.toml](../../../../rustfmt.toml) disables `cargo fmt`; code is hand-formatted. Match surrounding style.
- **Global allocator:** Do not add `mimalloc` by default. Most plugins are small size-tuned utilities (`opt-level = "s"`); adopt a custom allocator only with benchmark evidence showing net gain against binary size.
- **Application error crate:** Most plugins use `Result<T, String>` or lightweight local error types to stay tiny without pulling `anyhow`/`eyre` across 18 binaries. Follow the crate's existing error convention.
- **Workspace clippy allows:** Root [Cargo.toml](../../../../Cargo.toml) intentionally allows Win32-heavy style lints (such as `not_unsafe_ptr_arg_deref` and `too_many_arguments`). Do not tighten workspace-wide allows in an unrelated PR.
