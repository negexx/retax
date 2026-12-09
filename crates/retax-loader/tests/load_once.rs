//! Loads a hand-made test program successfully, and runs it. A process can hold one loaded program, and a load that
//! succeeds claims the process, so this file has one test, and it is the only test in its process that loads a program
//! successfully. Its failed loads come first, each after it has taken the process, which shows that a failed load gives
//! the process back. The refusal tests are in `load.rs`, which has a process of its own.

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

use common::program::{program, program_with_thread_routine, put, put_directory, runtime_function};
use retax_loader::{LoadError, Loaded, StandIn, Symbol, load};

/// What the stand-in `Answer` returns. The program's entry point returns this, through the import.
const ANSWER: u32 = 0x1234_5678;

/// How many times the stand-in `Answer` has been called. Only the program's code calls it, and only when the program
/// runs, so the count shows whether any of the program ran.
static ANSWER_CALLS: AtomicU32 = AtomicU32::new(0);

/// The stand-in for `standin.dll` `Answer`. It counts each call.
extern "system" fn answer() -> u32 {
    ANSWER_CALLS.fetch_add(1, Ordering::SeqCst);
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

/// Loads `bytes` with `stand_ins`. The helper folder is this test target's temp folder.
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
fn a_program_runs_only_when_run_is_called_and_returns_what_its_entry_point_returns() {
    let stand_ins = [answer_stand_in()];

    // Each program below fails at a different step, after the load has taken the process. The load after them must
    // still succeed, which shows that a failed load gives the process back.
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
        ANSWER_CALLS.load(Ordering::SeqCst),
        0,
        "a successful load runs no program code"
    );
    // SAFETY: the program is the hand-made test program. Its thread routine and its entry point both reach `answer`,
    // which only counts a call and returns, so the program meets the contract of `forward_thread_events`. The test
    // process is expendable.
    let result = unsafe { loaded.run() };
    assert_eq!(
        result,
        Ok(ANSWER),
        "the entry point returns the stand-in's value"
    );
    assert_eq!(
        ANSWER_CALLS.load(Ordering::SeqCst),
        1,
        "running the program calls the stand-in once"
    );

    assert_eq!(
        load_bytes(&program(), &stand_ins).expect_err("a second program is refused"),
        refused("a program has already been loaded in this process")
    );
    // A second program with per-thread data would write a helper DLL. Its refusal comes first, so the folder stays empty.
    let folder = fresh_folder("second-load");
    let _cleanup = RemoveFolder(folder.clone());
    assert_eq!(
        load(
            &program_with_thread_routine(0x1_4000_1010),
            &stand_ins,
            &folder
        )
        .expect_err("a second program with per-thread data is refused"),
        refused("a program has already been loaded in this process")
    );
    assert_eq!(
        fs::read_dir(&folder)
            .expect("the test folder can be listed")
            .count(),
        0,
        "a refused second load writes no helper DLL"
    );
}
