# Graphics: custom heap properties

Status: approved on 2026-12-11.

## Goal

Under `retax run`, a program asks the device for the properties of a heap type and gets the answer of the PC device
behind it.

## Why

It is a device method that retax does not answer yet, so a program that calls it stops there. This is the eleventh slice
toward running a title.

## Non-goals

- Heaps made from the properties: `CreateHeap`, placed and reserved resources.
- Resource allocation information (position 25) and the other methods that return a structure.
- The console's own values for the properties. No public page was found that gives them.

## Constraints

- Written from scratch. No code is copied or ported from emax or any other project.
- No SDK headers, keys, decryption or game data in the repository.
- A method that retax does not answer stops the run by name (ADR 0005, ADR 0006).

## Approach

**`GetCustomHeapProperties` is position 26 of the device's table**, where the PC device has it. ADR 0005 records that
position as observed.

- The console passes a larger result by the plain C rule: `fn(out, this, node_mask, heap_type) -> out`. The place for
  the result comes first and the device second. The PC's own table has the device first, so retax swaps the two.
- retax hands the program's result place to the PC method, which writes the structure there, and returns the same
  place. retax reads and writes none of it.
- The node mask and the heap type go to the PC unchanged, as the values of other methods do. A null result place goes
  to the PC unchanged too, and fails there.
- An object that retax did not make as a device stops the run, as for every method.

The answer is the PC card's own. A later method that takes the properties back gives them to the same card, so they
agree with it.

Rejected:

- **Fixed values that describe the console's memory.** retax does not know them, and the PC could refuse them when
  they come back.

## Risks

| Risk | Mitigation |
|---|---|
| A title reads the properties and expects the console's unified memory, which a PC card with its own memory does not report | Accepted for now: nothing builds on the answer yet. The slice that takes the properties back decides again |
| The console passes the arguments in another order | The device is checked: a wrong object stops the run by name |

## Test seams

- The device's method at position 26, called through its table in tests of `retax-gpu` on Windows' software device.
- The stop tests of `retax-gpu`, which run each stop in a child process.

## Acceptance criteria

- [ ] For the default, upload and readback heap types, the method writes the same properties as the PC device gives for
      that type, and returns the result place it was given.
- [ ] Called on an object that retax did not make as a device, it stops the run and names `device method 26`.
- [ ] A method that returns a structure and that retax does not answer still stops with the device's name and its
      position.
- [ ] `cargo check --workspace --all-targets`, `cargo test --workspace`,
      `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` pass.
- [ ] By hand, with `--stop-on-missing`: a program that calls the method runs past that call.
- [ ] `docs/roadmap.md` marks the slice done and says what comes next.

## Open questions

None.

## Sources

Read on 2026-12-11.

- PC node masks, which list `GetCustomHeapProperties`: <https://learn.microsoft.com/en-us/windows/win32/direct3d12/multi-engine>
- The `windows` crate 0.101, `ID3D12Device_Vtbl::GetCustomHeapProperties`: the PC table takes the device, the result
  place, the node mask and the heap type.
