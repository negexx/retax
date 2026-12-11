# Plan: graphics, custom heap properties

Spec: `docs/specs/2026-12-11-heap-properties.md`. Mode: critical, because it adds unsafe code where the program's calling rule meets the PC's.

From Git Bash, put the MSVC linker folder first on `PATH` before every cargo command, as `.claude/CLAUDE.md` says. `$C` stands for that prefix.

## Approach

A new method, `get_custom_heap_properties`, takes position 26 of `DEVICE_TABLE` in `crates/retax-gpu/src/device.rs`. It takes the arguments in the console's order: the result place, the device, the node mask and the heap type. It checks the device, calls the PC method through the `windows` table field in the PC's order (the device first), and returns the result place. retax never reads or writes that place.

Rejected:

- **Copying through a local.** It reads and writes program memory for no gain, and it needs an alignment rule that the PC's own write already carries.
- **A shared helper for every method that returns a structure.** This is the only one.

## Steps

### 1. Move the stop test for a structure-returning method from position 26 to 25

- Files: `crates/retax-gpu/tests/stops.rs`.
- The case `a result place first, then the device` calls position 25 (`GetResourceAllocationInfo` on the PC), and its test expects `device method 25 is not implemented`.
- Check: `$C cargo test -p retax-gpu --test stops` passes.

### 2. Failing tests for position 26

- Files: the `tests` module of `crates/retax-gpu/src/device.rs`, and `crates/retax-gpu/tests/stops.rs`.
- `custom_heap_properties_are_the_pc_devices_own`, run in a child on the software device: for the default, upload and readback types, call position 26 as `fn(out, device, node_mask, type) -> out` on a result filled with values the PC does not give. The call returns `out`, and the result equals what the wrapped PC device answers. Node mask 1.
- A stop case that passes a fence as the device of method 26, and expects `device method 26 was passed an object that retax did not make as a device`.
- Check: `$C cargo test -p retax-gpu` fails on these two tests only.

### 3. Implement position 26

- Files: `crates/retax-gpu/src/device.rs`.
- Signature:

  ```rust
  unsafe extern "system" fn get_custom_heap_properties(
      out: *mut D3D12_HEAP_PROPERTIES,
      this: *mut c_void,
      node_mask: u32,
      heap_type: D3D12_HEAP_TYPE,
  ) -> *mut D3D12_HEAP_PROPERTIES
  ```

- Safety: `this` is an object retax made, and `out` is null or valid for writing a `D3D12_HEAP_PROPERTIES`. The device is checked before `out` goes anywhere, so a wrong argument order cannot reach the PC. No reference is made from `out`.
- Check: `$C cargo test -p retax-gpu` and `$C cargo clippy -p retax-gpu --all-targets -- -D warnings` pass.

### 4. Records and the full gate

- `docs/decisions/0005-graphics-through-direct3d-12.md`: add 26 to the device's positions; say that device 26 is the first method with a larger result and that its answer is the PC card's own; drop 26 from the observed positions that stop; count 29 methods; replace the revisit line about a larger result with one about the heap properties' values when a slice takes them back.
- `docs/roadmap.md`: mark slice 11 done, with its issue and pull request. "Next" stays.
- The spec's status becomes approved.
- Check: `$C cargo check --workspace --all-targets`, `$C cargo test --workspace`, `$C cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check` and `.github/scripts/check-roadmap.sh` pass. By hand, `retax run --stop-on-missing` on a program that calls the method gets past that call.

## Risks

| Risk | How it shows | Back out |
|---|---|---|
| The two argument orders are mixed up in the code | The test of step 2 fails, or the device check stops | Fix the order |
| The console does not pass the result place first | The device check stops the run with its message | Remove entry 26 |
| A null or misaligned result place | A crash inside Direct3D, not a stop | Accepted, as for other pointers passed straight to the PC (ADR 0005) |
