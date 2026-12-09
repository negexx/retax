//! Loads a hand-made test program into this process and runs it. The program is built here from the bytes that the
//! plan describes, so no program binary is in the repository. Its one import is `Answer` from `standin.dll`. Its code
//! calls that import through the import address table, and its entry point reads a pointer that needs a relocation.
//!
//! A process can hold one loaded program, and a load that succeeds claims the process. Only the first test below gets
//! as far as a successful load. The other tests are refused before the claim, so they cannot affect it.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use retax_loader::{LoadError, Loaded, StandIn, Symbol, load};

/// What the stand-in `Answer` returns. The program's entry point returns this, through the import.
const ANSWER: u32 = 0x1234_5678;

/// The stand-in for `standin.dll` `Answer`.
extern "system" fn answer() -> u32 {
    ANSWER
}

/// The stand-in table that answers the test program's one import.
fn answer_stand_in() -> StandIn {
    StandIn {
        library: "standin.dll",
        symbol: Symbol::Name("Answer"),
        address: answer as *const () as usize,
    }
}

/// Writes `bytes` at file offset `at`.
fn put(file: &mut [u8], at: usize, bytes: &[u8]) {
    file[at..at + bytes.len()].copy_from_slice(bytes);
}

/// Writes data directory `index` as its RVA and its size. The directories start at file offset 0xC8.
fn put_directory(file: &mut [u8], index: usize, rva: u32, size: u32) {
    put(file, 0xC8 + 8 * index, &rva.to_le_bytes());
    put(file, 0xCC + 8 * index, &size.to_le_bytes());
}

/// Writes a section header at `at`: the name, then `VirtualSize`, `VirtualAddress`, `SizeOfRawData` and
/// `PointerToRawData` from `fields`, then `Characteristics`.
fn put_section(file: &mut [u8], at: usize, name: &str, fields: [u32; 4], characteristics: u32) {
    let [virtual_size, virtual_address, raw_size, raw_offset] = fields;
    put(file, at, name.as_bytes());
    put(file, at + 8, &virtual_size.to_le_bytes());
    put(file, at + 12, &virtual_address.to_le_bytes());
    put(file, at + 16, &raw_size.to_le_bytes());
    put(file, at + 20, &raw_offset.to_le_bytes());
    put(file, at + 36, &characteristics.to_le_bytes());
}

