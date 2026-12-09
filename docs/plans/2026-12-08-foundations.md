# Plan: foundations (PE parser, test program, `inspect`)

Spec: `docs/specs/2026-12-08-foundations.md`. Status: approved on 2026-12-08.

## Rules for every step

- Test first: write the failing test, then the code.
- Cargo from **Git Bash** needs the MSVC linker first on PATH, or `/usr/bin/link` shadows it. Prefix every `cargo` command:
  `PATH="$(dirname "$(which -a link | grep -i '/MSVC/' | head -1)"):$PATH" cargo ...`
  PowerShell needs no prefix.
- Every step ends with `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` passing.
- Never copy code from emax or any other project.
- Never size a `Vec` from a value read from the file. Use checked arithmetic on every such value.

## Git

Before step 1: rename the branch to `main`, commit the spec, this plan and `.gitignore`, push `main`, then create the worktree `.worktrees/foundations` on branch `ultraflow/foundations`. One commit per step on that branch.

`.gitignore`: `target/`, `.worktrees/`, `.env`, `.env.*`, `!.env.example`, `.claude/settings.local.json`.

## PE facts

- DOS header: `MZ` at 0, `e_lfanew` (u32) at 0x3C. NT signature `PE\0\0` at `e_lfanew`.
- COFF header (20 bytes at `e_lfanew+4`): Machine u16 @0, NumberOfSections u16 @2, SizeOfOptionalHeader u16 @16, Characteristics u16 @18.
- Optional header (at `e_lfanew+24`), PE32+ offsets only: Magic u16 @0 (0x20B), AddressOfEntryPoint u32 @16, ImageBase **u64** @24, SectionAlignment @32, FileAlignment @36, SizeOfImage @56, SizeOfHeaders @60, Subsystem u16 @68, DllCharacteristics u16 @70, NumberOfRvaAndSizes u32 @108, data directories @112 (8 bytes: rva u32, size u32).
- Section header (40 bytes, at `e_lfanew+24+SizeOfOptionalHeader`): Name [8] @0, VirtualSize @8, VirtualAddress @12, SizeOfRawData @16, PointerToRawData @20, Characteristics @36.
- Directory indices: 0 export, 1 import, 3 exception, 5 base relocation, 9 TLS, 13 delay import.

## Step 1. Workspace, CI, project notes

Files: Create `Cargo.toml`, `crates/retax-pe/Cargo.toml`, `crates/retax-pe/src/lib.rs`, `crates/retax/Cargo.toml`, `crates/retax/src/main.rs`, `.github/workflows/ci.yml`.

- Root: `[workspace] resolver = "3"`, `members = ["crates/retax-pe", "crates/retax"]`; `[workspace.package] edition = "2024"`, `version = "0.1.0"`; `[workspace.dependencies] serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`.
- Each package: `edition.workspace = true`, `version.workspace = true`, `publish = false`. `retax` depends on `retax-pe = { path = "../retax-pe" }`, `serde`, `serde_json`.
- `lib.rs`: `#![forbid(unsafe_code)]` and a crate doc line. `main.rs`: `fn main() {}`.
- `ci.yml`: name `ci`, `on: [push, pull_request]`, `permissions: contents: read`, one `windows-latest` job: `actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1`, `rustup update stable --no-self-update`, `rustup default stable`, `rustup component add clippy rustfmt`, then the three checks (fmt, clippy, test).
- `.claude/CLAUDE.md` already exists (scaffold). Do not change it.

Blocked by: none. Check: the three checks exit 0; `git status` does not list `target/`.

## Step 2. `parse`: headers, sections, errors, test image

Files: Modify `crates/retax-pe/src/lib.rs`. Create `src/error.rs`, `src/view.rs`, `tests/common/mod.rs`, `tests/headers.rs` (all under `crates/retax-pe/`).

In `lib.rs` (all types derive `Debug, Clone, PartialEq, Eq`):

