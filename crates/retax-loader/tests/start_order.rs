//! Runs a program with two DLLs and records every call that the loader makes to their start routines and thread routines.
//! The program imports `b.dll`, which imports `a.dll`, so the DLLs start in the order `a`, `b`, and are found in the order
//! `b`, `a`, which is the order of a thread attach. `a.dll` has one thread routine and a start routine, `b.dll` a start
//! routine, and the program a thread routine and its entry point. Each is a stub that jumps into a stand-in, which gets
//! the stub's arguments unchanged. A process holds one loaded program, so this file has one test.

#![allow(
    clippy::expect_used,
    reason = "the helpers and stand-ins are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};
use std::{slice, thread};

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, TlsSpec, library, offsets};
use common::program::put;
use retax_loader::{StandIn, Symbol, load_with_libraries, run_stop_routines};
use windows_sys::Win32::System::SystemServices::{
    DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH, DLL_THREAD_ATTACH, DLL_THREAD_DETACH,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// What the program's entry point returns, through its stand-in.
const PROGRAM_RESULT: u32 = 0x600D;

/// The reason that the record of the program's entry point has, which gets no arguments from the loader.
const NO_REASON: u32 = u32::MAX;

/// The size of the block that a DLL's start routine gets as its reserved argument: an x64 `CONTEXT`.
const BLOCK_SIZE: usize = 1232;

/// One call: who was called, the reason, the module handle, the reserved argument and the thread.
type Record = (&'static str, u32, usize, usize, u32);

static LOG: Mutex<Vec<Record>> = Mutex::new(Vec::new());

/// Set by `a`'s start routine at the process attach if its reserved argument pointed at zeroed bytes.
static BLOCK_WAS_ZERO: AtomicBool = AtomicBool::new(false);

/// The thread that `b`'s start routine starts at the process attach, before thread events are open.
static EARLY_WORKER: AtomicU32 = AtomicU32::new(0);

/// The thread that the program's entry point starts.
static LATE_WORKER: AtomicU32 = AtomicU32::new(0);

fn note(who: &'static str, module: *mut c_void, reason: u32, reserved: *mut c_void) {
    let record = (
        who,
        reason,
        module.expose_provenance(),
        reserved.expose_provenance(),
        current_thread(),
    );
    LOG.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(record);
}

extern "system" fn a_tls(module: *mut c_void, reason: u32, reserved: *mut c_void) {
    note("a tls", module, reason, reserved);
}

extern "system" fn a_entry(module: *mut c_void, reason: u32, reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH && !reserved.is_null() {
        // SAFETY: at the process attach of a DLL the reserved argument is the address of a block of `BLOCK_SIZE` bytes
        // that retax keeps for the rest of the process, and nothing has written to it. The test is about that block.
        let block = unsafe { slice::from_raw_parts(reserved.cast::<u8>(), BLOCK_SIZE) };
        BLOCK_WAS_ZERO.store(block.iter().all(|&byte| byte == 0), Ordering::Release);
    }
    note("a entry", module, reason, reserved);
    1
}

extern "system" fn b_entry(module: *mut c_void, reason: u32, reserved: *mut c_void) -> i32 {
    note("b entry", module, reason, reserved);
    if reason == DLL_PROCESS_ATTACH {
        // `a` has started by now, so this thread would reach `a`'s routines if thread events were open.
        EARLY_WORKER.store(start_worker(), Ordering::Release);
    }
    1
}

extern "system" fn program_tls(module: *mut c_void, reason: u32, reserved: *mut c_void) {
    note("program tls", module, reason, reserved);
}

extern "system" fn program_entry() -> u32 {
    note(
        "program",
        std::ptr::null_mut(),
        NO_REASON,
        std::ptr::null_mut(),
    );
    LATE_WORKER.store(start_worker(), Ordering::Release);
    PROGRAM_RESULT
}

/// Starts a thread, waits for it to exit, and gives its id.
fn start_worker() -> u32 {
    thread::spawn(current_thread)
        .join()
        .expect("the worker does not panic")
}

fn current_thread() -> u32 {
    // SAFETY: GetCurrentThreadId takes no arguments and only reads the calling thread's id.
    unsafe { GetCurrentThreadId() }
}

fn stand_in(name: &'static str, address: *const ()) -> StandIn {
    StandIn {
        library: "standin.dll",
        symbol: Symbol::Name(name),
        address: address as usize,
    }
}

/// A DLL that exports `F`, with `imports` as its libraries and the names that it takes from each.
fn spec(imports: &[(&str, &[&str])], entry: usize, callback: Option<usize>) -> LibrarySpec {
    LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("F".to_string()),
            ordinal: 1,
            value: 1,
        }],
        imports: imports
            .iter()
            .map(|(library, names)| {
                let names = names
                    .iter()
                    .map(|name| ImportSpec::Name((*name).to_string()))
                    .collect();
                ((*library).to_string(), names)
            })
            .collect(),
        entry: EntrySpec::JumpsToImport(entry),
        tls: callback.map(|import| TlsSpec {
            template: vec![1; 8],
            callbacks: vec![EntrySpec::JumpsToImport(import)],
        }),
        exceptions: false,
    }
}

