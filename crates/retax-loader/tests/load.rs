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
use std::sync::{Mutex, MutexGuard, PoisonError};

use common::program::{program, program_with_thread_routine, put, put_directory, runtime_function};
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
