# Console DirectStorage: the factory

Status: approved on 2026-12-10.

## Goal

`retax run` answers `DStorageGetFactory` from `XCRDAPI.dll` with a factory object that retax makes, which takes the
staging buffer size and stops the run by name at every method that retax does not answer yet.

## Why

A console program that loads data through DirectStorage asks for the factory early. Without it, no code after that call
can run, so nothing later can be learned or built. This is the eighth slice toward running a title.

## Non-goals

- Opening files, queues, status arrays, requests and any reading.
- Decompression.
- Any other function of `XCRDAPI.dll`.
- Deciding what sits behind the objects later: retax's own file reads, or Microsoft's DirectStorage for Windows.
- Running a game in a test or in CI.

## Constraints

- Written from scratch. No code is copied or ported from emax or any other project.
- No SDK headers, keys, decryption or game data in the repository.
- One library per layer (ADR 0002): a new crate, `crates/retax-dstorage`.
- `XCRDAPI.dll` exists on consoles only, so retax answers it with stand-ins, as it answers `xmem.dll`.
- A stop goes through the one stop handler of the child (ADR 0006).

## Approach

**retax makes the factory object itself.** It is a pointer to a table of methods, laid out as the console's calls expect.
The console's factory is `IDStorageFactoryX2`, not the PC's `IDStorageFactory`: it has methods that the PC's does not
have, so the shared methods sit at other positions. A pointer to a PC factory cannot be handed to the program.

- `DStorageGetFactory` writes the pointer to retax's one factory, adds a reference and returns success. A null result
  pointer gets the failure code `E_POINTER`. The requested interface id is not checked, because no public page gives the
  console's ids.
- Position 1 (`AddRef`) and position 2 (`Release`) count references. The factory is a single static object and is never
  freed.
- Position 8 is `SetStagingBufferSize`. It takes one 32-bit size and returns success. The position is that of the PC
  factory, moved up by one for the console-only `SetCPUAffinity`. Nothing reads the size yet, so retax does not keep it.
- Every other position stops the run with `XCRDAPI.dll IDStorageFactory method N is not answered`.

**Rejected: hand the call to Microsoft's DirectStorage for Windows.** The program's calls would reach the wrong methods,
so an object of retax's own is needed whatever does the reading later.

**Left for the first slice that reads data: what sits behind retax's objects.**

| Choice | Trades | Fails if |
|---|---|---|
| retax reads with Windows file calls and decompresses itself | More code; no outside DLLs | The speed of reading and decompressing is too low |
| retax's objects call DirectStorage for Windows | Microsoft's queueing and GPU path; two proprietary DLLs to ship under Microsoft's licence; requests and descriptions have to be translated | The console's formats (zlib, BCPack) matter: DirectStorage for Windows builds in GDeflate and Zstd only, so retax would still decompress them itself |

## Risks

| Risk | Mitigation |
|---|---|
| Position 8 is not `SetStagingBufferSize` | Accepted: no behaviour depends on it. Microsoft's pages name the methods but do not give their order |
| The program asks for another interface than the factory | Accepted: the function makes only factories, and a wrong method position stops the run by name |
| The next stop is a factory method, not an import | Expected: that method is the next slice, and the roadmap says so |
| The program calls the factory from more than one thread | The reference count is atomic, and nothing else changes |

## Test seams

- `retax_dstorage`'s exported function, called in unit tests, with the object's methods called through its table.
- The `retax run` command, with a test program in `test-titles/` that imports `DStorageGetFactory` from `XCRDAPI.dll`.

## Acceptance criteria

- [ ] A test program under `retax run` gets the factory, adds and releases a reference, sets a staging buffer size and
      returns its pass code.
- [ ] A test program that calls a method retax does not answer is stopped: the output names `XCRDAPI.dll` and the method
      position, and the exit code is 1.
- [ ] `DStorageGetFactory` with a null result pointer returns a failure code and does not crash.
- [ ] `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check`
      pass.
- [ ] By hand, with `--stop-on-missing`: a program that imports `DStorageGetFactory` runs past that call.
- [ ] `docs/roadmap.md` marks the slice done and says what comes next.

## Open questions

None.

## Sources

Read on 2026-12-10.

- Console `DStorageGetFactory`: <https://docs.xbox.com/reference/system/dstorage/functions/dstoragegetfactory.md>
- Console overview, factory interfaces and compression: <https://docs.xbox.com/build/console-features/storage/directstorage/directstorage-overview.md>
- Console `IDStorageFactoryX`: <https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/system/dstorage/interfaces/idstoragefactoryx/idstoragefactoryx>
- PC `IDStorageFactory`: <https://learn.microsoft.com/en-us/windows/win32/dstorage/dstorage/nn-dstorage-idstoragefactory>
- PC compression formats: <https://learn.microsoft.com/en-us/windows/win32/dstorage/dstorage/ne-dstorage-dstorage_compression_format>
- PC package and licence: <https://www.nuget.org/packages/Microsoft.Direct3D.DirectStorage>
