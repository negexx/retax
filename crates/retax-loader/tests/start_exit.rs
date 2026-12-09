//! A DLL's start routine ends the process. The DLLs that had started get their end call, the one that was starting does
//! not, and the program never runs. The program imports `b.dll`, which imports `a.dll`, and `b`'s start routine calls
//! `ExitProcess` at its process attach.
//!
//! The test runs this binary again as a child process (`--exact child`), because the process ends inside the run. The
//! stand-ins print one line for each call, and the test reads the lines.

#![allow(
    clippy::expect_used,
    reason = "the helpers below are not test functions, so clippy.toml's test allowances do not cover them; a failed setup should stop the test"
)]

mod common;

use std::env;
use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Write};
use std::mem::ManuallyDrop;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::process::{self, Command};
use std::ptr::with_exposed_provenance_mut;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, library, offsets};
use common::program::put;
use retax_loader::{StandIn, Symbol, load_with_libraries};
use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};

/// The variable that makes the `child` test do its work.
const CHILD_VAR: &str = "RETAX_START_EXIT_CHILD";

/// The exit code that `b`'s start routine ends the process with.
const EXIT_CODE: i32 = 42;

/// The raw handle of the child's standard output, or 0 until the child has stored it.
static STDOUT: AtomicUsize = AtomicUsize::new(0);

/// Writes `line` to the child's standard output. A write on a `File` is one `WriteFile` call, with no allocation and no
/// lock, which matters for the calls that come under the loader lock while the process ends. A failed write is ignored.
fn say(line: &[u8]) {
    let handle = STDOUT.load(Ordering::Acquire);
    if handle == 0 {
        return;
    }
    let raw = with_exposed_provenance_mut::<c_void>(handle);
    // SAFETY: `raw` is the handle of the child's standard output, which `std::io::stdout` named and which Windows keeps
    // open until the process has ended. `ManuallyDrop` stops the `File` from closing a handle that it does not own.
    let stdout = ManuallyDrop::new(unsafe { File::from_raw_handle(raw) });
    let _ = (&*stdout).write_all(line);
}

// Each line starts with a line break, so that it cannot join a line that the test harness has begun.

extern "system" fn a_entry(_module: *mut c_void, reason: u32, reserved: *mut c_void) -> i32 {
    match reason {
        DLL_PROCESS_ATTACH => say(b"\nstart_exit: a attach\n"),
        DLL_PROCESS_DETACH if reserved.is_null() => say(b"\nstart_exit: a detach, no reserved\n"),
        DLL_PROCESS_DETACH => say(b"\nstart_exit: a detach\n"),
        _ => {}
    }
    1
}

extern "system" fn b_entry(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    match reason {
        DLL_PROCESS_ATTACH => {
            say(b"\nstart_exit: b attach\n");
            process::exit(EXIT_CODE);
        }
        DLL_PROCESS_DETACH => say(b"\nstart_exit: b detach\n"),
        _ => {}
    }
    1
}

extern "system" fn program_entry() -> u32 {
    say(b"\nstart_exit: program\n");
    0
}

fn stand_in(name: &'static str, address: *const ()) -> StandIn {
    StandIn {
        library: "standin.dll",
        symbol: Symbol::Name(name),
        address: address as usize,
    }
}

/// A DLL that exports `F`, with `imports` as its libraries and the name that it takes from each, and an entry point that
/// jumps into its first import.
fn spec(imports: &[(&str, &str)]) -> LibrarySpec {
    LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("F".to_string()),
            ordinal: 1,
            value: 1,
        }],
        imports: imports
            .iter()
            .map(|(library, name)| {
                (
                    (*library).to_string(),
                    vec![ImportSpec::Name((*name).to_string())],
                )
            })
            .collect(),
        entry: EntrySpec::JumpsToImport(0),
        tls: None,
        exceptions: false,
    }
}

#[test]
fn a_start_routine_that_ends_the_process_still_gets_the_started_dlls_their_end_call() {
    let output = Command::new(env::current_exe().expect("the test binary has a path"))
        .args(["--exact", "child", "--nocapture"])
        .env(CHILD_VAR, "1")
        .output()
        .expect("the child process starts");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(EXIT_CODE),
        "the child ended itself:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let seen: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("start_exit: "))
        .collect();
    assert_eq!(
        seen,
        [
            "start_exit: a attach",
            "start_exit: b attach",
            "start_exit: a detach",
        ],
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

/// The work of the child process. With no `CHILD_VAR` in the environment it does nothing, so a normal run of this file
/// passes it at once.
#[test]
fn child() {
    if env::var_os(CHILD_VAR).is_none() {
        return;
    }
    STDOUT.store(
        io::stdout().as_raw_handle().expose_provenance(),
        Ordering::Release,
    );
    let a = library(&spec(&[("standin.dll", "AEntry")]));
    let b = library(&spec(&[("standin.dll", "BEntry"), ("a.dll", "F")]));
    let program_spec = spec(&[("standin.dll", "Program"), ("b.dll", "F")]);
    let mut program = library(&program_spec);
    // The same file with the DLL flag cleared is a program.
    put(
        &mut program,
        offsets(&program_spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    let stand_ins = [
        stand_in("AEntry", a_entry as *const ()),
        stand_in("BEntry", b_entry as *const ()),
        stand_in("Program", program_entry as *const ()),
    ];
    let loaded = load_with_libraries(
        &program,
        &stand_ins,
        &mut |name| {
            Ok(match name {
                "a.dll" => Some(a.clone()),
                "b.dll" => Some(b.clone()),
                _ => None,
            })
        },
        Path::new(env!("CARGO_TARGET_TMPDIR")),
    )
    .expect("the program and its DLLs load");
    // SAFETY: the program and its DLLs are hand-made stubs that jump into the stand-ins above, which write a line and, in
    // one case, end the process. This is a child process that exists for it.
    let result = unsafe { loaded.run() };
    unreachable!("b's start routine ends the process, but the run returned {result:?}");
}
