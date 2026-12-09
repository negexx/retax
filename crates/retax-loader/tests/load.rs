//! Refuses hand-made test programs, which `common::program` builds from the bytes that the plan describes. Every test
//! here is refused, so none keeps the process. A load takes the process while it works, so the tests take turns on
//! `SERIAL`, and no load meets another test's claim. The one successful load is in `load_once.rs`, which has a process
//! of its own, because a process can hold one loaded program.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, TlsSpec, library, offsets};
use common::program::{program, program_with_thread_routine, put, put_directory, runtime_function};
use retax_loader::{LoadError, Loaded, StandIn, Symbol, load, load_with_libraries};

/// What the stand-in `Answer` returns. The program's entry point returns this, through the import.
const ANSWER: u32 = 0x1234_5678;

/// How many times a stand-in has been called. Every load in this file is refused, so nothing runs and it stays 0.
static STAND_IN_CALLS: AtomicU32 = AtomicU32::new(0);

/// The stand-in for `standin.dll` `Answer`.
extern "system" fn answer() -> u32 {
    STAND_IN_CALLS.fetch_add(1, Ordering::SeqCst);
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

/// Loads `bytes` with `stand_ins`. The helper folder is this test target's temp folder. The program has no per-thread
/// data, so no helper DLL is written into it.
fn load_bytes(bytes: &[u8], stand_ins: &[StandIn]) -> Result<Loaded, LoadError> {
    load(bytes, stand_ins, Path::new(env!("CARGO_TARGET_TMPDIR")))
}

/// The refusal with `reason` as its text.
fn refused(reason: &str) -> LoadError {
    LoadError::Refused(reason.to_string())
}

/// Held by each test while it loads. A load takes the process while it works, so two tests that load at once would refuse
/// each other.
static SERIAL: Mutex<()> = Mutex::new(());

/// Takes `SERIAL` for a test that loads a program.
fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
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
fn a_program_without_relocation_information_is_refused() {
    let _serial = serial();
    let mut bytes = program();
    put_directory(&mut bytes, 5, 0, 0);
    assert_eq!(
        load_bytes(&bytes, &[answer_stand_in()]).expect_err("no relocations is refused"),
        refused("the program has no relocation information")
    );
}

#[test]
fn a_program_with_a_missing_import_is_not_started() {
    let _serial = serial();
    assert_eq!(
        load_bytes(&program(), &[]).expect_err("a missing import is refused"),
        LoadError::MissingImports(vec!["standin.dll Answer".to_string()])
    );
}

#[test]
fn an_exception_table_past_the_image_is_refused() {
    let _serial = serial();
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
fn an_exception_table_in_memory_with_no_access_is_refused() {
    let _serial = serial();
    // `.rdata` has no characteristics, so its pages get no access, and the table at RVA 0x2094 lies in them. Its entry
    // is past the image, so the load would be refused for that too if the check did not refuse it first.
    let mut bytes = program();
    put(&mut bytes, 0x194, &0u32.to_le_bytes());
    put_directory(&mut bytes, 3, 0x2094, 12);
    put(&mut bytes, 0x494, &runtime_function(0x1000, 0x3001, 0x2FF0));
    assert_eq!(
        load_bytes(&bytes, &[answer_stand_in()])
            .expect_err("a table in memory with no access is refused"),
        refused("the exception table is in memory that cannot be read")
    );
}

#[test]
fn an_exception_table_in_execute_only_memory_is_refused() {
    let _serial = serial();
    // `.rdata` is executable and not readable, which gives PAGE_EXECUTE, and the table at RVA 0x2094 lies in it.
    let mut bytes = program();
    put(&mut bytes, 0x194, &0x2000_0000u32.to_le_bytes());
    put_directory(&mut bytes, 3, 0x2094, 12);
    put(&mut bytes, 0x494, &runtime_function(0x1000, 0x3001, 0x2FF0));
    assert_eq!(
        load_bytes(&bytes, &[answer_stand_in()])
            .expect_err("a table in execute-only memory is refused"),
        refused("the exception table is in memory that cannot be read")
    );
}

#[test]
fn an_exception_table_in_read_only_memory_passes_the_check() {
    let _serial = serial();
    // `.rdata` is read-only, so the table passes the check, and the load goes on to the imports. With no stand-ins, the
    // import is missing, which is the refusal that shows the check passed.
    let mut bytes = program();
    put_directory(&mut bytes, 3, 0x2094, 12);
    put(&mut bytes, 0x494, &runtime_function(0x1000, 0x3001, 0x2FF0));
    assert_eq!(
        load_bytes(&bytes, &[]).expect_err("the missing import is refused"),
        LoadError::MissingImports(vec!["standin.dll Answer".to_string()])
    );
}

#[test]
fn an_unwind_info_in_execute_only_memory_is_refused() {
    let _serial = serial();
    // `.text` is executable and not readable, which gives PAGE_EXECUTE. The table at RVA 0x2094 is in read-only memory, so
    // it passes its own check, and its one entry's unwind info is at RVA 0x1018, in `.text`.
    let mut bytes = program();
    put(&mut bytes, 0x16C, &0x2000_0020u32.to_le_bytes());
    put_directory(&mut bytes, 3, 0x2094, 12);
    put(&mut bytes, 0x494, &runtime_function(0x1000, 0x1010, 0x1018));
    for attempt in ["first", "second"] {
        assert_eq!(
            load_bytes(&bytes, &[answer_stand_in()])
                .expect_err("an unwind info in execute-only memory is refused"),
            refused("an unwind info is in memory that cannot be read"),
            "the {attempt} load"
        );
    }
    assert_eq!(
        STAND_IN_CALLS.load(Ordering::SeqCst),
        0,
        "nothing ran, so no stand-in was called"
    );
}

#[test]
fn an_entry_point_outside_executable_memory_is_refused() {
    let _serial = serial();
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
    let _serial = serial();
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
    let _serial = serial();
    // Its one callback, at RVA 0x2010, is read-only data.
    let bytes = program_with_thread_routine(0x1_4000_2010);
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

#[test]
fn a_per_thread_index_that_overlaps_an_import_slot_is_refused_before_any_helper_is_written() {
    let _serial = serial();
    // The program's one import slot is 8 bytes at RVA 0x2000. An index at 0x2000 has the slot's own RVA, and one at
    // 0x2004 lies inside the slot.
    for (index_va, case) in [(0x1_4000_2000u64, "equal"), (0x1_4000_2004, "inside")] {
        let mut bytes = program_with_thread_routine(0x1_4000_1010);
        // The TLS directory's AddressOfIndex is at file offset 0x1B0.
        put(&mut bytes, 0x1B0, &index_va.to_le_bytes());
        let folder = fresh_folder(&format!("index-{case}"));
        let _cleanup = RemoveFolder(folder.clone());
        assert_eq!(
            load(&bytes, &[answer_stand_in()], &folder)
                .expect_err("an index over an import slot is refused"),
            refused("the per-thread index overlaps an import slot"),
            "an index {case} the slot"
        );
        assert_eq!(
            fs::read_dir(&folder)
                .expect("the test folder can be listed")
                .count(),
            0,
            "no helper DLL is written for an index over a slot"
        );
    }
}

#[test]
fn a_helper_dll_is_unloaded_when_a_later_step_refuses_the_load() {
    let _serial = serial();
    // The one callback is at RVA 0x1010, in executable memory, so the program has per-thread data and its helper DLL is
    // written and loaded. Its exception table is past the image, which is refused after the helper DLL is loaded.
    let mut bytes = program_with_thread_routine(0x1_4000_1010);
    put_directory(&mut bytes, 3, 0x2094, 12);
    put(&mut bytes, 0x494, &runtime_function(0x1000, 0x3001, 0x2FF0));
    let folder = fresh_folder("released");
    let _cleanup = RemoveFolder(folder.clone());
    assert_eq!(
        load(&bytes, &[answer_stand_in()], &folder)
            .expect_err("an exception table past the image is refused"),
        LoadError::OutOfBounds("exception table")
    );
    // Windows cannot delete a DLL while it is mapped, so the file can be deleted only once the refused load has unloaded it.
    let helpers: Vec<PathBuf> = fs::read_dir(&folder)
        .expect("the test folder can be listed")
        .map(|entry| entry.expect("the folder entry can be read").path())
        .collect();
    assert_eq!(
        helpers.len(),
        1,
        "the helper DLL was written before the refusal"
    );
    for helper in &helpers {
        fs::remove_file(helper)
            .expect("the refused load unloaded the helper DLL, so it can be deleted");
    }
}

// The tests below load programs with DLLs beside them. Each is refused, and each is loaded twice, so the second load shows
// that the first gave the process back.

/// The stand-in for `standin.dll` `F`, which the programs below import first. Their other imports are `F` of a DLL.
fn f_stand_in() -> StandIn {
    StandIn {
        library: "standin.dll",
        symbol: Symbol::Name("F"),
        address: answer as *const () as usize,
    }
}

/// A DLL that exports `F` and imports `F` from each of `imports`, with no entry point.
fn spec_importing(imports: &[&str]) -> LibrarySpec {
    LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("F".to_string()),
            ordinal: 1,
            value: 1,
        }],
        imports: imports
            .iter()
            .map(|name| ((*name).to_string(), vec![ImportSpec::Name("F".to_string())]))
            .collect(),
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    }
}