/// The bytes of a `RUNTIME_FUNCTION`: its begin RVA, its end RVA and the RVA of its unwind info.
fn runtime_function(begin: u32, end: u32, unwind: u32) -> Vec<u8> {
    [begin, end, unwind]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// The 0x600-byte test program. Its headers have two sections. `.text` holds the entry point at RVA 0x1000, which
/// reads the pointer at RVA 0x20A0 (the preferred address of the stub at 0x1010) and jumps there. The stub jumps
/// through the import address table at RVA 0x2000, so the import's address is what the program ends up calling.
/// `.rdata` holds the import tables, the import descriptor, the relocation block and the pointer.
fn program() -> Vec<u8> {
    let mut file = vec![0u8; 0x600];
    // The DOS header and the PE signature.
    put(&mut file, 0x00, b"MZ");
    put(&mut file, 0x3C, &0x40u32.to_le_bytes());
    put(&mut file, 0x40, b"PE\0\0");
    // The COFF header: x64, two sections, a 0xF0-byte optional header, executable and large-address-aware.
    put(&mut file, 0x44, &0x8664u16.to_le_bytes());
    put(&mut file, 0x46, &2u16.to_le_bytes());
    put(&mut file, 0x54, &0xF0u16.to_le_bytes());
    put(&mut file, 0x56, &0x0022u16.to_le_bytes());
    // The optional header (PE32+) starts at 0x58.
    put(&mut file, 0x58, &0x020Bu16.to_le_bytes());
    put(&mut file, 0x5A, &[14]);
    put(&mut file, 0x68, &0x1000u32.to_le_bytes()); // AddressOfEntryPoint
    put(&mut file, 0x70, &0x1_4000_0000u64.to_le_bytes()); // ImageBase
    put(&mut file, 0x78, &0x1000u32.to_le_bytes()); // SectionAlignment
    put(&mut file, 0x7C, &0x200u32.to_le_bytes()); // FileAlignment
    put(&mut file, 0x80, &6u16.to_le_bytes()); // MajorOperatingSystemVersion
    put(&mut file, 0x88, &6u16.to_le_bytes()); // MajorSubsystemVersion
    put(&mut file, 0x90, &0x3000u32.to_le_bytes()); // SizeOfImage
    put(&mut file, 0x94, &0x200u32.to_le_bytes()); // SizeOfHeaders
    put(&mut file, 0x9C, &3u16.to_le_bytes()); // Subsystem: console
    put(&mut file, 0x9E, &0x0160u16.to_le_bytes()); // DllCharacteristics: high entropy, dynamic base, NX compatible
    put(&mut file, 0xA0, &0x10_0000u64.to_le_bytes()); // SizeOfStackReserve
    put(&mut file, 0xA8, &0x1000u64.to_le_bytes()); // SizeOfStackCommit
    put(&mut file, 0xB0, &0x10_0000u64.to_le_bytes()); // SizeOfHeapReserve
    put(&mut file, 0xB8, &0x1000u64.to_le_bytes()); // SizeOfHeapCommit
    put(&mut file, 0xC4, &16u32.to_le_bytes()); // NumberOfRvaAndSizes
    // Directory 1 is the import table: one descriptor and its zero terminator. Directory 5 is the relocation table.
    put_directory(&mut file, 1, 0x2060, 40);
    put_directory(&mut file, 5, 0x2088, 12);
    // The section headers.
    put_section(
        &mut file,
        0x148,
        ".text",
        [0x20, 0x1000, 0x200, 0x200],
        0x6000_0020,
    );
    put_section(
        &mut file,
        0x170,
        ".rdata",
        [0xB0, 0x2000, 0x200, 0x400],
        0x4000_0040,
    );
    // `.text` at file 0x200 (RVA 0x1000): `mov rax, [rip+0x1099]` reads 0x20A0, then `jmp rax`. The stub at
    // RVA 0x1010 is `jmp [rip+0xFEA]`, which reads the import address table at RVA 0x2000.
    put(
        &mut file,
        0x200,
        &[0x48, 0x8B, 0x05, 0x99, 0x10, 0x00, 0x00, 0xFF, 0xE0],
    );
    put(&mut file, 0x210, &[0xFF, 0x25, 0xEA, 0x0F, 0x00, 0x00]);
    // `.rdata` at file 0x400 (RVA 0x2000).
    // The import address table holds the name's RVA until the loader writes the stand-in's address over it.
    put(&mut file, 0x400, &0x2040u64.to_le_bytes());
    put(&mut file, 0x410, &0x2040u64.to_le_bytes()); // the import name table
    put(&mut file, 0x440, b"\0\0Answer\0"); // the hint, then the name, at RVA 0x2040
    put(&mut file, 0x450, b"standin.dll\0"); // at RVA 0x2050
    // The import descriptor at RVA 0x2060: OriginalFirstThunk, TimeDateStamp, ForwarderChain, Name and FirstThunk. Its
    // all-zero terminator follows at RVA 0x2074, so the table's 40 bytes end at 0x2088.
    put(&mut file, 0x460, &0x2010u32.to_le_bytes());
    put(&mut file, 0x46C, &0x2050u32.to_le_bytes());
    put(&mut file, 0x470, &0x2000u32.to_le_bytes());
    // The relocation block at RVA 0x2088: page 0x2000, 12 bytes long, one DIR64 fixup at offset 0x0A0, then padding.
    put(&mut file, 0x488, &0x2000u32.to_le_bytes());
    put(&mut file, 0x48C, &12u32.to_le_bytes());
    put(&mut file, 0x490, &0xA0A0u16.to_le_bytes());
    // The pointer at RVA 0x20A0.
    put(&mut file, 0x4A0, &0x1_4000_1010u64.to_le_bytes());
    file
}

/// Loads `bytes` with `stand_ins`. The helper folder is this test target's temp folder. The program has no per-thread
/// data, so no helper DLL is written into it.
fn load_bytes(bytes: &[u8], stand_ins: &[StandIn]) -> Result<Loaded, LoadError> {
    load(bytes, stand_ins, Path::new(env!("CARGO_TARGET_TMPDIR")))
}

/// The refusal with `reason` as its text.
fn refused(reason: &str) -> LoadError {
    LoadError::Refused(reason.to_string())
}

/// A new, empty folder under this test target's temp folder. The name carries the test's name and the process id.
fn fresh_folder(name: &str) -> PathBuf {
    let folder =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("load-{name}-{}", process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the test folder can be created");
    folder
}

/// Removes a folder, and everything in it, when the test ends, even if an assertion failed.
struct RemoveFolder(PathBuf);

impl Drop for RemoveFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_program_runs_and_returns_what_its_entry_point_returns() {
    let stand_ins = [answer_stand_in()];

    // Each program below is refused before the claim, at a different step. The load after them must still succeed,
    // which shows that a refused load does not claim the process.
    let mut without_relocations = program();
    put_directory(&mut without_relocations, 5, 0, 0);
    assert_eq!(
        load_bytes(&without_relocations, &stand_ins).expect_err("no relocations is refused"),
        refused("the program has no relocation information")
    );
    assert_eq!(
        load_bytes(&program(), &[]).expect_err("a missing import is refused"),
        LoadError::MissingImports(vec!["standin.dll Answer".to_string()])
    );
    let mut bad_table = program();
    put_directory(&mut bad_table, 3, 0x2094, 12);
    // The one entry ends one byte past the image.
    put(
        &mut bad_table,
        0x494,
        &runtime_function(0x1000, 0x3001, 0x2FF0),
    );
    assert_eq!(
        load_bytes(&bad_table, &stand_ins)
            .expect_err("an exception table past the image is refused"),
        LoadError::OutOfBounds("exception table")
    );

    let loaded = load_bytes(&program(), &stand_ins).expect("the program loads");
    assert_eq!(
        loaded.run(),
        ANSWER,
        "the entry point returns the stand-in's value"
    );

    assert_eq!(
        load_bytes(&program(), &stand_ins).expect_err("a second program is refused"),
        refused("a program has already been loaded in this process")
    );
}

#[test]
fn a_program_without_relocation_information_is_refused() {
    let mut bytes = program();
    put_directory(&mut bytes, 5, 0, 0);
    assert_eq!(
        load_bytes(&bytes, &[answer_stand_in()]).expect_err("no relocations is refused"),
        refused("the program has no relocation information")
    );
}

#[test]
fn a_program_with_a_missing_import_is_not_started() {
    assert_eq!(
        load_bytes(&program(), &[]).expect_err("a missing import is refused"),
        LoadError::MissingImports(vec!["standin.dll Answer".to_string()])
    );
}

#[test]
fn an_exception_table_past_the_image_is_refused() {
    let mut bytes = program();
    put_directory(&mut bytes, 3, 0x2094, 12);
    put(&mut bytes, 0x494, &runtime_function(0x1000, 0x3001, 0x2FF0));
    assert_eq!(
        load_bytes(&bytes, &[answer_stand_in()])
            .expect_err("an exception table past the image is refused"),
        LoadError::OutOfBounds("exception table")
    );
}

#[test]
fn an_entry_point_outside_executable_memory_is_refused() {
    // RVA 0x2000 is in `.rdata`, which is read-only, so the entry point is not code.
    let mut bytes = program();
    put(&mut bytes, 0x68, &0x2000u32.to_le_bytes());
    assert_eq!(
        load_bytes(&bytes, &[answer_stand_in()])
            .expect_err("an entry point outside code is refused"),
        refused("the entry point at 0x2000 is not in executable memory")
    );
}

#[test]
fn the_exception_table_is_read_after_the_import_slots_are_written() {
    // The table's unwind info is the import address table's first slot. Before the slot is written, it holds the
    // name's RVA 0x2040, whose first byte sets no flags, so the table would pass. The stand-in's address is written
    // into the slot first. Its low byte sets the handler flag, and the handler address after the four-byte header is
    // 0x3000, which is outside the image. So the table is refused only if the check reads the slot's final bytes.
    let mut bytes = program();
    put_directory(&mut bytes, 3, 0x2094, 12);
    put(&mut bytes, 0x494, &runtime_function(0x1000, 0x1010, 0x2000));
    let stand_in = StandIn {
        library: "standin.dll",
        symbol: Symbol::Name("Answer"),
        address: 0x0000_3000_0000_0009,
    };
    assert_eq!(
        load_bytes(&bytes, &[stand_in]).expect_err("the final bytes of the table are refused"),
        LoadError::OutOfBounds("exception table")
    );
}

#[test]
fn a_thread_routine_outside_executable_memory_is_refused_before_any_helper_is_written() {
    // The per-thread directory sits in the header area, which `layout` copies as it is. It has no data and an index
    // slot at RVA 0x1C8. Its one callback, at RVA 0x2010, is read-only data, and the callback list ends with a zero.
    let mut bytes = program();
    put_directory(&mut bytes, 9, 0x1A0, 40);
    put(&mut bytes, 0x1A0, &0x1_4000_01A0u64.to_le_bytes()); // StartAddressOfRawData
    put(&mut bytes, 0x1A8, &0x1_4000_01A0u64.to_le_bytes()); // EndAddressOfRawData
    put(&mut bytes, 0x1B0, &0x1_4000_01C8u64.to_le_bytes()); // AddressOfIndex
    put(&mut bytes, 0x1B8, &0x1_4000_01D0u64.to_le_bytes()); // AddressOfCallBacks
    put(&mut bytes, 0x1D0, &0x1_4000_2010u64.to_le_bytes()); // the one callback
    let folder = fresh_folder("thread-routine");
    let _cleanup = RemoveFolder(folder.clone());
    assert_eq!(
        load(&bytes, &[answer_stand_in()], &folder)
            .expect_err("a thread routine in read-only data is refused"),
        refused("the thread routine at 0x2010 is not in executable memory")
    );
    assert_eq!(
        fs::read_dir(&folder)
            .expect("the test folder can be listed")
            .count(),
        0,
        "no helper DLL is written for a refused program"
    );
}