```rust
pub fn parse(bytes: &[u8]) -> Result<PeFile, PeError>
pub struct PeFile { pub machine: u16, pub characteristics: u16, pub image_base: u64,
    pub entry_point_rva: u32, pub section_alignment: u32, pub file_alignment: u32,
    pub size_of_image: u32, pub size_of_headers: u32, pub subsystem: u16, pub dll_characteristics: u16,
    pub data_directories: Vec<DataDirectory>, pub sections: Vec<Section> }  // later steps add fields
pub struct DataDirectory { pub rva: u32, pub size: u32 }
pub struct Section { pub name: String, pub virtual_address: u32, pub virtual_size: u32,
    pub raw_offset: u32, pub raw_size: u32, pub characteristics: u32 }
pub const MAX_SECTIONS: u32 = 96;
pub const MAX_IMPORT_LIBRARIES: u32 = 4096;
pub const MAX_IMPORTS_PER_LIBRARY: u32 = 65_536;
pub const MAX_TOTAL_IMPORTS: u32 = 1_048_576;
pub const MAX_EXPORTS: u32 = 65_536;
pub const MAX_TLS_CALLBACKS: u32 = 1024;
pub const MAX_RELOCATIONS: u32 = 16_777_216;
pub const MAX_EXCEPTION_ENTRIES: u32 = 4_194_304;
pub const MAX_NAME_LEN: u32 = 4096;
pub const MAX_TOTAL_NAME_BYTES: u32 = 64 * 1024 * 1024;
```

`error.rs` (re-exported; derives `Debug, Clone, PartialEq, Eq`; implements `Display` and `std::error::Error`):

```rust
pub enum PeError {
    Truncated { what: &'static str, offset: u64 },   // "truncated {what} at offset {offset:#x}"
    BadSignature { what: &'static str },             // "bad {what} signature"
    UnsupportedMachine(u16),                         // "unsupported machine {0:#06x}"
    NotPe32Plus(u16),                                // "optional header magic {0:#06x} is not PE32+"
    RvaOutOfBounds { what: &'static str, rva: u32 },
    VaOutOfBounds { what: &'static str, va: u64 },
    UnterminatedName { what: &'static str, rva: u32 },
    TooMany { what: &'static str, limit: u32 },
    Malformed { what: &'static str },
    Unsupported { what: &'static str },
}
```

`view.rs` (`pub(crate)`), `struct View<'a>` holding bytes, sections, image_base, size_of_headers, `name_bytes: u32`:
- `u16_at`, `u32_at`, `u64_at(offset: u64, what)`: little-endian, `Truncated` when out of range.
- `rva_to_offset(rva: u32, len: u32, what) -> Result<u64, PeError>`: if `rva < size_of_headers`, offset = rva. Else the section with `VirtualAddress <= rva < VirtualAddress + max(VirtualSize, SizeOfRawData)`, requiring `rva - VA + len <= SizeOfRawData`; offset = `PointerToRawData + (rva - VA)`. No match: `RvaOutOfBounds`. Always require `offset + len <= bytes.len()`.
- `va_to_rva(va: u64, what)`: `va - image_base` must not underflow and must fit u32, else `VaOutOfBounds`.
- `name_at(&mut self, rva, what) -> Result<String, PeError>`: up to `MAX_NAME_LEN` bytes to the NUL, inside the mapped range; else `UnterminatedName`. Add the length to `name_bytes`; over `MAX_TOTAL_NAME_BYTES`: `TooMany { what: "name bytes", .. }`. Lossy UTF-8.

Checks: wrong `MZ`: `BadSignature{what:"DOS"}`; wrong `PE`: `BadSignature{what:"NT"}`; machine not 0x8664: `UnsupportedMachine`; magic not 0x20B: `NotPe32Plus`; SizeOfOptionalHeader < 112: `Malformed`. Directories: `n = min(NumberOfRvaAndSizes, 16)`, require `112 + 8n <= SizeOfOptionalHeader` else `Malformed`. Over 96 sections: `TooMany`. Section name cut at first NUL. Every section with `raw_size > 0` needs `raw_offset + raw_size <= len`, else `Truncated{what:"section data"}`. Private `dir(index) -> Option<DataDirectory>`: `None` if out of range or rva or size is 0.

`tests/common/mod.rs` starts with `#![allow(dead_code)]`:

```rust
pub const IMAGE_BASE: u64 = 0x1_4000_0000;
pub struct TestImage { pub bytes: Vec<u8> }
// new, put_u16/u32/u64(at: u32, v), put_bytes(at: u32, &[u8]), set_dir(index: usize, rva: u32, size: u32)
```

`new()`: 0x4000 bytes; `e_lfanew` 0x80; machine 0x8664; 1 section; SizeOfOptionalHeader 240; entry 0x1000; ImageBase `IMAGE_BASE`; SectionAlignment 0x1000; FileAlignment 0x200; SizeOfImage 0x4000; SizeOfHeaders 0x200; 16 directories; section `.rdata`, VA = raw offset = 0x1000, virtual = raw size = 0x3000, characteristics 0x4000_0040. So offset == RVA from 0x1000.

