# The title drive `G:`

Status: approved. See [ADR 0010](../decisions/0010-title-drive-through-stand-ins.md).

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
- File functions that the covered list does not name.
- A folder that takes the writes.

## Constraints

- The program's folder is never modified.
- A stand-in answers an import of the program and of each DLL beside it (`retax-loader`).
- One library per layer ([ADR 0002](../decisions/0002-one-library-per-layer.md)): the new code is the crate `retax-files`.
- `retax_child.dll` links the C runtime statically, so a stand-in for a C runtime function calls the one in `ucrtbase.dll`, which the program uses.
- Nothing in the repository names a program, its paths or its files.

## Approach

retax answers the file functions that a program imports with its own stand-ins, as it answers other imports today. A stand-in whose path is not on `G:` passes its arguments to the Windows function unchanged.

Rejected:

- **Patched Windows functions.** It would cover every caller, but needs code that moves machine instructions, and fails if Windows changes the start of those functions.
- **A `G:` drive letter made by Windows**, for the process or the session (a device map, `DefineDosDevice`, `subst`). A drive letter cannot be made read-only, so writes would reach the program's folder.
- **Changing the path strings in the program.** retax does not patch the program's code or data ([ADR 0008](../decisions/0008-host-program-and-slot-zero.md)).

## Covered functions

The covered file functions with a path:

| Imported from | Functions |
|---|---|
| `api-ms-win-core-file-l1-1-0.dll` | `CreateFileW`, `CreateDirectoryW`, `DeleteFileW`, `FindFirstFileW`, `GetDiskFreeSpaceExW`, `GetFileAttributesA`, `GetFileAttributesW`, `GetFileAttributesExW`, `RemoveDirectoryW`, `SetFileAttributesW` |
| `api-ms-win-core-file-l2-1-0.dll` | `MoveFileExW`, `ReOpenFile` |
| `api-ms-win-crt-stdio-l1-1-0.dll` | `fopen`, `_wfopen` |
| `api-ms-win-crt-filesystem-l1-1-0.dll` | `_wstat64`, `remove` |

Each function of the first two rows is also answered when it is imported from `kernel32.dll`, as DLLs beside a program do.

Rejected: only one function, because a function left out fails without a message. Rejected for now: the functions that only a DLL beside a program imports.

## The path rule

A path is on the title drive when it starts with `G:`, in either case, after an optional `\\?\`, `\\.\` (either separator in both) or `\??\`. Windows normalizes it first (`GetFullPathNameW`), so `.` and `..` cannot go above the root of the drive. What follows `G:\` is then appended to the program's folder. Every other path reaches Windows unchanged. On a PC that has its own `G:` drive, the program still gets its folder.

## Reading and writing

A call that only reads is answered from the program's folder. A call that could write, create, delete, rename or change attributes is refused on `G:` and never reaches a folder. A refusal gives `ERROR_ACCESS_DENIED`, or `EACCES` from a C runtime function.

- `CreateFileW` is answered only for read rights, taken from a list of the allowed ones, for an existing file, and without delete on close.
- A file opened on `G:` does not share write or delete access, and is opened with the right to read its data, because Windows applies share modes only to such a handle. That alone does not hold after a second reopen: a handle reopened for attributes only is not held to share modes.
- `ReOpenFile` is answered for every handle: a request for more than read rights, or for delete on close, is refused when the handle's file is, by its current name, in the program's folder, or when that name cannot be read. Every other request reaches Windows unchanged.
- No handle to a folder is given on `G:`: it could serve as the root for new files without any write right. `CreateFileW` drops `FILE_FLAG_BACKUP_SEMANTICS`, so opening a folder fails.
- `fopen` and `_wfopen` are answered only for a mode on a list: `r`, then `b t c n N S R`, then an optional `,ccs=` part, with spaces allowed before `r` and before `ccs=`. The C runtime's `D` flag would delete the file.
- `MoveFileExW` is refused when either path is on `G:`.
- The handle calls (`ReadFile`, `FindNextFileW` and so on) need no stand-in: these handles have no write right.
- A `G:` path that cannot be mapped, such as a device name, is refused like a write.

## Risks

- A file call that retax does not cover reaches Windows with the `G:` path and fails there without a message. Accepted: a run shows it.
- A mapped path longer than 260 characters fails unless Windows allows long paths. Accepted for now.
- A program that expects to write on `G:` gets an error, as on a read-only drive.
- A search of `G:\*` gives the `.` and `..` entries, which a drive's root does not have. Accepted.
- Every covered file call of a program now passes through retax, so a wrong pass-through breaks paths that are not on `G:`. Mitigation: a test of each function with such a path.
- `ReOpenFile` on a file of the program's folder that was opened by its real path is also refused for writing, which Windows alone would allow. Accepted: the folder is never to be modified.
- A program that opens a folder on `G:` as a handle gets an error.
- A DLL beside the program with the name of a library in the table answers its imports before retax does, so those calls are not covered. A `G:` path then fails at Windows.
- Other names of the same drive, such as a volume GUID path, `\\?\GLOBALROOT\...` or a network share like `\\localhost\G$\`, are not the title drive and reach Windows. Accepted until a program needs them.
- This slice does not protect the folder against a write through another path. Nothing changes there.
- The stand-ins keep a program's use of `G:` from changing the folder; they do not stop a program that sets out to change it, which has the folder's real path and every Windows function, through `GetProcAddress` too. So a program that first moves, links or renames files by their real paths can get a writing `ReOpenFile` of one. Accepted.

## Test seams

- The path rule: a public function of `retax-files` from a path to the mapped path.
- The stand-ins of `retax-files`, called on a temporary folder.
- `retax run` on a new test program that reads and tries to write through `G:`.

## Acceptance criteria

- [ ] Under `retax run`, the test program reads a file of its own folder through `G:`, with both slash directions and either letter case, by each covered reading function.
- [ ] Each covered writing function returns an error on `G:`, and the program's folder is the same byte for byte after the run.
- [ ] `G:\..\name` finds `name` in the program's folder, not in its parent.
- [ ] A path that is not on `G:` behaves as the Windows function does.
- [ ] `cargo check`, `cargo test`, `cargo clippy -D warnings` and `cargo fmt --check` pass.

## Open questions

None.