/// The program that imports `F` from each of `imports`, the first of which must be `standin.dll`: the same file as the DLL,
/// with the DLL flag cleared, and an entry point that jumps to the first import.
fn program_importing(imports: &[&str]) -> Vec<u8> {
    let spec = LibrarySpec {
        entry: EntrySpec::JumpsToImport(0),
        ..spec_importing(imports)
    };
    let mut bytes = library(&spec);
    put(
        &mut bytes,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    bytes
}

/// A DLL with per-thread data, one thread routine and an exception table, which all pass the loader's checks.
fn full_spec() -> LibrarySpec {
    LibrarySpec {
        tls: Some(TlsSpec {
            template: vec![1, 2, 3, 4, 5, 6, 7, 8],
            callbacks: vec![EntrySpec::ReturnsZero],
        }),
        exceptions: true,
        ..spec_importing(&[])
    }
}

/// The DLL of `full_spec` after `patch` has changed its bytes. `patch` gets the bytes, the offsets of the fields that tests
/// patch, the DLL's preferred base and its `SizeOfImage`.
fn patched_full(
    patch: impl FnOnce(&mut [u8], &common::library::LibraryOffsets, u64, u32),
) -> Vec<u8> {
    let spec = full_spec();
    let mut bytes = library(&spec);
    let parsed = retax_pe::parse(&bytes).expect("the DLL parses");
    patch(
        &mut bytes,
        &offsets(&spec),
        parsed.image_base,
        parsed.size_of_image,
    );
    bytes
}

/// The virtual address that is `past` bytes beyond the end of an image at `base` of `size` bytes.
fn beyond(base: u64, size: u32, past: u64) -> u64 {
    base + u64::from(size) + past
}

/// The error for a problem in the DLL `name`.
fn in_module(name: &str, error: LoadError) -> LoadError {
    LoadError::InModule {
        module: name.to_string(),
        error: Box::new(error),
    }
}

/// Loads `program` with the DLLs `files`, found by name ignoring case.
fn load_files(
    program: &[u8],
    files: &[(&str, Vec<u8>)],
    folder: &Path,
) -> Result<Loaded, LoadError> {
    load_with_libraries(
        program,
        &[f_stand_in()],
        &mut |name| {
            Ok(files
                .iter()
                .find(|(file, _)| file.eq_ignore_ascii_case(name))
                .map(|(_, bytes)| bytes.clone()))
        },
        folder,
    )
}

/// Loads twice, and expects `expected` both times: the second refusal is not "already loaded", so the first load gave the
/// process back. Then checks that no stand-in was called, so the program did not run. The counter is the program's stand-in,
/// so it does not show whether code of a DLL ran.
fn assert_refused(program: &[u8], files: &[(&str, Vec<u8>)], folder: &Path, expected: &LoadError) {
    for attempt in ["first", "second"] {
        let error = load_files(program, files, folder).expect_err("the load is refused");
        assert_eq!(&error, expected, "the {attempt} load");
    }
    assert_eq!(
        STAND_IN_CALLS.load(Ordering::SeqCst),
        0,
        "the program did not run, so no stand-in was called"
    );
}

/// `assert_refused` for a program that imports `standin.dll` and the DLL `a.dll`, with `a.dll` being `dll`.
fn assert_dll_refused(dll: Vec<u8>, expected: &LoadError) {
    let folder = fresh_folder("dll-refused");
    let _cleanup = RemoveFolder(folder.clone());
    assert_refused(
        &program_importing(&["standin.dll", "a.dll"]),
        &[("a.dll", dll)],
        &folder,
        expected,
    );
}

#[test]
fn a_dll_entry_point_outside_executable_memory_is_refused_with_its_name() {
    let _serial = serial();
    // RVA 0x100 is in the headers, which are read-only.
    let spec = LibrarySpec {
        entry: EntrySpec::ReturnsZero,
        ..spec_importing(&[])
    };
    let mut dll = library(&spec);
    put(
        &mut dll,
        offsets(&spec).entry_point,
        &0x100u32.to_le_bytes(),
    );
    assert_dll_refused(
        dll,
        &in_module(
            "a.dll",
            refused("the entry point at 0x100 is not in executable memory"),
        ),
    );
}

#[test]
fn a_dll_entry_point_past_its_image_is_refused_with_its_name() {
    let _serial = serial();
    let spec = LibrarySpec {
        entry: EntrySpec::ReturnsZero,
        ..spec_importing(&[])
    };
    let mut dll = library(&spec);
    let size = retax_pe::parse(&dll).expect("the DLL parses").size_of_image;
    put(
        &mut dll,
        offsets(&spec).entry_point,
        &(size + 0x1000).to_le_bytes(),
    );
    assert_dll_refused(
        dll,
        &in_module("a.dll", LoadError::OutOfBounds("entry point")),
    );
}

#[test]
fn a_dll_thread_routine_outside_its_image_is_refused_with_its_name() {
    let _serial = serial();
    let dll = patched_full(|bytes, offsets, base, size| {
        let at = offsets
            .tls
            .and_then(|tls| tls.first_callback)
            .expect("the DLL has a thread routine");
        put(bytes, at, &beyond(base, size, 0x1000).to_le_bytes());
    });
    assert_dll_refused(
        dll,
        &in_module("a.dll", LoadError::OutOfBounds("thread routine")),
    );
}

#[test]
fn a_dll_thread_routine_in_the_headers_is_refused_with_its_name() {
    let _serial = serial();
    let dll = patched_full(|bytes, offsets, base, _size| {
        let at = offsets
            .tls
            .and_then(|tls| tls.first_callback)
            .expect("the DLL has a thread routine");
        put(bytes, at, &(base + 0x100).to_le_bytes());
    });
    assert_dll_refused(
        dll,
        &in_module(
            "a.dll",
            refused("the thread routine at 0x100 is not in executable memory"),
        ),
    );
}

#[test]
fn a_dll_per_thread_index_outside_its_image_is_refused_with_its_name() {
    let _serial = serial();
    let dll = patched_full(|bytes, offsets, base, size| {
        let at = offsets.tls.expect("the DLL has per-thread data").index;
        put(bytes, at, &beyond(base, size, 0x1000).to_le_bytes());
    });
    assert_dll_refused(
        dll,
        &in_module("a.dll", LoadError::OutOfBounds("per-thread index")),
    );
}

#[test]
fn a_dll_per_thread_template_outside_its_image_is_refused_with_its_name() {
    let _serial = serial();
    let dll = patched_full(|bytes, offsets, base, size| {
        let at = offsets.tls.expect("the DLL has per-thread data").end;
        put(bytes, at, &beyond(base, size, 0x1000).to_le_bytes());
    });
    assert_dll_refused(
        dll,
        &in_module("a.dll", LoadError::OutOfBounds("per-thread data")),
    );
}

#[test]
fn a_dll_exception_table_outside_its_image_is_refused_with_its_name() {
    let _serial = serial();
    let dll = patched_full(|bytes, offsets, _base, size| {
        let at = offsets
            .exception
            .expect("the DLL has an exception table")
            .end;
        put(bytes, at, &(size + 0x1000).to_le_bytes());
    });
    assert_dll_refused(
        dll,
        &in_module("a.dll", LoadError::OutOfBounds("exception table")),
    );
}

#[test]
fn a_dll_unwind_info_in_memory_that_cannot_be_read_is_refused_with_its_name() {
    let _serial = serial();
    // The image is a page larger than its sections need, and the unwind info is in that page. No section covers the page,
    // so the loader treats it as unreadable.
    let dll = patched_full(|bytes, offsets, _base, size| {
        put(bytes, offsets.size_of_image, &(size + 0x1000).to_le_bytes());
        let at = offsets
            .exception
            .expect("the DLL has an exception table")
            .unwind_info;
        put(bytes, at, &size.to_le_bytes());
    });
    assert_dll_refused(
        dll,
        &in_module(
            "a.dll",
            refused("an unwind info is in memory that cannot be read"),
        ),
    );
}

#[test]
fn a_dll_helper_is_unloaded_when_a_later_dll_is_refused() {
    let _serial = serial();
    // `a.dll` is good and has per-thread data, so its helper DLL is written and loaded. `b.dll` starts after it and has an
    // exception table outside its image, which is refused once every DLL has been laid out.
    let bad = patched_full(|bytes, offsets, _base, size| {
        let at = offsets
            .exception
            .expect("the DLL has an exception table")
            .end;
        put(bytes, at, &(size + 0x1000).to_le_bytes());
    });
    let files = [("a.dll", library(&full_spec())), ("b.dll", bad)];
    let folder = fresh_folder("helper-unloaded");
    let _cleanup = RemoveFolder(folder.clone());
    assert_refused(
        &program_importing(&["standin.dll", "a.dll", "b.dll"]),
        &files,
        &folder,
        &in_module("b.dll", LoadError::OutOfBounds("exception table")),
    );
    // Each of the two loads wrote and loaded a helper DLL for `a.dll` and one for `b.dll`. Windows cannot delete a DLL that is mapped, so each
    // file can be deleted only if the refused load unloaded its helper.
    let helpers: Vec<PathBuf> = fs::read_dir(&folder)
        .expect("the test folder can be listed")
        .map(|entry| entry.expect("the folder entry can be read").path())
        .collect();
    assert_eq!(helpers.len(), 4, "two helper DLLs for each load");
    for helper in &helpers {
        fs::remove_file(helper)
            .expect("the refused load unloaded the helper DLL, so it can be deleted");
    }
}

#[test]
fn two_dlls_that_fail_to_load_are_listed_together() {
    let _serial = serial();
    // `a.dll` is not a DLL, and `b.dll` has a relocation of type 3.
    let spec = spec_importing(&[]);
    let mut not_a_dll = library(&spec);
    put(
        &mut not_a_dll,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    let mut bad_relocation = library(&spec);
    let at = offsets(&spec).relocation_entry;
    let entry = u16::from_le_bytes([bad_relocation[at], bad_relocation[at + 1]]);
    put(
        &mut bad_relocation,
        at,
        &((3 << 12) | (entry & 0x0FFF)).to_le_bytes(),
    );
    let folder = fresh_folder("two-broken");
    let _cleanup = RemoveFolder(folder.clone());
    assert_refused(
        &program_importing(&["standin.dll", "a.dll", "b.dll"]),
        &[("a.dll", not_a_dll), ("b.dll", bad_relocation)],
        &folder,
        &LoadError::Several(vec![
            in_module("a.dll", refused("the file is not a DLL")),
            in_module("b.dll", refused("unsupported relocation type 3")),
        ]),
    );
}

#[test]
fn two_dlls_with_problems_in_their_images_are_listed_together_in_start_order() {
    let _serial = serial();
    // Both pass every check that needs only the headers. Their images are laid out first, and then each is refused.
    let routine = patched_full(|bytes, offsets, base, size| {
        let at = offsets
            .tls
            .and_then(|tls| tls.first_callback)
            .expect("the DLL has a thread routine");
        put(bytes, at, &beyond(base, size, 0x1000).to_le_bytes());
    });
    let table = patched_full(|bytes, offsets, _base, size| {
        let at = offsets
            .exception
            .expect("the DLL has an exception table")
            .end;
        put(bytes, at, &(size + 0x1000).to_le_bytes());
    });
    let folder = fresh_folder("two-in-image");
    let _cleanup = RemoveFolder(folder.clone());
    assert_refused(
        &program_importing(&["standin.dll", "a.dll", "b.dll"]),
        &[("a.dll", routine), ("b.dll", table)],
        &folder,
        &LoadError::Several(vec![
            in_module("a.dll", LoadError::OutOfBounds("thread routine")),
            in_module("b.dll", LoadError::OutOfBounds("exception table")),
        ]),
    );
}

#[test]
fn problems_are_listed_finding_first_then_checks_then_missing_imports_in_start_order() {
    let _serial = serial();
    // `a.dll` is not a DLL (found while looking), `c.dll` has an entry point outside executable memory (checked), `b.dll`
    // imports a function that nothing has, and so does the program, which comes last.
    let spec = spec_importing(&[]);
    let mut not_a_dll = library(&spec);
    put(
        &mut not_a_dll,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    let with_entry = LibrarySpec {
        entry: EntrySpec::ReturnsZero,
        ..spec_importing(&[])
    };
    let mut bad_entry = library(&with_entry);
    put(
        &mut bad_entry,
        offsets(&with_entry).entry_point,
        &0x100u32.to_le_bytes(),
    );
    let folder = fresh_folder("problem-order");
    let _cleanup = RemoveFolder(folder.clone());
    assert_refused(
        &program_importing(&["standin.dll", "a.dll", "b.dll", "c.dll", "nowhere.dll"]),
        &[
            ("a.dll", not_a_dll),
            ("b.dll", library(&spec_importing(&["gone.dll"]))),
            ("c.dll", bad_entry),
        ],
        &folder,
        &LoadError::Several(vec![
            in_module("a.dll", refused("the file is not a DLL")),
            in_module(
                "c.dll",
                refused("the entry point at 0x100 is not in executable memory"),
            ),
            in_module(
                "b.dll",
                LoadError::MissingImports(vec!["gone.dll F".to_string()]),
            ),
            LoadError::MissingImports(vec!["nowhere.dll F".to_string()]),
        ]),
    );
}

#[test]
fn images_that_together_are_over_4_gib_are_refused_with_that_message() {
    let _serial = serial();
    // Five DLLs of 1 GiB each, which is the most that one image may be. Their files are small, so only their headers say how
    // large they are, and a load that reserved them would ask Windows for 5 GiB.
    let spec = spec_importing(&[]);
    let mut big = library(&spec);
    put(
        &mut big,
        offsets(&spec).size_of_image,
        &0x4000_0000u32.to_le_bytes(),
    );
    let names = ["d1.dll", "d2.dll", "d3.dll", "d4.dll", "d5.dll"];
    let mut imports = vec!["standin.dll"];
    imports.extend(names);
    let files: Vec<(&str, Vec<u8>)> = names.iter().map(|name| (*name, big.clone())).collect();
    let folder = fresh_folder("images-total");
    let _cleanup = RemoveFolder(folder.clone());
    assert_refused(
        &program_importing(&imports),
        &files,
        &folder,
        &refused("the images of the program and its DLLs together are over 4 GiB"),
    );
}
