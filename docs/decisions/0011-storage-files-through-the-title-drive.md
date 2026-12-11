# 0011. Storage files open through the title drive

- Status: accepted
- Date: 2026-12-11

## Context

`IDStorageFactory::OpenFile` of the console takes a path, which can be on the title drive `G:`. The program also opens
files with ordinary file calls, which `retax-files` answers. The spec is `docs/specs/2026-12-10-storage-open-file.md`.

## Decision

`retax-dstorage` depends on `retax-files` and opens a file through its stand-in for `CreateFileW`, when `OpenFile` is
called, for reading and shared for reading only. A path then means the same file in both places, and the title drive's
refusals hold here too. This fits [ADR 0002](0002-one-library-per-layer.md): the dependency points from a console library
down to the title drive, and makes no cycle.

A file object is a heap object with a method table of its own. It counts references in an atomic that stops at the
largest count, and the `Release` that takes the last one closes the file and frees the object. The decrement uses
`Release` ordering and the free follows an `Acquire` fence. It keeps no list of live objects, so it trusts the pointer
that a call gives.

A failure to open is the Windows error as an `HRESULT`. A stop names the interface of the object as well as the position.

Rejected:

- Opening at the first read. A missing or locked file would fail there, where errors are reported in another way.
- Handing `retax-dstorage` an opening function from the child, as it hands it the stop handler. It adds a second hook
  that every test must set, only to avoid a dependency without a cycle.
- Sharing the object code of `retax-gpu`, as [ADR 0009](0009-console-storage-objects.md) already did.
- Microsoft's DirectStorage for Windows. It needs two proprietary DLLs, for a choice that only the slice that reads data
  has to make.

## Consequences

- The orderings of the reference count are argued, not tested: a wrong one cannot show on x86.
- A call on a released file object is undefined, as for any COM object.
- What reads the data stays open, as ADR 0009 left it.
