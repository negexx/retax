# The title drive `G:`

Status: draft, not approved.

## Goal

Under `retax run`, a program that opens its files as `G:\...` gets the files of its own folder, and nothing it does through `G:` changes that folder.

## Why

A console title finds the files of its package on drive `G:`. Microsoft documents that the installed game data is mapped to `G:` and is read-only for the running game in packaged builds ([local storage](https://learn.microsoft.com/en-us/gaming/gdk/docs/features/console/storage/local-storage)). A PC has no such drive, so each lookup fails and the title cannot read its own data.

## Non-goals

- Other console drives, until a program asks for one.
- Files opened through the storage factory of `XCRDAPI.dll`. That is a later slice, which uses the same path rule.
- Relative paths, the working folder, and what `GetModuleFileNameW` answers.
- Loading a DLL from `G:` with `LoadLibraryW`.
- Calls that a program finds with `GetProcAddress`, and calls that Windows' own DLLs make for it.
- A folder that takes the writes.

## Constraints

- The program's folder is never modified.
- A stand-in answers an import of the program and of each DLL beside it (`retax-loader`).
- One library per layer ([ADR 0002](../decisions/0002-one-library-per-layer.md)): the new code is the crate `retax-files`.
- `retax_child.dll` links the C runtime statically, so a stand-in for a C runtime function calls the one in `ucrtbase.dll`, which the program uses.
- Nothing in the repository names a program, its paths or its files.

## The path rule

A path is on the title drive when it starts with `G:`, in either case, after an optional `\\?\`. Windows normalizes it first (`GetFullPathNameW`), so `.` and `..` cannot go above the root of the drive. What follows `G:\` is then appended to the program's folder. Every other path reaches Windows unchanged. On a PC that has its own `G:` drive, the program still gets its folder.

## Reading and writing

A call that only reads is answered from the program's folder. A call that could write, create, delete, rename or change attributes is refused on `G:` and never reaches the folder:

- `CreateFileW` and its relatives are answered only for a read access, an existing file and no delete on close.
- The handle calls (`ReadFile`, `FindNextFileW` and so on) need no stand-in: a handle opened for reading cannot write.

## Approach

Not chosen yet.

1. **Stand-ins at the import table.** retax answers the file functions that the program and its DLLs import, as it answers other imports today. It changes no Windows code and needs one stand-in for each function. It fails for a `G:` path that does not come through an import, such as one given to a function found with `GetProcAddress`.
2. **Patched Windows functions.** retax rewrites the start of the file functions in the child process, so every caller is covered, Windows' own DLLs included. It needs code that moves machine instructions, either a new dependency or our own unsafe code. It fails if Windows changes the start of those functions, and for calls that go to `ntdll.dll` directly.

Rejected: a `G:` drive letter made by Windows, for the process or the session (a device map, `DefineDosDevice`, `subst`). A drive letter cannot be made read-only, so writes would reach the program's folder.

Rejected: changing the path strings in the program. retax does not patch the program's code or data ([ADR 0008](../decisions/0008-host-program-and-slot-zero.md)).

## Covered functions

Not chosen yet.

1. Every function with a path that the program or a DLL beside it imports, about 25, with the C runtime's.
2. Only those that the program itself imports, about 15.
3. Only what a run needs today, and more when a later run needs it. A function left out fails without a message.

## Risks

- A file call that retax does not cover reaches Windows with the `G:` path and fails there without a message. Accepted: a run shows it.
- A mapped path longer than 260 characters fails unless Windows allows long paths. Accepted for now.
- A program that expects to write on `G:` gets an error, as on a read-only drive.
- This slice does not protect the folder against a write through another path. Nothing changes there.

## Test seams

- The path rule: a public function of `retax-files` from a path to the mapped path.
- The stand-ins of `retax-files`, called on a temporary folder.
- `retax run` on a new test program that reads and tries to write through `G:`.

## Acceptance criteria

- [ ] Under `retax run`, the test program reads a file of its own folder through `G:`, with both slash directions and either letter case, by each covered reading call.
- [ ] Each covered writing call on `G:` returns an error, and the program's folder is the same byte for byte after the run.
- [ ] `G:\..\name` finds `name` in the program's folder, not in its parent.
- [ ] A path on another drive and a relative path reach Windows unchanged.
- [ ] `cargo check`, `cargo test`, `cargo clippy -D warnings` and `cargo fmt --check` pass.

## Open questions

1. Where the redirect sits.
2. Which functions are covered.
