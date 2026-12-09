//! Runs a program whose one thread routine is also its import stand-in, so each call that the loader makes to the
//! routine reaches `stand_in`. A thread that process attach starts gets no event, and a thread that the entry point
//! starts gets its events. This file holds one test, because a process holds one program and forwarding starts once per
//! process.

#![allow(
    clippy::expect_used,
    reason = "the test and the stand-in are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::thread;

use common::program::program_with_thread_routine;
use retax_loader::{StandIn, Symbol, load};
use windows_sys::Win32::System::SystemServices::{
    DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH, DLL_THREAD_ATTACH, DLL_THREAD_DETACH,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// What the stand-in returns. The entry point returns it through the import.
const ANSWER: u32 = 0x1234_5678;

/// The most events that `record` keeps. Later events are dropped.
const CAPACITY: usize = 16;

/// The reason of each event that `record` kept, in the order it kept them.
static REASONS: [AtomicU32; CAPACITY] = [const { AtomicU32::new(0) }; CAPACITY];

/// The thread of each event that `record` kept, in the same slot as its reason.
static THREADS: [AtomicU32; CAPACITY] = [const { AtomicU32::new(0) }; CAPACITY];

/// How many events `record` has kept. This can be more than `CAPACITY`.
static CURSOR: AtomicUsize = AtomicUsize::new(0);

/// The thread that calls `run`. Only a call on this thread can be the process-attach call or the entry point's call.
static TEST_THREAD: AtomicU32 = AtomicU32::new(0);

/// Set by the process-attach call on the test thread, and cleared by the next call on that thread. That next call is the
/// entry point's, which the loader makes with no arguments of its own.
static ENTRY_IS_NEXT: AtomicBool = AtomicBool::new(false);

/// The thread that the entry point starts.
static ENTRY_WORKER: AtomicU32 = AtomicU32::new(0);

/// The stand-in for `standin.dll Answer`. The program's one thread routine is a stub that jumps through this import with
/// the routine's arguments unchanged, so this sees each call that the loader makes to the routine. The entry point reaches
/// it through the same stub, with arguments that the entry point does not set. That call is not recorded.
///
/// On the test thread, process attach starts a worker, and the entry point starts another. A worker's start and its exit
/// are the thread events that the loader forwards.
extern "system" fn stand_in(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> u32 {
    let this = current_thread();
    let on_test_thread = this == TEST_THREAD.load(Ordering::Acquire);
    if on_test_thread && ENTRY_IS_NEXT.swap(false, Ordering::AcqRel) {
        ENTRY_WORKER.store(start_worker(), Ordering::Release);
        return ANSWER;
    }
    record(reason, this);
    if on_test_thread && reason == DLL_PROCESS_ATTACH {
        ENTRY_IS_NEXT.store(true, Ordering::Release);
        let _worker = start_worker();
    }
    ANSWER
}

/// Keeps one event: its reason and the thread that it came on. It only uses atomics, so it does not panic, allocate or
/// block.
fn record(reason: u32, thread: u32) {
    let slot = CURSOR.fetch_add(1, Ordering::AcqRel);
    if let (Some(stored_reason), Some(stored_thread)) = (REASONS.get(slot), THREADS.get(slot)) {
        stored_reason.store(reason, Ordering::Release);
        stored_thread.store(thread, Ordering::Release);
    }
}

/// The events that `record` kept, as `(reason, thread)` pairs, in the order they were kept.
fn events() -> Vec<(u32, u32)> {
    let count = CURSOR.load(Ordering::Acquire).min(CAPACITY);
    REASONS
        .iter()
        .zip(THREADS.iter())
        .take(count)
        .map(|(reason, thread)| {
            (
                reason.load(Ordering::Acquire),
                thread.load(Ordering::Acquire),
            )
        })
        .collect()
}

/// Starts a thread that returns its own id, and waits for it to exit. The thread's start and its exit are the two thread
/// events that the loader can forward.
fn start_worker() -> u32 {
    thread::spawn(current_thread)
        .join()
        .expect("the worker does not panic")
}

/// The id of the calling thread.
fn current_thread() -> u32 {
    // SAFETY: GetCurrentThreadId takes no arguments and only reads the calling thread's id.
    unsafe { GetCurrentThreadId() }
}

#[test]
fn a_thread_that_process_attach_starts_gets_no_event_and_one_that_the_entry_point_starts_does() {
    TEST_THREAD.store(current_thread(), Ordering::Release);
    let stand_ins = [StandIn {
        library: "standin.dll",
        symbol: Symbol::Name("Answer"),
        address: stand_in as *const () as usize,
    }];
    // An empty folder of this run's own. A helper's file name holds the process id, which Windows gives out again, so a
    // shared folder could still hold the file of an earlier run.
    let folder =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("run-events-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the test folder can be created");
    let loaded = load(
        &program_with_thread_routine(0x1_4000_1010),
        &stand_ins,
        &folder,
    )
    .expect("the program loads");
    // SAFETY: the program is the hand-made test program. Its thread routine and its entry point both reach `stand_in`,
    // which records each call with atomics and starts a worker thread only from the test thread, so the program meets the
    // contract of `forward_thread_events`. The test process is expendable.
    let result = unsafe { loaded.run() };
    assert_eq!(
        result,
        Ok(ANSWER),
        "the entry point returns the stand-in's value"
    );

    // In order: process attach on the test thread, the entry point's worker, then process detach on the test thread.
    // The worker that process attach started appears nowhere, because it started before thread events were open.
    let test = TEST_THREAD.load(Ordering::Acquire);
    let worker = ENTRY_WORKER.load(Ordering::Acquire);
    assert_eq!(
        events(),
        [
            (DLL_PROCESS_ATTACH, test),
            (DLL_THREAD_ATTACH, worker),
            (DLL_THREAD_DETACH, worker),
            (DLL_PROCESS_DETACH, test),
        ],
        "a thread that process attach starts gets no event, and the entry point's thread gets both"
    );
}
