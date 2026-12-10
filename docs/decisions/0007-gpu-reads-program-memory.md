# 0007. How the card reaches a program's memory: copy it

- Status: accepted
- Date: 2026-12-10

## Context

A console program makes memory itself and hands its address to the graphics processor. retax needs to know whether Direct3D 12 can let the card use that memory where it is, or whether retax has to copy it into memory of the card's own. The spec is `docs/specs/2026-12-10-gpu-memory-setup.md`, the plan is `docs/plans/2026-12-10-gpu-memory-setup.md`, and the ledger `docs/plans/2026-12-10-gpu-memory-setup.progress.md` holds the rulings made while building it.

The way to use memory in place is a heap over existing memory (`OpenExistingHeapFromAddress` and `OpenExistingHeapFromAddress1`). Microsoft's page for the feature check says to use such heaps only for diagnostics, for speed and compatibility reasons.

## Decision

retax will copy a program's memory into memory of the card's own. It will not use it in place.

The measurement decides this by the rule of the plan: in place needs one heap to cover pages mapped in a row, and none did. The cause is how retax maps those pages, not Direct3D 12 alone. `retax-xmem` maps each 64 KB page as a view of its own. `OpenExistingHeapFromAddress1` accepted 4 pages made by one `VirtualAlloc`, and one page of a row, and refused 4 mapped pages in a row. `OpenExistingHeapFromAddress` covered one page of the row.

The speeds point the same way. The card read 256 MB of a program's memory at about 14 GB/s, and the same bytes in video memory at about 116 GB/s. Copying them into video memory ran at about 7.6 GB/s. With the cost of finding the program's writes added (below), copying comes out ahead when the card reads the same bytes more than about 5 times between two writes. Data that is written once and read every frame is far on that side. Data that the program rewrites every frame and the card reads only a few times is not: for it, in place is cheaper. The figure of 5 is worked out from separate measurements, and it adds processor time to card time, so it is rough.

Revisit this once a real frame can be measured: in place may be the better way for data that is rewritten often and read little.

This changes nothing that retax does today. No console call that reads a program's memory is answered yet.

### What was measured

Run by hand on 2026-12-10 with `crates/retax-gpu/tests/existing_heaps.rs`, release build.

- Windows 10.0.26300.10248
- AMD Radeon RX 6650 XT, device 0x73ef, driver 32.0.21045.29003
- The driver says it can open existing memory.

"Bytes" is three checks, each passed: the card copies the memory out, the card writes bytes back that the program reads, and the card reads what the program wrote after the heap was opened. "Memory" is free physical memory and committed memory in MiB, before the open, while the heap is open, and after it is released. "Device" is whether the graphics device was still there afterwards.

| Case | Opened | Bytes | In place GB/s | Open | Memory before, open, released | Device |
|---|---|---|---|---|---|---|
| `VirtualAlloc`, 64 KB | yes | all passed | 0.91 | 474 us | 6463/20094, 6462/20094, 6462/20094 | there |
| `VirtualAlloc`, 256 MB | yes | all passed | 14.12 | 20 ms | 6212/20351, 6207/20357, 6219/20344 | there |
| Write-combined, 64 KB | yes | all passed | 0.80 | 682 us | 6496/20073, 6496/20073, 6497/20073 | there |
| Write-combined, 256 MB | yes | all passed | 14.13 | 43 ms | 6234/20327, 6233/20332, 6240/20305 | there |
| One page mapped by `retax-xmem` | yes | all passed | 0.87 | 422 us | 6504/20109, 6504/20109, 6504/20109 | there |
| A page unmapped, mapped again, opened again | yes, twice | all passed, twice | 0.91, 0.92 | 458 us, 485 us | 6483/20076 throughout | there |
| 4 pages mapped in a row | no | not run | | | | there |

The 64 KB speeds measure the time to hand one small copy to the card and wait for it, not how fast the card reads. Do not compare them with the 256 MB rows.

Baselines, 256 MB: the card read video memory at 116.44 GB/s, and a copy into video memory (the CPU's copy and the card's) ran at 7.62 GB/s.

4 pages in a row:

- `OpenExistingHeapFromAddress` made a heap of 65536 bytes, one page.
- `OpenExistingHeapFromAddress1` with the size of the 4 pages failed with `0x80070057` (invalid argument).
- The same call opened one page of the row (65536 bytes), and 4 pages made by one `VirtualAlloc` (262144 bytes).

10,000 pages, one heap each: all 10,000 opened in 3888 ms and were released in 1840 ms. Memory was 6501/20732 before, 5755/20865 with them open, and 5849/20699 after.

### Finding the program's writes

Measured on 2026-12-10 with a throwaway program that is not in the repository: 256 MB in 4096 pieces of 64 KB, one thread, release build, an AMD Ryzen 5 5600, each figure the median of 31 rounds, in two runs. The mapped pages are views of a section, one for each 64 KB, as `retax-xmem` maps them. 410 pieces (26 MB) were changed.

| Way | Time | On mapped pages |
|---|---|---|
| Windows write watch (`MEM_WRITE_WATCH`, `GetWriteWatch`) | 3.9 ms | refused, error 87; measured on a plain allocation |
| Protect the pages, catch the first write to each | 5.3 ms | works |
| Compare all 256 MB with a kept copy | 15 to 16 ms, also when nothing changed | works |

Copying the 26 MB in ordinary memory took another 2 to 3 ms.

- Protecting costs about 0.2 ms for each changed MB. Pages that did not change cost next to nothing. Protecting all 4096 pages the first time took 10 ms.
- A `ReadFile` straight into a protected page failed with error 998. A program that loads a file into such memory would get that error unless retax handles it.
- These are best-case figures: one thread, an idle machine, and nothing of retax's own around them.

### A page unmapped under an open heap

A page was opened, a buffer was placed in the heap, and the card copied the page out with the bytes unchanged. Then the program tried to unmap it with the heap and the buffer still open. Windows refused: `UnmapViewOfFile2` failed with error 87, and the page stayed mapped. Mapping it again failed with the same error, because it unmaps first. The same steps with the heap released before the unmap succeed (the "mapped again" row).

So on this PC Windows kept the page mapped while a heap with a placed buffer was open on it. Whether the heap alone does so was not measured. What the card reads from an unmapped page was not measured either, because the state could not be made. If retax ever uses memory in place, it must release the buffer and the heap before it unmaps the page. Today `retax-xmem` stops the program when Windows refuses an unmap.

The spec asks that for each case that opens, the card copies the bytes out and writes bytes back. Three did not do all of it: this case never wrote through the card; the 10,000 heaps were opened and released with no bytes copied; and the one-page heap that `OpenExistingHeapFromAddress` made over the row of 4 pages was only asked for its size (the same call over one page passed all the checks). The gap is accepted: none of the missing checks can change the choice.

### The code that goes with this record

- A large-page request (`0x20000000` with reserve and commit) gets normal pages on a 2 MB boundary. At address 0 the memory comes from `VirtualAlloc2` with an alignment requirement, and the size is rounded up to 4 KB. At an address on the boundary it is a plain `VirtualAlloc`. A commit inside a mappable reservation stops the program. Any other address off the boundary is refused: null, with `ERROR_INVALID_PARAMETER`. `VirtualFree` frees such a block as any other.
- `retax-gpu` has a development dependency on `retax-xmem`, so that the measurement maps pages the way a program's memory is mapped. This is an exception to one library per layer (ADR 0002), for tests only.

### Rejected

- Memory in place. It would need `retax-xmem` to map a run of pages as one view, or a heap for each page, and one resource cannot cover two heaps. It also rests on a feature that Microsoft says is for diagnostics.
- `OpenExistingHeapFromFileMapping`: not tried. An earlier project measured on this PC that it can lose committed memory until a restart.

## Consequences

- The later slice that lets draws use a program's memory has to copy it, and has to know when the program has written to it.
- If copying turns out too slow, the two things to measure again are `retax-xmem` mapping runs of pages as one view, and heaps over those views.
- Not measured: how much of its memory a real frame changes; the card writing memory that the program reads back; textures and resources at addresses the program chose; 2 MB pages; other cards and drivers; the CPU writing while the card reads. Vulkan was not measured and stays the fallback of ADR 0005.
- After a removed device, the test releases its objects on the assumption that the card has stopped using them. No run removed the device.
