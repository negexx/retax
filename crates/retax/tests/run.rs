//! End-to-end tests for `retax run`. Each test runs the built `retax` on a program in its own folder. Most write a
//! hand-made program with the builder in this file. The failure tests change a copy of the test program that
//! `test_program()` builds. No program binary is in the repository, and no game file is read.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the program builder writes fixed offsets into a buffer it sizes itself, and the helpers fail the test with a panic when a setup step fails"
)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, library, offsets};
use common::{file_bytes, fresh_dir, path_str, stderr, test_program, titles};
use retax_pe::PeFile;

/// The lines that the test program's DLLs print before the program runs, in the order that Windows uses.
const DLL_START_LINES: &str = "retax_test_lower: tls start\n\
    retax_test_lower: start\n\
    retax_test_upper: start\n";

/// The lines that the test program's DLLs print after the program returns, in reverse start order. The `tls stop` line on
/// this path is retax's choice: native Windows was seen not to make that call when the program returns from its entry
/// point. See `docs/decisions/0004-dlls-beside-the-program.md`.
const DLL_STOP_LINES: &str = "retax_test_upper: stop\n\
    retax_test_lower: tls stop\n\
    retax_test_lower: stop\n";

/// The import that a hand-made program calls from its entry point.
enum Import {
    /// The export with this ordinal.
    Ordinal(u16),
    /// The export with this name.
    Name(&'static str),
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

/// The bytes of `text` followed by a zero byte, as a name in the file.
fn nul_terminated(text: &str) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

/// A 0x600-byte program that calls one import, built from the bytes the loader reads. Its entry point passes 3 in
/// `ecx`, the first argument, and then jumps through the import's slot. A stand-in ignores the argument and returns its
/// value. `ExitProcess` exits with 3, so the same entry point shows both kinds of result.
fn program(library: &str, import: &Import) -> Vec<u8> {
    assert!(
        library.len() < 0x20,
        "the library name must end before the descriptor"
    );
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
        [0x200, 0x2000, 0x200, 0x400],
        0x4000_0040,
    );
    // `.text` at file 0x200 (RVA 0x1000): `mov ecx, 3`, then `jmp [rip+0xFF5]`, which reads the import slot at RVA 0x2000.
    put(
        &mut file,
        0x200,
        &[0xB9, 3, 0, 0, 0, 0xFF, 0x25, 0xF5, 0x0F, 0x00, 0x00],
    );
    // `.rdata` at file 0x400 (RVA 0x2000). The import address table and the lookup table hold the same entry until the
    // loader writes the stand-in's address or the export's over the slot. An ordinal entry has its top bit set.
    let entry = match import {
        Import::Ordinal(ordinal) => 0x8000_0000_0000_0000 | u64::from(*ordinal),
        Import::Name(_) => 0x2100,
    };
    put(&mut file, 0x400, &entry.to_le_bytes()); // the import address table, at RVA 0x2000
    put(&mut file, 0x410, &entry.to_le_bytes()); // the import lookup table, at RVA 0x2010
    put(&mut file, 0x440, &nul_terminated(library)); // the library name, at RVA 0x2040
    // The import descriptor at RVA 0x2060: OriginalFirstThunk, TimeDateStamp, ForwarderChain, Name and FirstThunk. Its
    // all-zero terminator follows at RVA 0x2074, so the table's 40 bytes end at 0x2088.
    put(&mut file, 0x460, &0x2010u32.to_le_bytes());
    put(&mut file, 0x46C, &0x2040u32.to_le_bytes());
    put(&mut file, 0x470, &0x2000u32.to_le_bytes());
    // A name import has its hint and name at RVA 0x2100.
    if let Import::Name(name) = import {
        put(&mut file, 0x500, &[0, 0]);
        put(&mut file, 0x502, &nul_terminated(name));
    }
    // The relocation block at RVA 0x2088: page 0x2000, 12 bytes long, one DIR64 fixup at offset 0x0A0, then padding.
    put(&mut file, 0x488, &0x2000u32.to_le_bytes());
    put(&mut file, 0x48C, &12u32.to_le_bytes());
    put(&mut file, 0x490, &0xA0A0u16.to_le_bytes());
    // The pointer that the fixup relocates, at RVA 0x20A0. The code does not use it.
    put(&mut file, 0x4A0, &0x1_4000_1000u64.to_le_bytes());
    file
}

/// Writes `bytes` as `name` in `folder`, and returns the path.
fn write_file(folder: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = folder.join(name);
    fs::write(&path, bytes).expect("write the program");
    path
}

/// An empty temp folder inside `root`. `retax run` is pointed at it, so a run folder that is left behind shows up.
fn temp_folder(root: &Path) -> PathBuf {
    let tmp = root.join("tmp");
    fs::create_dir_all(&tmp).expect("create the temp folder");
    tmp
}

/// Runs `retax run <program>` from `current_dir`, with the temp folder set to `tmp`.
fn run(current_dir: &Path, program: &Path, tmp: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_retax"))
        .arg("run")
        .arg(program)
        .current_dir(current_dir)
        .env("TMP", tmp)
        .env("TEMP", tmp)
        .output()
        .expect("run retax")
}

/// The number of entries in `folder`.
fn entries(folder: &Path) -> usize {
    fs::read_dir(folder).expect("read the folder").count()
}

/// The bytes of the test program that `test_program()` builds.
fn test_program_bytes() -> Vec<u8> {
    fs::read(test_program()).expect("read the test program")
}

/// A `u32` from a header, as a file offset.
fn offset_of(value: u32) -> usize {
    usize::try_from(value).expect("a u32 fits in usize")
}

/// The little-endian `u16` at file offset `at`.
fn read_u16(file: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([file[at], file[at + 1]])
}

/// The little-endian `u32` at file offset `at`.
fn read_u32(file: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([file[at], file[at + 1], file[at + 2], file[at + 3]])
}

/// The file offset of the PE signature, which `e_lfanew` at 0x3C names.
fn nt_offset(file: &[u8]) -> usize {
    offset_of(read_u32(file, 0x3C))
}

/// The file offset of data directory `index`. The optional header follows the 4-byte signature and the 20-byte COFF
/// header, and its 112 standard fields come before the directories. Each directory is an RVA and a size.
fn directory_offset(file: &[u8], index: usize) -> usize {
    nt_offset(file) + 24 + 112 + 8 * index
}

/// A copy of `file` with each `(offset, bytes)` written over it.
fn patched(file: &[u8], edits: &[(usize, &[u8])]) -> Vec<u8> {
    let mut copy = file.to_vec();
    for (at, bytes) in edits {
        put(&mut copy, *at, bytes);
    }
    copy
}

/// The file offset of `needle`. It must occur exactly once, so that a test changes the one place it means.
fn find_unique(file: &[u8], needle: &[u8]) -> usize {
    let found: Vec<usize> = file
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(at, _)| at)
        .collect();
    assert_eq!(
        found.len(),
        1,
        "{:?} must occur exactly once in the test program",
        String::from_utf8_lossy(needle)
    );
    found[0]
}