Tests: valid image fields; one test per check above; 17 directories clamp to 16; a unit test in `view.rs` sets `name_bytes` to the limit and expects `TooMany` from `name_at`.

Blocked by: 1. Check: `cargo test -p retax-pe`.

## Step 3. Imports and delay imports

Files: Create `src/imports.rs`, `tests/imports.rs`. Modify `src/lib.rs`, `tests/common/mod.rs`.

`PeFile` gains `imports: Vec<ImportLibrary>`, `delay_imports: Vec<ImportLibrary>`. `pub struct ImportLibrary { pub name: String, pub entries: Vec<ImportEntry> }`, `pub enum ImportEntry { Name { hint: u16, name: String }, Ordinal(u16) }`.

- Import descriptor (20 bytes): OriginalFirstThunk @0, Name @12, FirstThunk @16. Stop at an all-zero one. Thunks from OriginalFirstThunk, else FirstThunk; both 0: `Malformed`.
- Delay descriptor (32 bytes): Attributes @0, DllNameRVA @4, ImportNameTableRVA @16. Stop at an all-zero one. `Attributes & 1 == 0`: `Unsupported{what:"VA-based delay import descriptor"}`.
- Thunks (u64): 0 ends; bit 63 set: `Ordinal(low 16)`; else `thunk >> 31 != 0`: `Malformed{what:"import thunk"}`; else RVA of `{hint u16, name}`.
- Limits: `MAX_IMPORT_LIBRARIES` for **each** descriptor array, `MAX_IMPORTS_PER_LIBRARY` per list, and `MAX_TOTAL_IMPORTS` across imports and delay imports together (many descriptors can share one thunk list). Each: `TooMany`.
- One private `read_thunks` used by both.

`common::write_imports`, region 0x1000-0x17FF: `a.dll` with `Foo` (hint 3) and ordinal 7; delay `d.dll` (Attributes 1) with `Bar`; directories 1 and 13.

Tests: happy path; FirstThunk fallback; thunk list with no terminator up to section end: `RvaOutOfBounds`; name with no NUL: `UnterminatedName`; Attributes 0: `Unsupported`; bits 31-62 set: `Malformed`; a directory RVA inside the header range but past the file end: error; an image whose descriptors share one long ordinal list so the total passes `MAX_TOTAL_IMPORTS`: `TooMany` (build a larger image in the test).

Blocked by: 2. Check: `cargo test -p retax-pe`.

## Step 4. Exports

Files: Create `src/exports.rs`, `tests/exports.rs`. Modify `src/lib.rs`, `tests/common/mod.rs`.

`PeFile` gains `exports: Option<Exports>`. `pub struct Exports { pub name: String, pub ordinal_base: u32, pub functions: Vec<Export> }`, `pub struct Export { pub ordinal: u32, pub rva: u32, pub name: Option<String> }`.

Directory (40 bytes): Name @12, Base @16, NumberOfFunctions @20, NumberOfNames @24, AddressOfFunctions @28, AddressOfNames @32, AddressOfNameOrdinals @36. Either count over `MAX_EXPORTS`: `TooMany`. Name ordinals are u16 indices into the function table, not biased by Base; index >= NumberOfFunctions: `Malformed`. Ordinal = Base + index (checked, else `Malformed`). Skip rva 0. Keep forwarder RVAs.

`write_exports`, region 0x2000-0x27FF: Base 5, 3 functions (middle rva 0), one named `Exported`. Tests: ordinals 5 and 7 and the name; count 0xFFFF_FFFF: `TooMany`; bad name ordinal: `Malformed`.

Blocked by: 3. Check: `cargo test -p retax-pe`.

## Step 5. TLS directory

Files: Create `src/tls.rs`, `tests/tls.rs`. Modify `src/lib.rs`, `tests/common/mod.rs`.

`PeFile` gains `tls: Option<Tls>`. `pub struct Tls { pub raw_data_start_va: u64, pub raw_data_end_va: u64, pub address_of_index_va: u64, pub callbacks_va: u64, pub size_of_zero_fill: u32, pub characteristics: u32, pub callbacks: Vec<u64> }`.

Directory (40 bytes): u64 @0, @8, @16, @24; u32 @32, @36. These are **VAs, not RVAs**. If `callbacks_va != 0`, convert with `va_to_rva` and read u64 VAs until 0. Over `MAX_TLS_CALLBACKS`: `TooMany`.

