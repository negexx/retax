# Console DirectStorage: open a file

Status: approved on 2026-12-11.

## Goal

Under `retax run`, a program opens a file through the storage factory of `XCRDAPI.dll` and gets a file object that retax
makes, which holds the file open for reading until the program releases it.

## Why

A console program that loads data through DirectStorage opens each file through the factory before it asks for anything
in it. Without that, no later storage call can be learned or built. This is the tenth slice toward running a title.

## Non-goals

- Reading: queues, status arrays, requests and decompression.
- The file object's own methods, `Close` and `GetHandle`.
- Deciding what reads the data later: retax itself, or Microsoft's DirectStorage for Windows.
- The console's rules about the device a file is on, and about when the staging buffer size may be set.
- A path rule of its own.

## Constraints

- Written from scratch. No code is copied or ported from emax or any other project.
- No SDK headers, keys, decryption or game data in the repository.
- The program's folder is never modified.
- Which file a path means is decided by the title drive's rule, in `crates/retax-files` (`docs/specs/2026-12-10-title-drive.md`).
- A method that retax does not answer stops the run by name, through the child's one stop handler (ADR 0006, ADR 0009).
- This slice builds on slice 9, and its pull request merges after slice 9's.

## Approach

**`OpenFile` is position 4 of the factory's table**, where the PC factory has it. Microsoft's pages give its signature,
`HRESULT OpenFile(const WCHAR *path, REFIID riid, void **ppv)`, and not the order of the console's methods.

- retax opens the path for reading and shares it for reading only, as the console's overview describes. It does so
  through `retax-files`' stand-in for `CreateFileW`, so a path means the same file here as in the program's own file
  calls: a `G:` path is a file of the program's folder, and any other path reaches Windows unchanged.
- On success it writes a new file object and returns success.
- On failure it writes a null pointer and returns the Windows error as an `HRESULT`: a missing file gives
  `0x80070002`, and a `G:` path that the title drive's rule refuses gives `E_ACCESSDENIED`.
- A null path or a null result pointer gets `E_POINTER`. The requested interface id is not checked, because no public
  page gives the console's ids.

**The file object** is a pointer to a method table of its own, like the factory's. Position 1 (`AddRef`) and position 2
(`Release`) count references. The last `Release` closes the file and frees the object, as the console's pages say.
Every other position stops the run with `XCRDAPI.dll IDStorageFile method N is not answered`.

Rejected:

- **Only check that the file exists, and open it when something reads.** A missing or locked file would then fail at the
  read, which reports errors in another way, and the program could change the file between the two.
- **Call `retax_files::route` and then Windows.** retax-dstorage would need its own copy of the program's folder, and its
  own refusal of what the rule refuses. The stand-in already does both.
- **Microsoft's DirectStorage for Windows to open the file.** It needs two proprietary DLLs, for a choice that only the
  slice that reads data has to make.

## Risks

| Risk | Mitigation |
|---|---|
| Position 4 is not `OpenFile` on the console, so the arguments are something else | Accepted: it is the PC factory's position, and the console keeps that order up to `SetCPUAffinity`. No public page gives the order |
| The program calls `Close` or `GetHandle` | The stop names the position, and that method is the next slice |
| A program that never releases its file objects keeps the handles open | Accepted: the console does the same |
| A call on a released object | Undefined, as for any COM object |
| `retax-files` changes while slice 9 is in review | Merge its branch as it grows. The tests open `G:` paths, so a changed rule shows |

## Test seams

- The factory's `OpenFile`, called through the method table in tests of `retax-dstorage`, and the file object's methods
  called through its own table.
- `retax run` on the storage test program in `test-titles/`.

## Acceptance criteria

- [ ] A test program under `retax run` opens a file of its own folder through a `G:` path, releases the object, and
      returns its pass code. The program's folder is the same byte for byte after the run.
- [ ] A missing file gives `0x80070002` and a null result pointer.
- [ ] A null path or a null result pointer gets `E_POINTER` and does not crash.
- [ ] While a file object is held, the file can be opened again for reading and cannot be opened for writing. After the
      last `Release` it can.
- [ ] A call of a file object method that retax does not answer stops the program: the output names `XCRDAPI.dll` and the
      method position, and the exit code is 1.
- [ ] `cargo check --workspace --all-targets`, `cargo test --workspace`,
      `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` pass.
- [ ] By hand, with `--stop-on-missing`: a program that opens a file through the factory runs past that call.
- [ ] `docs/roadmap.md` marks the slice done and says what comes next.

## Open questions

None.

## Sources

Read on 2026-12-10.

- Console `IDStorageFactoryX::OpenFile`: <https://docs.xbox.com/reference/system/dstorage/interfaces/IDStorageFactoryX/methods/idstoragefactoryx_openfile.md>
- Console `IDStorageFileX`: <https://docs.xbox.com/reference/system/dstorage/interfaces/IDStorageFileX/idstoragefilex.md>
- Console overview, how a file is opened and shared: <https://docs.xbox.com/build/console-features/storage/directstorage/directstorage-overview.md>
- PC `IDStorageFactory`: <https://learn.microsoft.com/en-us/windows/win32/dstorage/dstorage/nn-dstorage-idstoragefactory>
