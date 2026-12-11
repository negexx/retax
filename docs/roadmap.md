# Roadmap

Each slice's pull request updates this page: it marks the slice done and says what comes next.

## Goal

The long-term target is to run a console title on Windows, with AMD CPUs and GPUs only. The [foundations spec](specs/2026-12-08-foundations.md) states it.

## Stages

In rough order. Each line says what done means for the stage.

1. **Program file parser: done (slice 1).** Done when a console program file can be read and its contents listed, and a damaged file gives an error instead of a crash.
2. **Loader: done (slices 2 and 3).** Done when `retax run` starts a program and loads the DLLs beside it.
3. **Console libraries: started, with `xmem.dll` (slice 4) and the storage factory of `XCRDAPI.dll` (slice 8).** The title drive `G:` reads the program's folder (slice 9), and the storage factory opens files (slice 10). Done when each console library a program imports answers its calls.
4. **Graphics: first triangle done (slice 5).** The device also answers custom heap properties (slice 11). Done when a title's frames are on screen.
5. **Console shader compiler: not started.** Done when console shaders are translated and run on the card.
6. **Data formats: not started.** Done when the data formats a title loads while it runs can be read.

## Slices done

- **1. Foundations:** PE parser, test program and `inspect`. Issue [1](https://github.com/negexx/retax/issues/1), pull request [2](https://github.com/negexx/retax/pull/2).
- **2. Loader:** `retax run` starts a program. Issue [3](https://github.com/negexx/retax/issues/3), pull request [4](https://github.com/negexx/retax/pull/4).
- **3. DLLs beside the program.** Issues [5](https://github.com/negexx/retax/issues/5) and [8](https://github.com/negexx/retax/issues/8), pull request [9](https://github.com/negexx/retax/pull/9).
- **4. Console memory library:** `xmem.dll`. Issue [6](https://github.com/negexx/retax/issues/6), pull request [10](https://github.com/negexx/retax/pull/10).
- **5. Graphics, first draw:** one triangle drawn through the console calls. Issue [7](https://github.com/negexx/retax/issues/7), pull request [11](https://github.com/negexx/retax/pull/11).
- **6. Console GPU memory setup and what the card can read.** Issue [12](https://github.com/negexx/retax/issues/12). Pull request [13](https://github.com/negexx/retax/pull/13). See [ADR 0007](decisions/0007-gpu-reads-program-memory.md).
- **7. Host program: the program's per-thread data in slot 0.** Issue [14](https://github.com/negexx/retax/issues/14). Pull request [15](https://github.com/negexx/retax/pull/15). See [ADR 0008](decisions/0008-host-program-and-slot-zero.md).
- **8. Console DirectStorage: the factory.** Issue [16](https://github.com/negexx/retax/issues/16). Pull request [17](https://github.com/negexx/retax/pull/17). See [ADR 0009](decisions/0009-console-storage-objects.md).
- **9. The title drive `G:`.** Paths on `G:` read the files of the program's folder, and nothing writes there. Issue [18](https://github.com/negexx/retax/issues/18). Pull request [20](https://github.com/negexx/retax/pull/20). See [ADR 0010](decisions/0010-title-drive-through-stand-ins.md).
- **10. Console DirectStorage: open a file.** `OpenFile` holds the file open for reading. Nothing reads through it yet. Issue [19](https://github.com/negexx/retax/issues/19). Pull request [21](https://github.com/negexx/retax/pull/21). See [ADR 0011](decisions/0011-storage-files-through-the-title-drive.md).
- **11. Graphics: custom heap properties.** The device answers with the PC card's properties for the asked heap type. Issue [22](https://github.com/negexx/retax/issues/22). Pull request [23](https://github.com/negexx/retax/pull/23). See [ADR 0005](decisions/0005-graphics-through-direct3d-12.md).

## Next

Run a program with `retax run --stop-on-missing <program>`. It stops at the first missing function that the program calls. A stop that names an `IDStorageFactory` or `IDStorageFile` method means that method is missing.

From slice 12 on, slices are batched. One slice adds the missing function, runs the program again, and repeats until the batch is full or something needs the owner's decision. Each batch has one issue and one pull request. A hard console-only method may still get its own slice. No batch size is set.
