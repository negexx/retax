# A host program: the program's per-thread data in slot 0

Status: approved on 2026-12-10.

## Goal

`retax run` gives a program's per-thread data the slot a Windows executable gets, slot 0, on every thread.

## Why

Windows numbers each module's per-thread data with a slot. An executable may be built to assume that its slot is 0,
and then it reads its data there without looking at its index ([`/GA`](https://learn.microsoft.com/en-us/cpp/build/reference/ga-optimize-for-windows-application)).
Today slot 0 belongs to `retax.exe`, and the program gets a later slot from its helper DLL. Such a program reads and
writes retax's data and whatever lies after it, and then crashes at random: an access violation, a corrupt heap or a
fail-fast. This is the seventh slice toward running a title.

## Non-goals

- Changing the program's code.
- Slot 0 for a DLL beside the program. A DLL reads its index, as Windows DLLs must.
- Slot 0 when `retax-loader` is used inside another process, as its tests do. That process already has an owner for
  slot 0.
- Telling the program its own path, or giving it the stack size its header asks for.
- The next console function that a program calls.
- Running a game in a test or in CI.

## Constraints

- Written from scratch. No code is copied or ported from emax or any other project.
- No game data in the repository, its issues or pull requests.
- The program's folder is never written to.
- A crash or exit of the program does not take the report with it (`docs/decisions/0003`).
- Windows x64, stable Rust pinned in `rust-toolchain.toml`, MSVC linker.

## Approach

`retax run` writes a **host program** into its run folder and starts it as the child process, in place of a second
copy of `retax.exe`.

- The host is a small executable that retax generates, as it generates helper DLLs today. Its thread-local directory
  holds the program's initial per-thread data, with the zero fill folded in. Windows gives the executable of a process
  slot 0, and sets up that data on every thread of the process, also threads that start before retax's code runs.
- retax's code becomes a DLL, built beside `retax.exe`. The host loads that file and no other, and the DLL does what
  the child does today. `retax` is then two files that stay together.
- retax places the program at the address its header prefers, and works that address into the initial data before it
  writes the host. So pointers in the data are right from the start. If the address is not free in the host, the run is
  refused with a message that names it.
- The loader writes 0 into the program's index and makes no helper DLL for the program. Before it runs the program, it
  checks that slot 0 holds the data, and refuses the run if not.
- Every program runs through the host, also one with no per-thread data.
- DLLs beside the program keep their helper DLLs.
- Thread starts and exits, end calls, stops and the report behave as they do today.

Rejected:

- **Changing the program's code** so that it reads its own slot. It edits the program, and a read made another way
  would still be missed.
- **Swapping two slots on each thread.** It writes a Windows structure that is not documented, and it must find every
  thread, including ones that started earlier.
- **Reserving a block for the program inside `retax.exe`.** ADR 0003 rejected it: the size is limited, and Rust cannot
  place it at the start of the slot's data.
- **One file**, with the DLL inside `retax.exe` and written out on each run. The build needs an extra step for it.

## Assumptions

- Windows gives a process's executable slot 0 when it has per-thread data. No public page states it. It was seen on
  Windows 11 build 26300. retax checks it on every run.

## Risks

| Risk | Mitigation |
|---|---|
| Security software blocks a freshly written executable in the temp folder | The run is refused with a message. Accepted, as for helper DLLs |
| The preferred address is not free in the host | The run is refused and names the address. The test programs and the owner's run show whether it happens |
| The host loads a planted DLL in place of retax's | It loads the file beside `retax.exe` by its full path. A test plants a file with that name elsewhere |
| End calls or thread events change because retax's code is now in a DLL | The existing `retax run` tests pass unchanged, and a new test covers `ExitProcess` |
| The DLL beside `retax.exe` is missing or from an older build | A missing DLL is reported. An older one is accepted: cargo builds both together |
| The program asks for its own path and gets the host's | Today it gets `retax.exe`'s. Neither is its folder. Accepted |
| A mistake in the generated file or in unsafe code corrupts memory | Test first; review of each task; branch review |

## Test seams

- `retax run`, against test programs under `test-titles`.
- The public functions of `retax-loader` that write the host and load a program into it, called from its tests.

## Acceptance criteria

- [ ] `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check`
  pass, the test crates pass fmt and clippy, and CI passes on Windows.
- [ ] Under `retax run`, a test program that reads slot 0 without its index finds its own initial values, including
  zeroed ones and a pointer into itself, on its main thread, on a thread it starts and on a thread-pool thread.
- [ ] A program with no per-thread data runs.
- [ ] A DLL beside the program with per-thread data still finds it through its index.
- [ ] Every existing `retax run` test passes, with the same expected output.
- [ ] The program's end calls are made when it calls `ExitProcess` under `retax run`.
- [ ] `retax.exe` and the DLL import only system DLLs.
- [ ] With the DLL missing, `retax run` says so and exits 1. A file with the DLL's name in the current folder or in the
  program's folder is not loaded.
- [ ] `docs/decisions/0008` records the host and what it replaces in ADR 0003, and `docs/roadmap.md` is updated.
- [ ] The owner has checked with their own program that a run with `--stop-on-missing` gets past its start-up.
  Nothing about that run is written to the repository.

## Open questions

None.