`write_tls`, region 0x2800-0x2FFF: callbacks `IMAGE_BASE+0x1000` and `+0x1010`, array at RVA 0x2900. Tests: both values; `callbacks_va` below the base: `VaOutOfBounds`; 0: empty list; no terminator: error.

Blocked by: 4. Check: `cargo test -p retax-pe`.

## Step 6. Relocations and exception directory

Files: Create `src/relocs.rs`, `src/exceptions.rs`, `tests/relocs.rs`. Modify `src/lib.rs`, `tests/common/mod.rs`.

`PeFile` gains `relocations: Vec<RelocationBlock>`, `exceptions: Vec<RuntimeFunction>`. `pub struct RelocationBlock { pub page_rva: u32, pub entries: Vec<Relocation> }`, `pub struct Relocation { pub kind: u8, pub offset: u16 }`, `pub struct RuntimeFunction { pub begin_rva: u32, pub end_rva: u32, pub unwind_info_rva: u32 }`.

- Block: PageRVA u32, SizeOfBlock u32 (includes the 8 header bytes), then u16 entries: `kind = e >> 12`, `offset = e & 0xFFF`. Repeat until the directory size is used. SizeOfBlock < 8, odd, or over what remains: `Malformed`. Drop kind 0. Over `MAX_RELOCATIONS`: `TooMany`.
- Exceptions: 12-byte entries; size not a multiple of 12: `Malformed`, except 12n+4 ending in the .NET `0xFFFFFFFF` marker, which is not an entry; over the limit: `TooMany`.

`write_relocs` (0x3000-0x33FF): page 0x1000, two kind-10 entries, one zero pad. `write_exceptions` (0x3400-0x37FF): 2 entries. `full_image()` calls all writers. Tests: pad dropped; SizeOfBlock 0: `Malformed`; size 13: `Malformed`; `full_image()` fills every field.

Blocked by: 5. Check: `cargo test -p retax-pe`.

## Step 7. Test program (can run beside steps 2-6)

Files: Create `test-titles/basic/Cargo.toml`, `build.rs`, `src/main.rs`, `Cargo.lock`.

- Package `basic` 0.0.0, edition 2024, `publish = false`, an empty `[workspace]` table, `panic = "abort"` in dev and release, no dependencies.
- `build.rs`: print `cargo:rustc-link-arg-bins=` for `/NODEFAULTLIB`, `/ENTRY:start`, `/SUBSYSTEM:WINDOWS`, `/DYNAMICBASE`.
- `main.rs`, `#![no_std] #![no_main]`:
  - `#[link(name = "xgameruntime", kind = "raw-dylib")]` with `XGameRuntimeInitialize() -> i32` and `XSystemGetDeviceType() -> u32`, `extern "system"`. Source comments: `https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/system/xgameruntimeinit/functions/xgameruntimeinitializewithoptions` (names the DLL), `.../xgameruntimeinit/functions/xgameruntimeinitialize`, `.../xsystem/functions/xsystemgetdevicetype`.
  - `#[link(name = "retax_synthetic_ordinals", kind = "raw-dylib")]` with `#[link_ordinal(1)] synthetic_1() -> u32` and `#[link_ordinal(7)] synthetic_7() -> u32`; comment: made-up library, not real console ordinals.
  - A static array of the three `u32` functions (this creates DIR64 relocations).
  - `#[unsafe(no_mangle)] pub extern "system" fn start() -> u32`: call `XGameRuntimeInitialize`, `read_volatile` the array, call each, `wrapping_add` the results.
  - A `#[panic_handler]` that loops.
- If the linker asks for `memcpy`, `__chkstk` or similar, stop and report it.

Blocked by: 1. Check: `cargo build --release --locked --manifest-path test-titles/basic/Cargo.toml --target-dir target/test-title-build` produces `release/basic.exe` (run `cargo generate-lockfile` for it first).

## Step 8. `retax inspect`

Files: Modify `crates/retax/src/main.rs`. Create `src/inspect.rs`, `src/report.rs`, `tests/inspect.rs` (under `crates/retax/`).

`report.rs` (all `serde::Serialize`):