/// The program: the same file as a DLL, with the DLL flag cleared.
fn program() -> Vec<u8> {
    let spec = spec(
        &[
            ("standin.dll", &["Program", "ProgramTls"]),
            ("b.dll", &["F"]),
        ],
        0,
        Some(1),
    );
    let mut bytes = library(&spec);
    put(
        &mut bytes,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    bytes
}

/// An empty folder for the helper DLLs, under this test target's temp folder. A helper's file name holds the process id,
/// which Windows gives out again, so a shared folder could still hold the file of an earlier run.
fn fresh_folder() -> PathBuf {
    let folder =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("start-order-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the test folder can be created");
    folder
}

#[test]
fn the_dlls_start_before_the_program_and_stop_after_it_in_reverse_order() {
    let a = library(&spec(&[("standin.dll", &["ATls", "AEntry"])], 1, Some(0)));
    let b = library(&spec(
        &[("standin.dll", &["BEntry"]), ("a.dll", &["F"])],
        0,
        None,
    ));
    let stand_ins = [
        stand_in("ATls", a_tls as *const ()),
        stand_in("AEntry", a_entry as *const ()),
        stand_in("BEntry", b_entry as *const ()),
        stand_in("Program", program_entry as *const ()),
        stand_in("ProgramTls", program_tls as *const ()),
    ];
    let loaded = load_with_libraries(
        &program(),
        &stand_ins,
        &mut |name| {
            Ok(match name {
                "a.dll" => Some(a.clone()),
                "b.dll" => Some(b.clone()),
                _ => None,
            })
        },
        &fresh_folder(),
    )
    .expect("the program and its DLLs load");
    let bases = loaded.module_bases();
    let base_of = |name: &str| {
        bases
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, base)| *base)
            .expect("the module is loaded")
    };
    let (a_base, b_base, program_base) = (base_of("a.dll"), base_of("b.dll"), base_of(""));

    // SAFETY: the program and its DLLs are hand-made stubs that jump into the stand-ins above, which only record their
    // arguments and start threads from calls that are not made under the loader lock. The test process is expendable.
    let result = unsafe { loaded.run() };
    assert_eq!(result, Ok(PROGRAM_RESULT));

    let test = current_thread();
    let early = EARLY_WORKER.load(Ordering::Acquire);
    let late = LATE_WORKER.load(Ordering::Acquire);
    // Only the threads of this test are compared: Windows may start threads of its own.
    let log: Vec<Record> = LOG
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|record| [test, early, late].contains(&record.4))
        .copied()
        .collect();
    let block = log
        .iter()
        .find(|record| record.0 == "a entry")
        .map(|record| record.3)
        .expect("a's start routine was called");
    assert_ne!(block, 0, "a DLL's start routine gets a reserved argument");
    assert_eq!(block % 16, 0, "the block is aligned as a CONTEXT is");
    assert!(
        BLOCK_WAS_ZERO.load(Ordering::Acquire),
        "the block is zeroed"
    );

    let a = a_base;
    let b = b_base;
    let p = program_base;
    let mut expected = vec![
        ("a tls", DLL_PROCESS_ATTACH, a, 0, test),
        ("a entry", DLL_PROCESS_ATTACH, a, block, test),
        ("b entry", DLL_PROCESS_ATTACH, b, block, test),
        ("program tls", DLL_PROCESS_ATTACH, p, 0, test),
        ("program", NO_REASON, 0, 0, test),
    ];
    // A thread start reaches the DLLs in the order they were found, and a thread exit in reverse start order, which here
    // is the same list. The program is last in both. The thread that `b` started at its process attach is in neither.
    for reason in [DLL_THREAD_ATTACH, DLL_THREAD_DETACH] {
        expected.extend([
            ("b entry", reason, b, 0, late),
            ("a tls", reason, a, 0, late),
            ("a entry", reason, a, 0, late),
            ("program tls", reason, p, 0, late),
        ]);
    }
    expected.extend([
        ("b entry", DLL_PROCESS_DETACH, b, block, test),
        ("a tls", DLL_PROCESS_DETACH, a, 0, test),
        ("a entry", DLL_PROCESS_DETACH, a, block, test),
        ("program tls", DLL_PROCESS_DETACH, p, 0, test),
    ]);
    assert_eq!(log, expected);
    assert!(!run_stop_routines(), "the run has stopped the routines");
}
