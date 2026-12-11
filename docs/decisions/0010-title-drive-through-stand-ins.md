# 0010. The title drive is answered through stand-ins on imports

- Status: accepted
- Date: 2026-12-11

## Context

A console title finds the files of its package on drive `G:`, which a PC does not have. The loader already answers the
imports of a program and of the DLLs beside it. The spec is `docs/specs/2026-12-10-title-drive.md`.

## Decision

retax answers the file functions that take a path with its own stand-ins, in `crates/retax-files`.

- A path that is not on `G:` reaches the Windows or C runtime function with the arguments unchanged, and the real call is
  the last thing the stand-in does, so the last error and `errno` are its own.
- A path is on `G:` when it starts with `G:`, in either case, also after `\\?\`, `\\.\` or `\??\`. It is normalized by
  Windows and then appended to the program's folder.
- `G:` is read-only. A call that could write is refused before any path work: `ERROR_ACCESS_DENIED`, or `EACCES` from a C
  runtime function, which leaves the last error as it was.
- `fopen` and `_wfopen` are answered only for a read mode on a list, and a path that cannot be mapped is refused.
- A file opened on `G:` is opened with the right to read its data, without write or delete sharing, and no handle to a
  folder is given.
- A narrow `G:` path is widened with the code page of the file functions for `GetFileAttributesA`, and with the ANSI code
  page for `fopen`.
- The C runtime is linked statically, so its stand-ins call the functions of `ucrtbase.dll`, which the program uses.

Rejected: patching the Windows functions, because it moves machine instructions and can fail after a Windows update.

Rejected: a `G:` drive letter made by Windows, because it cannot be made read-only.

Rejected: changing the path strings in the program, because retax does not patch the program (ADR 0008).

## Consequences

- A file call that has no stand-in reaches Windows with the `G:` path and fails there without a message.
- A DLL beside the program with the name of a library in the table answers its own imports, so those calls are not
  covered.
- `ReOpenFile` is not covered: on a handle from `G:` it still grants changes to the file's attributes, times and
  permissions.
- Other names of a real `G:` drive, such as a volume GUID path or a network share, are not the title drive.
- A stand-in checks the caller's path and Windows then reads it again, so a program that changed the path from another
  thread could reach a real `G:` drive, never the program's folder.
- A narrow `G:` path given to `fopen` is read in the ANSI code page, also if the program set the C runtime to another one.
- The factory of ADR 0009 can open files by the same rule, through `retax_files::route`.
