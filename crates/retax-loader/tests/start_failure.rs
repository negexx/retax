//! Runs a program with three DLLs of which the last one to start reports failure. The program imports `c.dll`, which
//! imports `b.dll`, which imports `a.dll`. `a`, `b` and `c` have start routines that jump into stand-ins, and `c`'s
//! stand-in returns zero, which reports failure. `c` and the program each have a thread routine that jumps into a
//! stand-in. So the log shows whether the loader calls `c` again after the failure, or calls the program at all. A process
//! holds one loaded program, so this file has one test.

#![allow(
    clippy::expect_used,
    reason = "the helpers and stand-ins are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, TlsSpec, library, offsets};
use common::program::put;
use retax_loader::{LoadError, Loaded, StandIn, Symbol, load_with_libraries, run_stop_routines};
use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};

/// One call: who was called, the reason, the module handle and the reserved argument.
type Record = (&'static str, u32, usize, usize);

static LOG: Mutex<Vec<Record>> = Mutex::new(Vec::new());

/// How many times the program's code has been called.
static PROGRAM_CALLS: AtomicU32 = AtomicU32::new(0);

fn note(who: &'static str, module: *mut c_void, reason: u32, reserved: *mut c_void) {
    LOG.lock().unwrap_or_else(PoisonError::into_inner).push((
        who,
        reason,
        module.expose_provenance(),
        reserved.expose_provenance(),
    ));
}

fn log() -> Vec<Record> {
    LOG.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

extern "system" fn a_entry(module: *mut c_void, reason: u32, reserved: *mut c_void) -> i32 {
    note("a entry", module, reason, reserved);
    1
}

extern "system" fn b_entry(module: *mut c_void, reason: u32, reserved: *mut c_void) -> i32 {
    note("b entry", module, reason, reserved);
    1
}

extern "system" fn c_tls(module: *mut c_void, reason: u32, reserved: *mut c_void) {
    note("c tls", module, reason, reserved);
}

/// `c`'s start routine: it records the call and reports failure.
extern "system" fn c_entry(module: *mut c_void, reason: u32, reserved: *mut c_void) -> i32 {
    note("c entry", module, reason, reserved);
    0
}

extern "system" fn program_tls(module: *mut c_void, reason: u32, reserved: *mut c_void) {
    note("program tls", module, reason, reserved);
}

extern "system" fn program_entry() -> u32 {
    PROGRAM_CALLS.fetch_add(1, Ordering::SeqCst);
    0
}

fn stand_in(name: &'static str, address: *const ()) -> StandIn {
    StandIn {
        library: "standin.dll",
        symbol: Symbol::Name(name),
        address: address as usize,
    }
}

/// A DLL that exports `F`, with `imports` as its libraries and the names that it takes from each.
fn spec(imports: &[(&str, &[&str])], entry: EntrySpec) -> LibrarySpec {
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
        entry,
        tls: None,
        exceptions: false,
    }
}

/// Per-thread data with one thread routine, which jumps into the stand-in of the import with the flat index `import`.
fn thread_routine(import: usize) -> TlsSpec {
    TlsSpec {
        template: vec![1; 8],
        callbacks: vec![EntrySpec::JumpsToImport(import)],
    }
}

/// The program: the same file as a DLL, with the DLL flag cleared, and an entry point and a thread routine that jump into
/// stand-ins.
fn program() -> Vec<u8> {
    let spec = LibrarySpec {
        tls: Some(thread_routine(1)),
        ..spec(
            &[
                ("standin.dll", &["Program", "ProgramTls"]),
                ("c.dll", &["F"]),
            ],
            EntrySpec::JumpsToImport(0),
        )
    };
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
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("start-failure-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the test folder can be created");
    folder
}

fn load_all(program: &[u8], files: &[(&str, Vec<u8>)], folder: &Path) -> Result<Loaded, LoadError> {
    let stand_ins = [
        stand_in("AEntry", a_entry as *const ()),
        stand_in("BEntry", b_entry as *const ()),
        stand_in("CTls", c_tls as *const ()),
        stand_in("CEntry", c_entry as *const ()),
        stand_in("Program", program_entry as *const ()),
        stand_in("ProgramTls", program_tls as *const ()),
    ];
    load_with_libraries(
        program,
        &stand_ins,
        &mut |name| {
            Ok(files
                .iter()
                .find(|(file, _)| *file == name)
                .map(|(_, bytes)| bytes.clone()))
        },
        folder,
    )
}

#[test]
fn a_dll_that_reports_failure_stops_the_ones_started_before_it_and_the_program_never_runs() {
    let a = library(&spec(
        &[("standin.dll", &["AEntry"])],
        EntrySpec::JumpsToImport(0),
    ));
    let b = library(&spec(
        &[("standin.dll", &["BEntry"]), ("a.dll", &["F"])],
        EntrySpec::JumpsToImport(0),
    ));
    let c = library(&LibrarySpec {
        tls: Some(thread_routine(0)),
        ..spec(
            &[("standin.dll", &["CTls", "CEntry"]), ("b.dll", &["F"])],
            EntrySpec::JumpsToImport(1),
        )
    });
    let files = [("a.dll", a), ("b.dll", b), ("c.dll", c)];
    let program = program();
    let folder = fresh_folder();
    let loaded = load_all(&program, &files, &folder).expect("the program and its DLLs load");
    let bases = loaded.module_bases();
    let base_of = |name: &str| {
        bases
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, base)| *base)
            .expect("the module is loaded")
    };

    // SAFETY: the program and its DLLs are hand-made stubs that jump into the stand-ins above, which only record their
    // arguments. The test process is expendable.
    let result = unsafe { loaded.run() };
    assert_eq!(result, Err(LoadError::StartFailed("c.dll".to_string())));

    let (a, b, c) = (base_of("a.dll"), base_of("b.dll"), base_of("c.dll"));
    let calls = log();
    let block = calls.first().map_or(0, |record| record.3);
    assert_ne!(block, 0, "a DLL's start routine gets a reserved argument");
    assert_eq!(
        calls,
        [
            ("a entry", DLL_PROCESS_ATTACH, a, block),
            ("b entry", DLL_PROCESS_ATTACH, b, block),
            ("c tls", DLL_PROCESS_ATTACH, c, 0),
            ("c entry", DLL_PROCESS_ATTACH, c, block),
            ("b entry", DLL_PROCESS_DETACH, b, block),
            ("a entry", DLL_PROCESS_DETACH, a, block),
        ],
        "the DLLs that started stop in reverse order, `c` is not called again and the program's thread routine never"
    );
    assert_eq!(
        PROGRAM_CALLS.load(Ordering::SeqCst),
        0,
        "the program never runs"
    );

    // The failed run has stopped the routines, and the process stays taken.
    assert!(!run_stop_routines(), "the failed run has stopped them");
    assert_eq!(
        load_all(&program, &files, &folder).expect_err("a second load is refused"),
        LoadError::Refused("a program has already been loaded in this process".to_string())
    );
}
