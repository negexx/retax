# Foundations: PE parser, test program and `inspect`

Status: approved on 2026-12-08.

## Goal

A Rust workspace that can read an Xbox Series title's PE files and report what they import, tested without any game files.

## Why

retax rebuilds emax from scratch because much of emax was implemented, and some of it planned, by lower-capability models. The long-term target is GTA VI on Windows with AMD CPUs and GPUs only. This is the first of several specs; the loader, console libraries, GPU layer, shader compiler and data formats each get their own.

## Non-goals

- Mapping, loading or running any program.
- Deciding the graphics API (GPU spec).
- Choosing the performance target machine (this PC has 8 GB VRAM and 16 GB RAM).
- TLS in the test program (loader spec). The parser does read TLS.
- A licence file. The repository is private for now.
- Intel CPUs, NVIDIA or Intel GPUs.

## Constraints

- Written from scratch. emax is reference only: no code is copied or ported from it or from other projects.
- No decryption, copy-protection bypass, keys, SDK headers or game data in the repository. Import names in the test program come from public documentation.
- Inspected folders are never written to.
- Windows x64, stable Rust, MSVC linker.
- Private GitHub repository `negexx/retax` with Issues and Windows CI.
- Models: ultraflow's defaults.

## Approach

**Language: Rust.** Measured in emax's production code (74,800 lines, without comments, blanks or tests): 2.8% of lines are inside `unsafe` blocks, 7.5% counting the whole body of every `unsafe fn`. So the concern that Rust would leave most code unsafe did not happen there.
Rejected: C++, because it gives up the compiler's memory checks in the large parts that need no unsafe code.

**Layout: one library per layer, created when it is first needed.** In emax the parser, data formats, shader compiler, core and diagnostics libraries have no `unsafe` at all and sit below the Windows-facing ones.
Rejected: one library first, because the compiler would not enforce the boundary between safe and Windows-facing code.

This slice creates only:

| Path | Contents |
|---|---|
| `crates/retax-pe` | PE32+ parser. Takes `&[u8]`, makes no OS calls, `#![forbid(unsafe_code)]` |
| `crates/retax` | The `retax` command with `inspect` |
| `test-titles/basic` | A small program outside the workspace whose imports name console libraries |

**Parser: our own.** Rejected: an existing PE crate, because the request is from scratch and the loader will need exact control.

Dependencies: `serde` and `serde_json` only.

## Risks

| Risk | Mitigation |
|---|---|
| Haiku 5.5 implements and reviews, close to the problem that caused the rebuild | Test first; I check each result myself; GPT-6.2 Sol reviews the branch; a step Haiku fails twice moves to Sonnet |
| Code from the private repository goes to outside services: DeepSeek (explorer, researcher) and OpenAI (branch review) | Accepted with ultraflow's defaults |
| A malformed file crashes the parser or makes it allocate without limit | Checked arithmetic, bounds checks, capped counts, corruption tests |
| Real game files are encrypted and do not parse | `inspect` reports the error; retax does no decryption |

## Test seams

- `retax_pe` public parse function, on byte buffers built in the tests.
- The `retax inspect` command, run against the built test program.

## Acceptance criteria

- [ ] `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` pass.
- [ ] The test program builds with console library imports, by name and by ordinal, and with base relocations. Ordinal imports use a made-up library name.
- [ ] The parser reads headers, sections, imports, delay imports, exports, the TLS directory, base relocations and the exception directory.
- [ ] `retax inspect <folder> --out <file>` writes JSON listing, for each `.exe` and `.dll`: relative path, machine, entry point, sections, imports by library, delay imports, export count, TLS callback count, relocation count and exception entry count.
- [ ] A file that is not a valid PE appears in the report with its error, and the other files are still reported.
- [ ] Truncated inputs and known kinds of corruption return errors; no input makes the parser panic.
- [ ] The report contains no file contents and no absolute paths.
- [ ] `inspect` refuses an `--out` path inside the inspected folder.
- [ ] CI runs the three checks on Windows and passes.

## Open questions

None. Approving this spec confirms Rust and one library per layer.
