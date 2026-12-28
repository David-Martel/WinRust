# Cross-Agent Skills and Tooling

WinRust keeps reusable procedural skills in [`.agents/skills/`](../../.agents/skills/) following the open Agent Skills (`SKILL.md`) format. This single directory serves Codex CLI, Antigravity/Gemini, and Claude Code without duplicating prose or tracking client-specific state files.

## Why `.agents/skills/` Is Canonical

- **Open discovery path:** Codex CLI, Antigravity/Gemini, and Cursor discover workspace skills directly under `.agents/skills/<name>/SKILL.md` with progressive disclosure (only `name` and `description` load at startup).
- **Respects repository ignore rules:** [`.gitignore`](../../.gitignore) ignores `**/.claude/*` (except `.claude/settings.json`) and `CLAUDE.md`. Storing skills in `.agents/skills/` keeps repo tracking clean and respects upstream conventions.
- **Claude Code reuse (opt-in, untracked):** Claude Code instruction loading of [`AGENTS.md`](../../AGENTS.md) depends on project instructions mode and any existing `CLAUDE.md` (see [Claude Code memory docs](https://code.claude.com/docs/en/memory)). Developers who want native `.claude/skills/` discovery can create a local untracked junction without modifying `.gitignore`:

```powershell
New-Item -ItemType Junction -Path .claude\skills -Target (Resolve-Path .agents\skills)
```

## Skill Inventory

| Skill | Focus | Sidecars / References |
|---|---|---|
| [`winrust-build-fleet`](../../.agents/skills/winrust-build-fleet/SKILL.md) | Three Cargo projects, pinned toolchain, `enter-fleet.ps1`, `payload.txt` packaging, lockfile parity | `agents/openai.yaml` |
| [`winrust-win32-safety`](../../.agents/skills/winrust-win32-safety/SKILL.md) | `unsafe`/FFI soundness, Handle/ImageList ownership, Win11 24H2+, elevated safety, ADR-0001 | `agents/openai.yaml`, [`references/pragmatic-rust-checklist.md`](../../.agents/skills/winrust-win32-safety/references/pragmatic-rust-checklist.md) |
| [`winrust-perf-profile`](../../.agents/skills/winrust-perf-profile/SKILL.md) | `[profile.bench]`, single-selector benchmarks, Samply+PDB, `llvm-lines`, HDD/SSD/NVMe topology | `agents/openai.yaml` |
| [`winrust-test-verify`](../../.agents/skills/winrust-test-verify/SKILL.md) | Selector rationales, failing-first tests, Russian test locale, `[[test]]` targets, pre-PR gates | `agents/openai.yaml` |
| [`winrust-fork-coord`](../../.agents/skills/winrust-fork-coord/SKILL.md) | `agent-bus` claims/messages, worktree isolation, selective `HuhDept/WinRust` sync, Git Guard | `agents/openai.yaml` |

Existing domain docs under `docs/agents/` remain authoritative: [`architecture.md`](architecture.md), [`build-and-test.md`](build-and-test.md), [`fork.md`](fork.md), [`gotchas.md`](gotchas.md), [`qa.md`](qa.md), [`shortcuts.md`](shortcuts.md), and [`windows-internals-and-hdd.md`](windows-internals-and-hdd.md). Skills route to those docs rather than copying them.

## Layered Reuse: Skills vs. CLI vs. MCP/HTTP

Keep each layer focused on one job so definitions stay small and reusable across agents:

| Layer | Responsibility | Where it lives | Context cost |
|---|---|---|---|
| **Skills** | Procedural workflows, invariants, and decision gates | `.agents/skills/<name>/SKILL.md` (+ optional `references/`, `scripts/`) | Low (metadata only until activated) |
| **CLI tools** | Deterministic build, check, packaging, bus, and GitHub operations | Repo [`scripts/`](../../scripts/), `cargo`, `agent-bus.exe`, `gh` | Zero until invoked |
| **MCP / HTTP servers** | Live LSP navigation, structural AST queries, or persistent external APIs | Per-client user config (never commit secrets, tokens, or private endpoints) | High (schemas loaded per session) |

### Client Configuration Mapping

Do not commit machine-local endpoints, credentials, or user home paths into WinRust. Configure optional shared MCP servers per client (see [Claude Code MCP docs](https://code.claude.com/docs/en/mcp) and [Gemini CLI MCP docs](https://geminicli.com/docs/tools/mcp-server/)):

| Capability | Preferred CLI / Repo tool | Optional MCP server | Codex CLI | Antigravity | Gemini CLI | Claude Code |
|---|---|---|---|---|---|---|
| Build, clippy, tests, lockfile check | [`scripts/check.ps1`](../../scripts/check.ps1), [`scripts/build-all.ps1`](../../scripts/build-all.ps1), [`tools/winrust-bench`](../../tools/winrust-bench/Cargo.toml) | none (use CLI) | `enter-fleet.ps1` + shell | shell | shell | shell |
| Rust LSP navigation & diagnostics | `rust-analyzer` | `serena` (stdio) | `~/.codex/config.toml` | `~/.gemini/config/mcp_config.json` | `~/.gemini/settings.json` | `~/.claude.json` (`claude mcp add`) |
| Structural search & panic rules | `ast-grep` / `sg` | `ast-grep` (stdio) | `~/.codex/config.toml` | `~/.gemini/config/mcp_config.json` | `~/.gemini/settings.json` | `~/.claude.json` (`claude mcp add`) |
| Multi-agent messaging & claims | `agent-bus.exe` | `agent-bus` (stdio or Streamable HTTP) | `~/.codex/config.toml` | `~/.gemini/config/mcp_config.json` | `~/.gemini/settings.json` | `~/.claude.json` (`claude mcp add`) |
| PRs, issues, CI checks | `gh` CLI | `github` (Streamable HTTP) | `~/.codex/config.toml` | `~/.gemini/config/mcp_config.json` | `~/.gemini/settings.json` | `~/.claude.json` (`claude mcp add`) |

Antigravity native plugins use `.agents/plugins/<name>/plugin.json` plus root `mcp_config.json` (Stdio or Streamable HTTP; legacy SSE is unsupported). Gemini CLI configures MCP servers in `settings.json` (user `~/.gemini/settings.json` or project `.gemini/settings.json`). Claude Code stores user-scope MCP configuration in `~/.claude.json`; prefer `claude mcp add` over editing JSON by hand. Codex reads optional UI metadata and invocation policy from each skill's `agents/openai.yaml` sidecar (keeping `allow_implicit_invocation: true` by default).

## Task-to-Skill Routing

| Task | Activate skill | First command / reference |
|---|---|---|
| Build, package, fleet cache, lockfiles | `winrust-build-fleet` | [`scripts/check.ps1`](../../scripts/check.ps1) |
| Win32, COM, `unsafe`, 24H2+, elevated code | `winrust-win32-safety` | [`windows-internals-and-hdd.md`](windows-internals-and-hdd.md) |
| Benchmarks, Samply, memory, HDD/SSD/NVMe I/O | `winrust-perf-profile` | [`test-bench-architecture.md`](test-bench-architecture.md), [`build-and-test.md`](build-and-test.md) |
| Adding tests, visual checks, pre-PR verification | `winrust-test-verify` | [`test-bench-architecture.md`](test-bench-architecture.md), [`qa.md`](qa.md) |
| `agent-bus` coordination, worktrees, upstream sync | `winrust-fork-coord` | [`fork.md`](fork.md) |

## Authoring and Validation Checklist

1. **Frontmatter:** `name` matches the folder name (lowercase, digits, hyphens, `<= 64` chars). Keep `description` discriminating and `<= 120` chars so cross-agent startup catalogs stay compact.
2. **Sidecar:** Include `agents/openai.yaml` with quoted strings, `interface.short_description` (`25..64` chars), and `interface.default_prompt` naming `$<skill-name>`.
3. **Progressive disclosure:** Move conditional lookup tables and checklists to `references/`; link every reference with relative Markdown paths.
4. **No duplication or filler:** Link existing `docs/agents/` files instead of copying prose. Use short declarative sentences. Keep credentials, host paths, and private network addresses out of Git.
5. **Attribution:** Honor [`.github/workflows/no-claude-credit.yml`](../../.github/workflows/no-claude-credit.yml) and [`CONTRIBUTING.md`](../../CONTRIBUTING.md).
6. **Validate:**

```powershell
# Resolve quick_validate.py from your installed skill-creator directory.
$validator = '<path-to-skill-creator>/scripts/quick_validate.py'
foreach ($s in Get-ChildItem .agents/skills -Directory) {
    uv run --with pyyaml python -B $validator $s.FullName
    if ($LASTEXITCODE) { throw "Skill validation failed: $($s.Name)" }
}
uv run python -X utf8 scripts/check-adr-lines.py --base origin/main
if ($LASTEXITCODE) { throw 'ADR-0001 line check failed' }
```
