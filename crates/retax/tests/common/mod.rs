//! Helpers shared by the end-to-end test files. A test file uses some of them, so the unused ones are allowed.

#![allow(
    dead_code,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "each test file uses some of these helpers, and they fail the test with a panic when a setup step or the test program fails"
)]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

use self::program::{put, put_directory, put_section};
use library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec};

// The loader's tests build the test titles with the same file.
#[path = "../../../retax-loader/tests/common/titles.rs"]
pub mod titles;

// The loader's tests build hand-made DLLs with these two files. `library` reaches `program` as `super::program`, so they
// stay siblings here, as they are in the loader's tests.
#[path = "../../../retax-loader/tests/common/library.rs"]
pub mod library;
#[path = "../../../retax-loader/tests/common/program.rs"]
pub mod program;

/// The import that a hand-made program calls from its entry point.
pub enum Import {
    /// The export with this ordinal.
    Ordinal(u16),
    /// The export with this name.
    Name(&'static str),
}

/// A new, empty folder for one test, under `suite` in the target temp directory. Leftovers from an earlier run are
/// removed first.
pub fn fresh_dir(suite: &str, name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(suite)
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test folder");
    dir
}

pub fn path_str(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The test program, built once per test run with its DLLs. Returns the path of its `basic.exe`.
pub fn test_program() -> PathBuf {
    titles::built().join("basic.exe")
}

/// The bytes of every file under `folder`, keyed by its path relative to `folder`, with `/`.
pub fn file_bytes(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut contents = BTreeMap::new();
    let mut pending = vec![(folder.to_path_buf(), String::new())];
    while let Some((dir, relative)) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("read folder") {
            let entry = entry.expect("read folder entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            if entry.file_type().expect("file type").is_dir() {
                pending.push((entry.path(), relative));
            } else {
                let bytes = fs::read(entry.path()).expect("read file");
                contents.insert(relative, bytes);
            }
        }
    }
    contents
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
pub fn program(library: &str, import: &Import) -> Vec<u8> {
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
pub fn write_file(folder: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = folder.join(name);
    fs::write(&path, bytes).expect("write the program");
    path
}

/// An empty temp folder inside `root`. `retax run` is pointed at it, so a run folder that is left behind shows up.
pub fn temp_folder(root: &Path) -> PathBuf {
    let tmp = root.join("tmp");
    fs::create_dir_all(&tmp).expect("create the temp folder");
    tmp
}

/// The path of `retax.exe`, with `retax_child.dll` built beside it. `cargo test` leaves a library's DLL in a folder
/// of its own, so this builds the library into the folder of the exe, once per test program. The build has the
/// profile of that folder, so a release test gets a release DLL. A DLL from an earlier build is rebuilt if its
/// source changed.
pub fn retax() -> &'static Path {
    static RETAX: OnceLock<PathBuf> = OnceLock::new();
    RETAX
        .get_or_init(|| {
            let exe = Path::new(env!("CARGO_BIN_EXE_retax"));
            let folder = exe.parent().expect("retax.exe is in a folder");
            let target = folder
                .parent()
                .expect("the folder of retax.exe is in a target folder");
            let mut cargo = Command::new(env!("CARGO"));
            cargo
                .args(["build", "--locked", "-p", "retax", "--lib", "--target-dir"])
                .arg(target);
            if folder.file_name() == Some(OsStr::new("release")) {
                cargo.arg("--release");
            }
            let output = cargo
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .output()
                .expect("run cargo to build retax_child.dll");
            assert!(
                output.status.success(),
                "building retax_child.dll failed:\n{}",
                stderr(&output)
            );
            assert!(
                folder.join("retax_child.dll").is_file(),
                "retax_child.dll is not beside retax.exe"
            );
            exe.to_path_buf()
        })
        .as_path()
}

/// Runs `retax run <program>` from `current_dir`, with the temp folder set to `tmp`.
pub fn run(current_dir: &Path, program: &Path, tmp: &Path) -> Output {
    run_with(current_dir, &[], program, tmp)
}

/// Runs `retax run` with `options` before `program`, from `current_dir`, with the temp folder set to `tmp`.
pub fn run_with(current_dir: &Path, options: &[&str], program: &Path, tmp: &Path) -> Output {
    Command::new(retax())
        .arg("run")
        .args(options)
        .arg(program)
        .current_dir(current_dir)
        .env("TMP", tmp)
        .env("TEMP", tmp)
        .output()
        .expect("run retax")
}

/// The number of entries in `folder`.
pub fn entries(folder: &Path) -> usize {
    fs::read_dir(folder).expect("read the folder").count()
}

/// A hand-made DLL with `exports`, the imports `imports`, and no start routine.
pub fn dll_spec(exports: Vec<ExportSpec>, imports: Vec<(String, Vec<ImportSpec>)>) -> LibrarySpec {
    LibrarySpec {
        exports,
        imports,
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    }
}

/// An export that returns `result`, by `name` if it has one, and always by `ordinal`.
pub fn export(name: Option<&str>, ordinal: u16, result: u32) -> ExportSpec {
    ExportSpec::Returns {
        name: name.map(str::to_string),
        ordinal,
        value: result,
    }
}

/// The imports `names`, by name, from `from`.
pub fn names(from: &str, names: &[&str]) -> (String, Vec<ImportSpec>) {
    let imports = names
        .iter()
        .map(|name| ImportSpec::Name((*name).to_string()))
        .collect();
    (from.to_string(), imports)
}

/// An empty `title` folder inside `root`, for a program and the DLLs beside it.
pub fn title_folder(root: &Path) -> PathBuf {
    let title = root.join("title");
    fs::create_dir_all(&title).expect("create the title folder");
    title
}

/// Runs `retax run` on `program` in `title`, then checks that the run left nothing in `tmp` and did not change `title`.
pub fn run_title(root: &Path, title: &Path, program: &str, tmp: &Path) -> Output {
    run_title_with(root, title, &[], program, tmp)
}

/// `run_title`, with `options` given before the program.
pub fn run_title_with(
    root: &Path,
    title: &Path,
    options: &[&str],
    program: &str,
    tmp: &Path,
) -> Output {
    let before = file_bytes(title);
    let output = run_with(root, options, &title.join(program), tmp);
    assert_eq!(entries(tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(title), before, "the program's folder changed");
    output
}

/// Checks that the run printed exactly `lines` and then `last` as its errors, exited with 1 and printed nothing on stdout.
/// Each line is printed with `error: ` in front, as `retax run` prints it.
pub fn assert_errors_then(output: &Output, lines: &[&str], last: &str) {
    let expected: Vec<String> = lines
        .iter()
        .copied()
        .chain(Some(last))
        .map(|line| format!("error: {line}"))
        .collect();
    assert_eq!(stderr(output), expected.join("\n") + "\n");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(output.status.code(), Some(1));
}

/// Checks that the run printed exactly `lines` as its errors, then said that the program was not started, exited with 1
/// and printed nothing else. So no start routine that prints a line ran.
pub fn assert_not_started(output: &Output, lines: &[&str]) {
    assert_errors_then(output, lines, "program was not started");
}