/// The file offset of the byte at `rva`. The loader copies that byte to `rva`, so it lies in the raw data of the section
/// that holds `rva`, within the section's virtual size.
fn file_offset(pe: &PeFile, rva: u32) -> usize {
    let section = pe
        .sections
        .iter()
        .find(|section| {
            rva >= section.virtual_address
                && rva - section.virtual_address < section.raw_size.min(section.virtual_size)
        })
        .expect("the RVA lies in a section's raw data");
    offset_of(section.raw_offset + (rva - section.virtual_address))
}

#[test]
fn run_without_a_program_is_a_usage_error() {
    let root = fresh_dir("run", "no_program");
    let tmp = temp_folder(&root);

    let output = Command::new(env!("CARGO_BIN_EXE_retax"))
        .arg("run")
        .current_dir(&root)
        .env("TMP", &tmp)
        .env("TEMP", &tmp)
        .output()
        .expect("run retax");

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("missing program"),
        "stderr: {}",
        stderr(&output)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

#[test]
fn run_with_two_programs_is_a_usage_error() {
    let root = fresh_dir("run", "two_programs");

    let output = Command::new(env!("CARGO_BIN_EXE_retax"))
        .args(["run", "a.exe", "b.exe"])
        .current_dir(&root)
        .output()
        .expect("run retax");

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("too many arguments"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn a_program_that_does_not_exist_is_not_found_and_leaves_no_folder() {
    let root = fresh_dir("run", "not_found");
    let tmp = temp_folder(&root);

    let output = run(&root, &root.join("missing.exe"), &tmp);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stderr(&output), "error: program not found\n");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

#[test]
fn a_file_that_is_not_a_pe_is_refused_and_not_started() {
    let root = fresh_dir("run", "not_a_pe");
    let tmp = temp_folder(&root);
    let path = write_file(&root, "text.exe", b"not a pe");

    let output = run(&root, &path, &tmp);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "error: not a supported program: bad DOS signature\nerror: program was not started\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

#[test]
fn a_dll_is_refused_and_not_started() {
    let root = fresh_dir("run", "dll");
    let tmp = temp_folder(&root);
    let mut bytes = program("retax_synthetic_ordinals.dll", &Import::Ordinal(1));
    // COFF Characteristics: IMAGE_FILE_DLL (0x2000) added to EXECUTABLE_IMAGE and LARGE_ADDRESS_AWARE.
    put(&mut bytes, 0x56, &0x2022u16.to_le_bytes());
    let path = write_file(&root, "library.exe", &bytes);

    let output = run(&root, &path, &tmp);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "error: refused: the program is a DLL\nerror: program was not started\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

#[test]
fn a_program_without_relocation_information_is_refused_and_not_started() {
    let root = fresh_dir("run", "no_relocations");
    let tmp = temp_folder(&root);
    let mut bytes = program("retax_synthetic_ordinals.dll", &Import::Ordinal(1));
    // Data directory 5 is the relocation table. Zeroing it leaves the program without relocation information.
    put_directory(&mut bytes, 5, 0, 0);
    let path = write_file(&root, "fixed.exe", &bytes);

    let output = run(&root, &path, &tmp);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "error: refused: the program has no relocation information\nerror: program was not started\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

#[test]
fn a_missing_import_is_listed_and_the_program_is_not_started() {
    // The library is not a stand-in, and no system DLL has this name, so the import is missing. Its entry point would
    // jump to the unresolved slot and crash if any of its code ran, so "not started" shows that none did.
    let root = fresh_dir("run", "missing_import");
    let tmp = temp_folder(&root);
    let bytes = program("retax_nosuchlib.dll", &Import::Ordinal(1));
    let path = write_file(&root, "needs.exe", &bytes);

    let output = run(&root, &path, &tmp);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "error: missing import retax_nosuchlib.dll ordinal 1\nerror: program was not started\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

#[test]
fn a_program_that_returns_has_its_result_reported_and_its_folder_is_not_written() {
    let root = fresh_dir("run", "returns");
    let tmp = temp_folder(&root);
    let title = root.join("title");
    fs::create_dir_all(&title).unwrap();
    let bytes = program("retax_synthetic_ordinals.dll", &Import::Ordinal(1));
    let path = write_file(&title, "returns.exe", &bytes);
    let before = file_bytes(&title);

    let output = run(&root, &path, &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "program returned 4097\n"
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}

/// A DLL built by hand, with `entry` as its start routine and one export, `value`, which returns 0x5151.
fn dll(entry: EntrySpec) -> Vec<u8> {
    library(&LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("value".to_string()),
            ordinal: 1,
            value: 0x5151,
        }],
        imports: Vec::new(),
        entry,
        tls: None,
        exceptions: false,
    })
}

#[test]
fn a_dll_beside_the_program_answers_its_import() {
    // The DLL's file name differs from the import name in case only.
    let root = fresh_dir("run", "beside");
    let tmp = temp_folder(&root);
    let title = root.join("title");
    fs::create_dir_all(&title).expect("create the title folder");
    let bytes = program("retax_beside.dll", &Import::Name("value"));
    let path = write_file(&title, "beside.exe", &bytes);
    write_file(&title, "Retax_Beside.DLL", &dll(EntrySpec::None));
    let before = file_bytes(&title);

    let output = run(&root, &path, &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "program returned 20817\n"
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}

#[test]
fn a_dll_whose_start_routine_fails_is_named_and_the_program_is_not_started() {
    let root = fresh_dir("run", "start_failure");
    let tmp = temp_folder(&root);
    let title = root.join("title");
    fs::create_dir_all(&title).expect("create the title folder");
    let bytes = program("retax_fail.dll", &Import::Name("value"));
    let path = write_file(&title, "fails.exe", &bytes);
    write_file(&title, "retax_fail.dll", &dll(EntrySpec::ReturnsZero));
    let before = file_bytes(&title);

    let output = run(&root, &path, &tmp);

    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert_eq!(
        stderr(&output),
        "error: the start routine of retax_fail.dll reported failure\nerror: program was not started\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}

/// A hand-made DLL with `exports`, the imports `imports`, and no start routine.
fn dll_spec(exports: Vec<ExportSpec>, imports: Vec<(String, Vec<ImportSpec>)>) -> LibrarySpec {
    LibrarySpec {
        exports,
        imports,
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    }
}

/// An export that returns `result`, by `name` if it has one, and always by `ordinal`.
fn export(name: Option<&str>, ordinal: u16, result: u32) -> ExportSpec {
    ExportSpec::Returns {
        name: name.map(str::to_string),
        ordinal,
        value: result,
    }
}

/// The imports `names`, by name, from `from`.
fn names(from: &str, names: &[&str]) -> (String, Vec<ImportSpec>) {
    let imports = names
        .iter()
        .map(|name| ImportSpec::Name((*name).to_string()))
        .collect();
    (from.to_string(), imports)
}

/// An empty `title` folder inside `root`, for a program and the DLLs beside it.
fn title_folder(root: &Path) -> PathBuf {
    let title = root.join("title");
    fs::create_dir_all(&title).expect("create the title folder");
    title
}

/// Copies the two test DLLs, without the test program, into `title`.
fn copy_test_dlls(title: &Path) {
    for name in ["retax_test_lower.dll", "retax_test_upper.dll"] {
        fs::copy(titles::built().join(name), title.join(name)).expect("copy a test DLL");
    }
}

/// Runs `retax run` on `program` in `title`, then checks that the run left nothing in `tmp` and did not change `title`.
fn run_title(root: &Path, title: &Path, program: &str, tmp: &Path) -> Output {
    let before = file_bytes(title);
    let output = run(root, &title.join(program), tmp);
    assert_eq!(entries(tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(title), before, "the program's folder changed");
    output
}

/// Checks that the run printed exactly `lines` as its errors, then said that the program was not started, exited with 1
/// and printed nothing else. So no start routine that prints a line ran.
fn assert_not_started(output: &Output, lines: &[&str]) {
    let expected: Vec<String> = lines
        .iter()
        .copied()
        .chain(Some("program was not started"))
        .map(|line| format!("error: {line}"))
        .collect();
    assert_eq!(stderr(output), expected.join("\n") + "\n");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn a_dll_beside_the_program_wins_over_a_windows_library_of_the_same_name() {
    let root = fresh_dir("run", "beats_windows");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    let bytes = program("winmm.dll", &Import::Name("timeGetTime"));
    write_file(&title, "game.exe", &bytes);
    // Windows' own `timeGetTime` returns the milliseconds since the PC started.
    let spec = dll_spec(vec![export(Some("timeGetTime"), 1, 0x5151)], Vec::new());
    write_file(&title, "winmm.dll", &library(&spec));

    let output = run_title(&root, &title, "game.exe", &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "program returned 20817\n"
    );
    assert_eq!(stderr(&output), "");
}

#[test]
fn a_dll_beside_the_program_wins_over_a_stand_in_of_the_same_name() {
    // The stand-in for ordinal 1 returns 4097, and the DLL's export returns 9.
    let root = fresh_dir("run", "beats_stand_in");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    let bytes = program("retax_synthetic_ordinals.dll", &Import::Ordinal(1));
    write_file(&title, "game.exe", &bytes);
    let spec = dll_spec(vec![export(None, 1, 9), export(None, 7, 9)], Vec::new());
    write_file(&title, "retax_synthetic_ordinals.dll", &library(&spec));

    let output = run_title(&root, &title, "game.exe", &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "program returned 9\n"
    );
    assert_eq!(stderr(&output), "");
}

/// Writes into `title` a program that imports from `retax_hub.dll`, the two test DLLs, and the hub. The hub imports from
/// both test DLLs, which print a line when they start, and then makes the imports `broken`. So a start line on stdout
/// would show that a start routine ran.
fn write_hub_title(title: &Path, broken: Vec<(String, Vec<ImportSpec>)>) {
    copy_test_dlls(title);
    let bytes = program("retax_hub.dll", &Import::Name("value"));
    write_file(title, "game.exe", &bytes);
    let mut imports = vec![
        names("retax_test_upper.dll", &["upper_named"]),
        names("retax_test_lower.dll", &["lower_value"]),
    ];
    imports.extend(broken);
    let spec = dll_spec(vec![export(Some("value"), 1, 0x5151)], imports);
    write_file(title, "retax_hub.dll", &library(&spec));
}

#[test]
fn the_hub_with_nothing_broken_starts_the_test_dlls() {
    // The control for the three tests of broken DLLs: without the broken ones, the same title prints the start lines.
    let root = fresh_dir("run", "hub");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_hub_title(&title, Vec::new());

    let output = run_title(&root, &title, "game.exe", &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{DLL_START_LINES}{DLL_STOP_LINES}program returned 20817\n")
    );
    assert_eq!(stderr(&output), "");
}

#[test]
fn a_missing_file_a_file_that_is_not_a_dll_and_a_wrong_machine_are_listed_together() {
    let root = fresh_dir("run", "broken_files");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_hub_title(
        &title,
        vec![
            names("retax_absent.dll", &["value"]),
            names("retax_notdll.dll", &["value"]),
            names("retax_x86.dll", &["value"]),
        ],
    );
    let spec = dll_spec(vec![export(Some("value"), 1, 1)], Vec::new());
    let good = library(&spec);
    let at = offsets(&spec);
    // `Characteristics` without IMAGE_FILE_DLL.
    let not_a_dll = patched(&good, &[(at.characteristics, &0x0022u16.to_le_bytes())]);
    write_file(&title, "retax_notdll.dll", &not_a_dll);
    let x86 = patched(&good, &[(at.machine, &0x014Cu16.to_le_bytes())]);
    write_file(&title, "retax_x86.dll", &x86);

    let output = run_title(&root, &title, "game.exe", &tmp);

    assert_not_started(
        &output,
        &[
            "retax_notdll.dll: refused: the file is not a DLL",
            "retax_x86.dll: not a supported program: unsupported machine 0x014c",
            "retax_hub.dll: missing import retax_absent.dll value",
        ],
    );
}

#[test]
fn dlls_without_relocations_with_delay_imports_and_with_another_fixup_type_are_listed_together() {
    let root = fresh_dir("run", "broken_images");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_hub_title(
        &title,
        vec![
            names("retax_fixed.dll", &["value"]),
            names("retax_delay.dll", &["value"]),
            names("retax_type3.dll", &["value"]),
        ],
    );
    let spec = dll_spec(vec![export(Some("value"), 1, 1)], Vec::new());
    let good = library(&spec);
    let at = offsets(&spec);
    let fixed = patched(&good, &[(directory_offset(&good, 5), &[0; 8])]);
    write_file(&title, "retax_fixed.dll", &fixed);
    // Directory 13 at RVA 0x1E0, in the zero padding of the headers, so the table parses and lists nothing.
    let delay = patched(
        &good,
        &[
            (at.directory_13_rva, &0x1E0u32.to_le_bytes()),
            (at.directory_13_size, &32u32.to_le_bytes()),
        ],
    );
    write_file(&title, "retax_delay.dll", &delay);
    let fixup = read_u16(&good, at.relocation_entry);
    let type_3 = ((3 << 12) | (fixup & 0x0FFF)).to_le_bytes();
    write_file(
        &title,
        "retax_type3.dll",
        &patched(&good, &[(at.relocation_entry, &type_3)]),
    );

    let output = run_title(&root, &title, "game.exe", &tmp);

    assert_not_started(
        &output,
        &[
            "retax_fixed.dll: refused: the program has no relocation information",
            "retax_delay.dll: refused: the program has delay-loaded imports",
            "retax_type3.dll: refused: unsupported relocation type 3",
        ],
    );
}

#[test]
fn missing_and_forwarded_exports_and_a_loop_are_listed_together() {
    // Windows has `timeGetTime` and `timeBeginPeriod`, and retax has a stand-in for ordinal 1. None of them may answer,
    // because DLLs of those names are beside the program.
    let root = fresh_dir("run", "broken_exports");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_hub_title(
        &title,
        vec![
            names("winmm.dll", &["timeGetTime", "timeBeginPeriod"]),
            (
                "retax_synthetic_ordinals.dll".to_string(),
                vec![ImportSpec::Ordinal(1)],
            ),
            names("retax_loop_a.dll", &["value"]),
        ],
    );
    let winmm = dll_spec(
        vec![
            export(Some("other"), 1, 1),
            ExportSpec::Forwarder {
                name: "timeBeginPeriod".to_string(),
                ordinal: 2,
                target: "kernel32.Sleep".to_string(),
            },
        ],
        Vec::new(),
    );
    write_file(&title, "winmm.dll", &library(&winmm));
    let ordinals = dll_spec(vec![export(None, 2, 9)], Vec::new());
    write_file(&title, "retax_synthetic_ordinals.dll", &library(&ordinals));
    for (name, other) in [
        ("retax_loop_a.dll", "retax_loop_b.dll"),
        ("retax_loop_b.dll", "retax_loop_a.dll"),
    ] {
        let spec = dll_spec(
            vec![export(Some("value"), 1, 1)],
            vec![names(other, &["value"])],
        );
        write_file(&title, name, &library(&spec));
    }

    let output = run_title(&root, &title, "game.exe", &tmp);

    assert_not_started(
        &output,
        &[
            "refused: DLLs import each other in a loop: retax_loop_a.dll -> retax_loop_b.dll -> retax_loop_a.dll",
            "retax_hub.dll: missing import winmm.dll timeGetTime",
            "retax_hub.dll: missing import winmm.dll timeBeginPeriod (forwarded export)",
            "retax_hub.dll: missing import retax_synthetic_ordinals.dll ordinal 1",
        ],
    );
}

#[test]
fn a_failed_start_stops_the_dlls_that_started_and_does_not_run_the_program() {
    let root = fresh_dir("run", "start_failure_after_dlls");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    copy_test_dlls(&title);
    let bytes = program("fail.dll", &Import::Name("value"));
    write_file(&title, "game.exe", &bytes);
    let mut spec = dll_spec(
        vec![export(Some("value"), 1, 0x5151)],
        vec![names("retax_test_upper.dll", &["upper_named"])],
    );
    spec.entry = EntrySpec::ReturnsZero;
    write_file(&title, "fail.dll", &library(&spec));

    let output = run_title(&root, &title, "game.exe", &tmp);

    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert_eq!(
        stderr(&output),
        "error: the start routine of fail.dll reported failure\nerror: program was not started\n"
    );
    // No "program returned" line: the program did not run.
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{DLL_START_LINES}{DLL_STOP_LINES}")
    );
}

#[test]
fn a_crash_inside_a_dll_is_reported_with_its_exception_code() {
    // The DLL's export is `ud2`. An import that was not written would give an access violation, 0xc0000005, instead.
    let root = fresh_dir("run", "dll_crashes");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    let bytes = program("retax_fault.dll", &Import::Name("fault"));
    write_file(&title, "game.exe", &bytes);
    let spec = dll_spec(
        vec![ExportSpec::Faults {
            name: "fault".to_string(),
            ordinal: 1,
        }],
        Vec::new(),
    );
    write_file(&title, "retax_fault.dll", &library(&spec));

    let output = run_title(&root, &title, "game.exe", &tmp);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "error: program crashed with exception 0xc000001d\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
}

#[test]
fn an_import_name_with_a_path_is_missing_and_opens_no_file() {
    // Each planted file is the lower test DLL, which prints a line when it starts and exports `lower_value`. So a retax
    // that followed a name to its file would not print what this test expects.
    let root = fresh_dir("run", "path_names");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    let current = root.join("cwd");
    fs::create_dir_all(title.join("sub")).expect("create the sub-folder");
    fs::create_dir_all(&current).expect("create the working folder");
    let lower = fs::read(titles::built().join("retax_test_lower.dll")).expect("read the lower DLL");
    write_file(&root, "x.dll", &lower);
    write_file(&title.join("sub"), "x.dll", &lower);
    write_file(&current, "x.dll", &lower);
    assert!(title.join(r"..\x.dll").is_file(), "one level up");
    assert!(title.join("sub/x.dll").is_file(), "in the sub-folder");
    // A name with a drive and no `\` is relative to the working folder of that drive, which is `current` here.
    let (drive, _) = path_str(&current)
        .split_once(':')
        .expect("the test folder is on a drive");
    let on_drive = format!("{drive}:x.dll");
    for (name, printed) in [
        (r"..\x.dll", r"..\\x.dll"),
        ("sub/x.dll", "sub/x.dll"),
        (on_drive.as_str(), on_drive.as_str()),
    ] {
        let bytes = program(name, &Import::Name("lower_value"));
        write_file(&title, "game.exe", &bytes);
        let before = file_bytes(&root);

        let output = run(&current, &title.join("game.exe"), &tmp);

        assert_not_started(&output, &[&format!("missing import {printed} lower_value")]);
        assert_eq!(entries(&tmp), 0, "{name}: a run folder was left behind");
        assert_eq!(file_bytes(&root), before, "{name}: a file changed");
    }

    // The control: under a plain name beside the program, the same file is loaded, starts and answers the import.
    let bytes = program("x.dll", &Import::Name("lower_value"));
    write_file(&title, "game.exe", &bytes);
    write_file(&title, "x.dll", &lower);

    let output = run_title(&current, &title, "game.exe", &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "retax_test_lower: tls start\nretax_test_lower: start\nretax_test_lower: tls stop\n\
         retax_test_lower: stop\nprogram returned 4325\n"
    );
}

#[test]
fn a_dll_file_over_1_gib_is_refused() {
    let root = fresh_dir("run", "dll_too_large");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    let bytes = program("retax_big.dll", &Import::Name("value"));
    let path = write_file(&title, "game.exe", &bytes);
    // One byte over 1 GiB. The file is removed after the run, and its contents are not read here.
    let big = title.join("retax_big.dll");
    let length = (1u64 << 30) + 1;
    fs::File::create(&big)
        .and_then(|file| file.set_len(length))
        .expect("create the large file");

    let output = run(&root, &path, &tmp);

    let left = fs::metadata(&big);
    let files = entries(&title);
    fs::remove_file(&big).expect("remove the large file");
    assert_not_started(
        &output,
        &["retax_big.dll: refused: file is larger than 1 GiB"],
    );
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    let left = left.expect("read the large file's metadata");
    assert_eq!(left.len(), length, "the large file changed");
    assert_eq!(files, 2, "the program's folder changed");
    let program = fs::read(&path).expect("read the program");
    assert_eq!(program, bytes, "the program changed");
}

#[test]
fn a_program_that_crashes_is_reported_with_its_exception_code() {
    // The entry point executes `ud2`, an illegal instruction, so Windows ends the process with its exception code.
    let root = fresh_dir("run", "crashes");
    let tmp = temp_folder(&root);
    let mut bytes = program("retax_synthetic_ordinals.dll", &Import::Ordinal(1));
    put(&mut bytes, 0x200, &[0x0F, 0x0B]);
    let path = write_file(&root, "crashes.exe", &bytes);

    let output = run(&root, &path, &tmp);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "error: program crashed with exception 0xc000001d\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

#[test]
fn a_program_that_ends_itself_is_reported_with_its_exit_code() {
    // The entry point passes 3 to `ExitProcess` from kernel32.dll, which is not a stand-in, so the system's own export
    // runs. The process ends before the program returns, so the status file has `loaded` and no `returned` line.
    let root = fresh_dir("run", "ends_itself");
    let tmp = temp_folder(&root);
    let bytes = program("kernel32.dll", &Import::Name("ExitProcess"));
    let path = write_file(&root, "exits.exe", &bytes);

    let output = run(&root, &path, &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "program ended itself with code 3\n"
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

#[test]
fn the_test_program_returns_its_result_and_its_folder_is_not_written() {
    // basic.exe and its DLLs are built by the test, copied into a folder of their own and run through `retax run`.
    // The program's checks pass when it returns 0x600D.
    let root = fresh_dir("run", "test_program");
    let tmp = temp_folder(&root);
    let title = root.join("title");
    fs::create_dir_all(&title).expect("create the title folder");
    titles::copy_title(&title);
    let before = file_bytes(&title);

    let output = run(&root, &title.join("basic.exe"), &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{DLL_START_LINES}{DLL_STOP_LINES}program returned 24589\n")
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}

#[test]
fn missing_imports_are_listed_for_libraries_that_are_not_beside_the_program() {
    // The program imports from a library that is not beside it, and that no stand-in or system DLL has.
    let root = fresh_dir("run", "missing_imports");
    let tmp = temp_folder(&root);
    let title = root.join("title");
    fs::create_dir_all(&title).expect("create the title folder");
    let original = test_program_bytes();
    // Each new name is as long as the one it replaces, so no offset in the file moves.
    let library_name = find_unique(&original, b"retax_synthetic_ordinals.dll\0");
    let function_name = find_unique(&original, b"CloseHandle\0");
    let program = patched(
        &original,
        &[
            (library_name, b"retax_nosuchlib_ordinals.dll\0"),
            (function_name, b"CloseHandlX\0"),
        ],
    );
    titles::copy_title(&title);
    write_file(&title, "basic.exe", &program);
    let before = file_bytes(&title);

    let output = run(&title, &title.join("basic.exe"), &tmp);

    let errors = stderr(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {errors}");
    for line in [
        "error: missing import retax_nosuchlib_ordinals.dll ordinal 1",
        "error: missing import retax_nosuchlib_ordinals.dll ordinal 7",
        "error: missing import kernel32.dll CloseHandlX",
        "error: program was not started",
    ] {
        assert!(
            errors.lines().any(|found| found == line),
            "stderr has no {line:?} line: {errors}"
        );
    }
    assert_eq!(errors.lines().count(), 4, "stderr: {errors}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}

#[test]
fn the_test_program_that_crashes_on_entry_is_reported_with_its_exception_code() {
    let root = fresh_dir("run", "test_program_crash");
    let tmp = temp_folder(&root);
    let title = root.join("title");
    fs::create_dir_all(&title).expect("create the title folder");
    let original = test_program_bytes();
    let pe = retax_pe::parse(&original).expect("parse the test program");
    // `ud2` is the two bytes 0F 0B. Written over the entry point, they make its first instruction an illegal one.
    let entry = file_offset(&pe, pe.entry_point_rva);
    titles::copy_title(&title);
    write_file(
        &title,
        "basic.exe",
        &patched(&original, &[(entry, &[0x0F, 0x0B])]),
    );
    let before = file_bytes(&title);

    let output = run(&root, &title.join("basic.exe"), &tmp);

    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert_eq!(
        stderr(&output),
        "error: program crashed with exception 0xc000001d\n"
    );
    // The DLLs started before the program's first instruction, and a crash gives no end calls.
    assert_eq!(String::from_utf8_lossy(&output.stdout), DLL_START_LINES);
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}

#[test]
fn the_test_program_without_an_exception_table_returns_14() {
    let root = fresh_dir("run", "test_program_no_table");
    let tmp = temp_folder(&root);
    let title = root.join("title");
    fs::create_dir_all(&title).expect("create the title folder");
    let original = test_program_bytes();
    // Data directory 3 is the exception table. Without it the loader registers no unwind data, so the stack walk finds
    // no function at its first frame, and check 14 returns 14.
    titles::copy_title(&title);
    write_file(
        &title,
        "basic.exe",
        &patched(&original, &[(directory_offset(&original, 3), &[0; 8])]),
    );
    let before = file_bytes(&title);

    let output = run(&root, &title.join("basic.exe"), &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{DLL_START_LINES}{DLL_STOP_LINES}program returned 14\n")
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}

#[test]
fn refused_programs_are_not_started_and_leave_nothing_behind() {
    let original = test_program_bytes();
    let machine = nt_offset(&original) + 4;
    let characteristics = machine + 18;
    let dll = read_u16(&original, characteristics) | 0x2000;
    // Each case gives the file and the reason that retax prints. The machine's reason names the value it refuses.
    let cases: [(&str, Vec<u8>, &str); 4] = [
        (
            "not_a_pe",
            b"not a pe".to_vec(),
            "error: not a supported program: bad DOS signature",
        ),
        (
            "machine",
            patched(&original, &[(machine, &0x014Cu16.to_le_bytes())]),
            "error: not a supported program: unsupported machine 0x014c",
        ),
        (
            "dll",
            patched(&original, &[(characteristics, &dll.to_le_bytes())]),
            "error: refused: the program is a DLL",
        ),
        (
            "no_relocations",
            patched(&original, &[(directory_offset(&original, 5), &[0; 8])]),
            "error: refused: the program has no relocation information",
        ),
    ];
    for (name, bytes, reason) in cases {
        let root = fresh_dir("run", &format!("refused_{name}"));
        let tmp = temp_folder(&root);
        let title = root.join("title");
        fs::create_dir_all(&title).expect("create the title folder");
        // The DLLs sit beside the file, so an empty stdout shows that none of them started.
        titles::copy_title(&title);
        write_file(&title, "refused.exe", &bytes);
        let before = file_bytes(&title);

        let output = run(&root, &title.join("refused.exe"), &tmp);

        assert_eq!(
            output.status.code(),
            Some(1),
            "{name}: stderr: {}",
            stderr(&output)
        );
        assert_eq!(
            stderr(&output),
            format!("{reason}\nerror: program was not started\n"),
            "{name}: stderr"
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "",
            "{name}: stdout"
        );
        assert_eq!(entries(&tmp), 0, "{name}: a run folder was left behind");
        assert_eq!(
            file_bytes(&title),
            before,
            "{name}: the program's folder changed"
        );
    }
}

#[test]
fn a_program_in_the_temp_folder_is_refused_before_anything_is_created() {
    let root = fresh_dir("run", "in_temp_folder");
    let folder = root.join("title");
    fs::create_dir_all(&folder).expect("create the folder");
    let bytes = program("retax_synthetic_ordinals.dll", &Import::Ordinal(1));
    let path = write_file(&folder, "game.exe", &bytes);
    let message =
        "error: the program is in the temp folder, which retax uses for its own files; move it\n";

    // TMP and TEMP name the program's own folder, so the run folder would be made beside the program.
    let output = run(&root, &path, &folder);

    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert_eq!(stderr(&output), message);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    let contents = file_bytes(&folder);
    assert_eq!(contents.len(), 1, "the folder holds {:?}", contents.keys());
    assert_eq!(contents["game.exe"], bytes);

    // A bare file name is in the working folder, so the same check applies from inside the folder.
    let output = run(&folder, Path::new("game.exe"), &folder);
    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert_eq!(stderr(&output), message);
    assert_eq!(entries(&folder), 1, "a run folder was left behind");
}