```rust
pub const SCHEMA_VERSION: u32 = 1;
pub struct Report { pub schema_version: u32, pub files: Vec<FileReport> }
pub struct FileReport { pub path: String, pub pe: Option<PeSummary>, pub error: Option<String> } // skip None
pub struct PeSummary { pub machine: u16, pub entry_point_rva: u32, pub sections: Vec<SectionSummary>,
    pub imports: Vec<LibrarySummary>, pub delay_imports: Vec<LibrarySummary>, pub export_count: usize,
    pub tls_callback_count: usize, pub relocation_count: usize, pub exception_entry_count: usize }
pub struct SectionSummary { pub name: String, pub virtual_address: u32, pub virtual_size: u32,
    pub raw_size: u32, pub characteristics: u32 }
pub struct LibrarySummary { pub library: String, pub entries: Vec<EntrySummary> }
#[serde(untagged)] pub enum EntrySummary { Name { name: String, hint: u16 }, Ordinal { ordinal: u16 } }
pub fn summarize(pe: &retax_pe::PeFile) -> PeSummary
```

`inspect.rs`:
- `collect(folder) -> io::Result<Report>`: recurse, skip symlinks, take `.exe`/`.dll` in any letter case, `std::fs::read` then `parse`. Parse error: `error = e.to_string()`; read error: `"read failed: {e}"`. `path` is relative with `/`. Sort by path.
- `check_out_path(folder, out) -> Result<(), String>`: canonicalize the folder, and `out` (or its parent, `.` if empty, plus the file name). Inside the folder: `"--out must be outside the inspected folder"`. Missing parent: `"output folder does not exist"`.
- `run(folder, out) -> Result<usize, String>`: not a folder: `"folder not found"`; check the out path **before** writing; collect; pretty JSON plus newline; return the file count.

`main.rs`, arguments by hand: `retax inspect <folder> --out <file>` (`--out` in either position). Bad usage: stderr, exit 2. Run error: `error: {msg}`, exit 1. Success: `inspected {n} files`, exit 0. Messages contain no paths.

Tests (binary `env!("CARGO_BIN_EXE_retax")`, fresh folder under `CARGO_TARGET_TMPDIR`): bad `a.dll` plus `notes.txt`: one file with `error`; empty folder: `files: []`; `GAME.EXE` is included; `--out` inside the folder or equal to it: exit 1, nothing created; relative `--out report.json` accepted from outside the folder and refused from inside (set `current_dir`); no `--out`: exit 2; missing folder: exit 1.

Blocked by: 6. Check: `cargo test -p retax`.

## Step 9. End-to-end test

Files: Modify `crates/retax/tests/inspect.rs`.

`test_program() -> &'static Path` with a `OnceLock`: run `env!("CARGO") build --release --locked --manifest-path <CARGO_MANIFEST_DIR>/../../test-titles/basic/Cargo.toml --target-dir <CARGO_TARGET_TMPDIR>/test-title-build`; panic with stderr on failure.

Copy `basic.exe` into `title/`, write `title/sub/broken.dll` = `not a pe`, record each file and length, run `inspect`. Assert: paths are `basic.exe`, `sub/broken.dll`; machine 34404; `xgameruntime.dll` has both names; `retax_synthetic_ordinals.dll` has ordinals 1 and 7; `relocation_count >= 3`; `exception_entry_count >= 1`; no delay imports, exports or TLS callbacks; a `.text` section; `broken.dll` has `error` and no `pe`. The report text, lower-cased, contains neither `not a pe` nor the temp folder path (check `/`, `\` and the JSON-escaped `\\` forms). The title folder is unchanged.

Blocked by: 7, 8. Check: `cargo clean`, then `cargo test --workspace`.

## Step 10. Corruption sweep and CI

Files: Create `crates/retax-pe/tests/corruption.rs`.

On `full_image()`: every truncation `0..len` returns `Err`; for every offset, set the byte to 0x00, 0xFF and 0x80 (on a clone) and require only that `parse` returns. Under about 60 s in debug.

Then push the branch and confirm the `ci` run succeeds on `windows-latest`.

Blocked by: 9. Check: `cargo test -p retax-pe --test corruption`; CI conclusion `success`.

## Acceptance criteria

| Spec criterion | Steps |
|---|---|
| Three checks pass | 1, every step |
| Test program imports and relocations | 7, 9 |
| Parser reads all structures | 2-6 |
| `inspect` JSON fields | 8, 9 |
| Invalid file reported, others still reported | 8, 9 |
| Truncated and corrupted inputs | 2-6, 10 |
| No file contents or absolute paths | 9 |
| Refuses `--out` inside the folder | 8 |
| CI passes | 1, 10 |

## Risks

- The nested cargo build in the tests could hang on CI. Then build the test program in its own CI step.
- CI's Visual Studio version may differ from this PC's; step 9 count assertions are lower bounds.
- Reviewer focus in `retax-pe`: `with_capacity` and unchecked arithmetic on values from the file.
