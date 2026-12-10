# 0009. Console storage objects are retax's own

- Status: accepted
- Date: 2026-12-10

## Context

A console program gets its storage factory from `DStorageGetFactory` in `XCRDAPI.dll`. The console's factory is
`IDStorageFactoryX2`, not the PC's `IDStorageFactory`: it has methods that the PC's does not have, so the shared methods
sit at other positions. The spec is `docs/specs/2026-12-10-storage-factory.md`.

## Decision

retax makes the factory object itself, in `crates/retax-dstorage`: a pointer to a method table of the console's shape.
A method that retax does not answer stops the run and names its position, through the child's one stop handler
(ADR 0006).

Rejected: handing the program a factory from Microsoft's DirectStorage for Windows. The program's calls would reach the
wrong methods.

Rejected: sharing `retax-gpu`'s object and stop code. It would couple two layers (ADR 0002) for one static object, which
needs none of the live set or freeing that the graphics objects have.

Left open until a slice reads data: whether retax's objects read files themselves or call DirectStorage for Windows. The
spec lists what each choice trades.

## Consequences

- The table has 64 entries, which is a choice: no public page gives the order or the number of the console's methods. A
  call at a higher position would read past the table and crash without naming itself.
- Position 8 as `SetStagingBufferSize` is assumed from the PC factory's order, with the console-only `SetCPUAffinity`
  before it.
- The requested interface id is not checked, because no public page gives the console's ids.
- Each further console method is a new table entry, and each object that a method returns needs a table of its own.
