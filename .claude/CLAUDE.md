# Project memory

Workflow: ultraflow. Choose a mode before any change:
- fast: docs, typos, config, small isolated bug with an obvious cause
- standard: features, multi-file changes, ordinary refactors
- critical: auth, security, concurrency, unsafe code, payments, architecture, migrations

## Commands

| Task | Command |
|---|---|
| typecheck | `cargo check --workspace --all-targets` |
| test | `cargo test --workspace` |
| lint | `cargo clippy --workspace --all-targets -- -D warnings` |
| format | `cargo fmt --all -- --check` |

From Git Bash, prefix every cargo command with the MSVC linker folder, or `/usr/bin/link` shadows `link.exe` and linking fails:

```sh
PATH="$(dirname "$(which -a link | grep -i '/MSVC/' | head -1)"):$PATH" cargo test --workspace
```

## Model routing

Source: the ultraflow plugin's config/models.json.

| Role | Model | Effort |
|---|---|---|
| orchestrator | this session | high |
| implementer | claude-haiku-5-5 | xhigh |
| reviewer | claude-haiku-5-5 | xhigh |
| planner | claude-opus-5-5 | medium |
| researcher | opencode: commandcode/deepseek/deepseek-v4.1-flash | max |
| explorer | opencode: commandcode/deepseek/deepseek-v4.1-flash | max |
| branch-reviewer | codex: gpt-6.2-sol | high |

## Issue tracker

Tracker: github. GitHub Issues through gh when this is a GitHub repo, docs/backlog.md otherwise.

## Rules

- Destructive shell commands are blocked by the guard hook; ask the user to run them.
- Never commit or print .env files or secrets.
- Every behaviour change gets a test first where the code allows it.
- Record architecture decisions as ADRs in docs/decisions/.
- Keep this file under 200 lines.
- retax is written from scratch. Never copy code from emax or any other project.
- No decryption, copy-protection bypass, keys, SDK headers or game data in the repository.
- Before writing code that uses a library, crate, CLI or CI action API that the repository does not already use, look it up with ctx7: `npx ctx7@latest library <name> "<question>"`, then `npx ctx7@latest docs <id> "<question>"`. Name what you checked in your report, or say that ctx7 failed. Keep project names and code out of queries.
- Each slice's pull request updates `docs/roadmap.md`, marking the slice done and saying what comes next.
