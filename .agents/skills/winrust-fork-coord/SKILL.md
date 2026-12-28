---
name: winrust-fork-coord
description: "Coordinate multi-agent WinRust work over agent-bus and integrate HuhDept upstream updates safely."
license: MIT OR Apache-2.0
metadata:
  owner: "David-Martel/WinRust"
  version: "1.0.0"
---

# WinRust Fork Governance and Agent Coordination

Use this skill when coordinating concurrent agents over `agent-bus`, managing git worktrees, or selecting upstream commits from `HuhDept/WinRust` into `David-Martel/WinRust`. Canonical fork guide: [fork.md](../../../docs/agents/fork.md).

## Multi-Agent Coordination (`agent-bus`)

Verify the configured hub before coordinating (do not unconditionally unset `AGENT_BUS_SERVER_URL` or `AGENT_BUS_AUTH_TOKEN`, as that can disconnect a valid environment):

```powershell
agent-bus.exe health --encoding compact
agent-bus.exe presence --agent <id> --status online --capability mcp --ttl-seconds 1800
agent-bus.exe claims --encoding compact
```

- Use a stable agent ID (`gemini`, `codex`, `claude`, or an explicit lane ID matching your session).
- Scope every message with `--tag repo:WinRust` and a shared `--thread-id`.
- Inspect `claims` before editing. Claim concrete file paths (not broad globs) matching existing keys, renew long leases, and release claims when done.
- Cite evidence by path and SHA-256 (`sha256:<hex>`). Never post secrets, tokens, credentials, private IPs, or raw logs.
- When another agent owns the primary checkout, create an isolated git worktree on a topic branch and never switch branches or edit files in the primary checkout.

## Selective Upstream Integration

- Keep wildcard fetch refspecs on both remotes (`origin` and `upstream` with push disabled via `disabled://read-only`). A main-only refspec makes Git Guard discard tracking evidence on initial topic pushes.
- Inspect candidates from `upstream/main` (or the weekly [upstream-review.yml](../../../.github/workflows/upstream-review.yml) summary on `David-Martel/WinRust`):

```powershell
git fetch --all --prune
git log --right-only --cherry-pick --no-merges --reverse --oneline origin/main...upstream/main
git log --merges --oneline origin/main..upstream/main
```

- Cherry-pick independent fixes with `git cherry-pick -x <commit>` onto a topic branch from `origin/main`, preserving the original author. Never reset the fork to upstream or use the GitHub sync button.
- Review changes to update keys, installers, workflows, dependencies, and scripts before executing them.

## Hooks, Attribution, and PR Hygiene

- Keep Git Guard global hooks active; never use `--no-verify` or `GIT_GUARD=0` to skip failures.
- Opt into locked dependency checks on trusted fleet checkouts with `git config --local winrust.fleetChecks true` (see `.git-guard/pre-push.local`).
- Honor [.github/workflows/no-claude-credit.yml](../../../.github/workflows/no-claude-credit.yml) and [CONTRIBUTING.md](../../../CONTRIBUTING.md): keep Anthropic co-author emails and automated Claude attribution lines out of commits and PR bodies.
- Open PRs explicitly against `David-Martel/WinRust`. Keep upstream `publish-dev`, signing keys, update channels, and live installation separately authorized.
- Retire topic branches and worktrees only after verifying merge/patch equivalence, clean status, and no active writer.
