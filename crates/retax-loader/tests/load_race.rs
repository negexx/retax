//! Two threads load the same valid program at the same time. Exactly one load succeeds, and the other is refused before it
//! writes a helper DLL, which shows that the process is taken before any work is done. This file has one test, because a
//! process holds one program.

#![allow(
    clippy::expect_used,
    reason = "the test and its helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::thread;

use common::program::program_with_thread_routine;
use retax_loader::{LoadError, StandIn, Symbol, load};

/// The stand-in for `standin.dll Answer`. Neither load runs the program, so it is never called.
extern "system" fn answer() -> u32 {
    0
}

/// The stand-in that answers the program's one import.
fn answer_stand_in() -> StandIn {
    StandIn {
        library: "standin.dll",
        symbol: Symbol::Name("Answer"),
        address: answer as *const () as usize,
    }
}

/// A new, empty folder for one of the two loads, under this test target's temp folder.
fn fresh_folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("race-{name}"));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the test folder can be created");
    folder
}

/// The number of entries in `folder`.
fn entries_in(folder: &Path) -> usize {
    fs::read_dir(folder)
        .expect("the test folder can be listed")
        .count()
}

#[test]
fn two_loads_that_start_together_let_exactly_one_succeed_and_the_other_writes_no_helper() {
    // Each load has its own folder for a helper DLL, so a helper written by the refused load would show up there.
    let program = program_with_thread_routine(0x1_4000_1010);
    let barrier = Arc::new(Barrier::new(2));
    let handles: Vec<_> = ["first", "second"]
        .into_iter()
        .map(|name| {
            let program = program.clone();
            let barrier = Arc::clone(&barrier);
            let folder = fresh_folder(name);
            thread::spawn(move || {
                barrier.wait();
                let result = load(&program, &[answer_stand_in()], &folder).map(|_| ());
                (result, folder)
            })
        })
        .collect();
    let outcomes: Vec<(Result<(), LoadError>, PathBuf)> = handles
        .into_iter()
        .map(|handle| handle.join().expect("the load thread does not panic"))
        .collect();

    let successes = outcomes.iter().filter(|(result, _)| result.is_ok()).count();
    assert_eq!(successes, 1, "exactly one of the two loads succeeds");
    for (result, folder) in &outcomes {
        match result {
            Ok(()) => assert_eq!(
                entries_in(folder),
                1,
                "the load that succeeds writes its helper DLL"
            ),
            Err(error) => {
                assert_eq!(
                    error,
                    &LoadError::Refused(
                        "a program has already been loaded in this process".to_string()
                    ),
                    "the other load is refused"
                );
                assert_eq!(
                    entries_in(folder),
                    0,
                    "the refused load writes no helper DLL"
                );
            }
        }
    }
}
