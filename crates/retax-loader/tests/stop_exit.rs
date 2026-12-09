//! A routine calls `ExitProcess` from inside a thread notification that a stop is waiting for. The routines still get
//! the process detach.
//!
//! The notification is a thread attach, not a thread detach. On Windows build 26300, `ExitProcess` from a thread detach
//! ends the process inside `ntdll`, before any process detach reaches a routine, with or without a stop (ADR 0004).
//!
//! The test runs this binary again as a child process (`--exact child`), because the process ends inside the stop. The
//! routine prints one line for each call that it acts on, and the test reads the lines.

#![allow(
    clippy::expect_used,
    reason = "the helpers below are not test functions, so clippy.toml's test allowances do not cover them; a failed setup should stop the test"
)]

use std::env;
use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Write};
use std::mem::ManuallyDrop;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::process::{self, Command};
use std::ptr::with_exposed_provenance_mut;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use retax_loader::{TlsRoutine, forward_thread_events, run_stop_routines, thread_events_open};
use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_DETACH, DLL_THREAD_ATTACH};

/// The variable that makes the `child` test do its work.
const CHILD_VAR: &str = "RETAX_STOP_EXIT_CHILD";

/// The exit code that the routine ends the process with.
const EXIT_CODE: i32 = 42;

/// How long the routine stays in its thread attach after the main thread has said that it is stopping, so that the
/// stop is waiting when the process ends. It is well under the stop's own limit of five seconds.
const INTO_THE_WAIT: Duration = Duration::from_millis(200);

/// Set before the main thread starts the thread whose attach the routine acts on, and cleared by that attach.
static ARMED: AtomicBool = AtomicBool::new(false);

/// Set when the routine is inside that thread attach, and when the main thread is about to stop.
static ENTERED: AtomicBool = AtomicBool::new(false);
static STOPPING: AtomicBool = AtomicBool::new(false);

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

/// A routine that ends the process from inside a thread attach, once the stop is waiting for that attach.
///
/// # Safety
///
/// Forwarding calls this with the arguments that `forward_thread_events` documents. It reads neither pointer.
unsafe extern "system" fn exits(_module: *mut c_void, reason: u32, _reserved: *mut c_void) {
    // Each line starts with a line break, so that it cannot join a line that the test harness has begun.
    if reason == DLL_THREAD_ATTACH && ARMED.swap(false, Ordering::SeqCst) {
        say(b"\nstop_exit: thread attach\n");
        ENTERED.store(true, Ordering::SeqCst);
        while !STOPPING.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(INTO_THE_WAIT);
        process::exit(EXIT_CODE);
    } else if reason == DLL_PROCESS_DETACH {
        say(b"\nstop_exit: process detach\n");
    }
}

#[test]
fn a_routine_that_ends_the_process_while_the_stop_waits_still_gets_the_process_detach() {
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
        .filter(|line| line.starts_with("stop_exit: "))
        .collect();
    assert_eq!(
        seen,
        ["stop_exit: thread attach", "stop_exit: process detach"],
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
    // SAFETY: `exits` is sound to call on any thread until the process ends: it uses atomics, sleeps, writes to a
    // handle and, in one case, ends the process. This is a child process that exists for it. The module value is passed
    // on and never read.
    unsafe { forward_thread_events(0x1234, vec![exits as TlsRoutine]) }.expect("forwarding starts");
    thread_events_open();

    ARMED.store(true, Ordering::SeqCst);
    let _starting = thread::spawn(|| {});
    let start = Instant::now();
    while !ENTERED.load(Ordering::SeqCst) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the thread's attach reaches the routine"
        );
        thread::sleep(Duration::from_millis(1));
    }
    STOPPING.store(true, Ordering::SeqCst);
    let stopped = run_stop_routines();
    unreachable!(
        "the routine ends the process while the stop waits, but the stop returned {stopped}"
    );
}
