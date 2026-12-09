//! Pins what Windows itself does, with no retax code involved: the order in which it calls the start routine and the
//! thread routine (a TLS callback) of a DLL, and the thread routine of the program, at the start of the process, at the
//! start and the exit of a thread, and at the end of the process. The loader has to copy this order, so this file is its
//! reference. The DLLs are the test DLLs `lower` and `upper`, and `upper` imports `lower`.
//!
//! Each test runs this binary again as a child process (`--exact child`), so that the DLLs load into a process that
//! nothing else shares and `ExitProcess` ends it. The child loads the DLLs, starts and joins one thread, and prints what
//! the log of the two DLLs holds for that thread. The DLLs print their own lines at the start and at the end of the
//! process. The test reads the lines and asserts their order. The two tests differ in the order in which Windows maps the
//! DLLs: `upper` first, so that Windows maps `lower` for it, or `lower` first.
//!
//! This binary has a thread routine of its own, in the `.CRT$XLB` section like any program's, and it stands for the
//! program. Once the child has found the log, the routine appends an entry with the routine id 99 for each thread start
//! and exit. The log is gone when the process ends, so for that the routine prints one line instead. This binary starts
//! before the child loads the DLLs, so the file does not show where the program's routine falls at the start of the
//! process.

#![allow(
    clippy::expect_used,
    reason = "the helpers below are not test functions, so clippy.toml's test allowances do not cover them; a failed setup should stop the test"
)]

mod common;

use std::ffi::{CStr, OsStr, c_void};
use std::fs::File;
use std::io::{self, Write};
use std::mem::{ManuallyDrop, transmute};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::process::{self, Command};
use std::ptr::{null_mut, with_exposed_provenance, with_exposed_provenance_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, thread};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
};
use windows_sys::Win32::System::SystemServices::{
    DLL_PROCESS_DETACH, DLL_THREAD_ATTACH, DLL_THREAD_DETACH,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// The variable that makes the `child` test do its work. Its value is the folder that holds the two test DLLs.
const FOLDER_VAR: &str = "RETAX_WINDOWS_ORDER_FOLDER";

/// The variable that makes the child load `lower` before it loads `upper`.
const LOWER_FIRST_VAR: &str = "RETAX_WINDOWS_ORDER_LOWER_FIRST";

/// The routine id that this binary's own routine gives its entries in the log. The DLLs use 1 for the thread routine of
/// `lower`, 2 for its start routine and 3 for the start routine of `upper`.
const PROGRAM_ROUTINE: u32 = 99;

/// How many entries the log of the DLLs holds.
const LOG_CAPACITY: usize = 64;

/// The line that the program stand-in prints when the process ends, with its line break.
const PROGRAM_DETACH_LINE: &[u8] = b"test binary: process detach\n";

/// The signature of `lower_log_push`, which appends one entry to the log of the DLLs.
type LogPush = unsafe extern "system" fn(thread_id: u32, routine: u32, reason: u32);

/// The signature of `lower_log`, which copies the log out and returns how many entries it copied.
type LogRead = unsafe extern "system" fn(out: *mut [u32; 3], max: u32) -> u32;

/// The signature of a thread routine. Windows calls it with a module, a reason and a reserved pointer.
type ThreadRoutine = unsafe extern "system" fn(*mut c_void, u32, *mut c_void);

/// The address of `lower_log_push`, or 0 until the child has found it. Until then the routine below ignores thread events.
static LOG_PUSH: AtomicUsize = AtomicUsize::new(0);

/// The raw handle of the child's standard output, or 0 until the child has stored it.
static STDOUT: AtomicUsize = AtomicUsize::new(0);

/// This binary's own thread routine. The linker gathers the `.CRT$XL*` sections in order, between the start and the end
/// of the array that the TLS directory points at, so Windows calls this like it calls the thread routine of any program.
#[used]
#[unsafe(link_section = ".CRT$XLB")]
static PROGRAM_THREAD_ROUTINE: ThreadRoutine = on_program_event;

/// The thread routine of this binary. It appends to the log for a thread start and a thread exit, and prints one line for
/// the end of the process. It reads nothing that its arguments point at. It uses only atomics, the log's own atomics and
/// one write call, so it does not panic, allocate or block, which matters under the loader lock.
extern "system" fn on_program_event(_module: *mut c_void, reason: u32, _reserved: *mut c_void) {
    match reason {
        DLL_THREAD_ATTACH | DLL_THREAD_DETACH => {
            let address = LOG_PUSH.load(Ordering::Acquire);
            if address != 0 {
                // SAFETY: a nonzero address in `LOG_PUSH` is the address of `lower_log_push`, which the child stored. The DLL
                // stays loaded until the process ends, and a function pointer and a thin pointer have the same size.
                let push =
                    unsafe { transmute::<*const (), LogPush>(with_exposed_provenance(address)) };
                // SAFETY: GetCurrentThreadId takes no arguments and only reads the calling thread's id.
                let thread = unsafe { GetCurrentThreadId() };
                // SAFETY: `push` is `lower_log_push`, which takes three numbers and appends them to the log with atomics.
                unsafe { push(thread, PROGRAM_ROUTINE, reason) };
            }
        }
        DLL_PROCESS_DETACH => print_process_detach(),
        _ => {}
    }
}

/// Writes the line for the end of the process to the child's standard output, if the child stored the handle. A write on
/// a `File` is one `WriteFile` call, with no allocation and no lock. A failed write is ignored.
fn print_process_detach() {
    let handle = STDOUT.load(Ordering::Acquire);
    if handle == 0 {
        return;
    }
    let raw = with_exposed_provenance_mut::<c_void>(handle);
    // SAFETY: `raw` is the handle of the child's standard output, which `std::io::stdout` named and which Windows keeps
    // open until the process has ended. `ManuallyDrop` stops the `File` from closing a handle that it does not own.
    let stdout = ManuallyDrop::new(unsafe { File::from_raw_handle(raw) });
    let _ = (&*stdout).write_all(PROGRAM_DETACH_LINE);
}

/// The lines for the start of the process. Windows calls the DLL that is imported before the DLL that imports it, and for
/// each DLL its thread routine before its start routine.
const PROCESS_ATTACH: [&str; 3] = [
    "retax_test_lower: tls start",
    "retax_test_lower: start",
    "retax_test_upper: start",
];

/// The lines for the exit of a thread. In both tests Windows calls `upper`, which imports `lower`, before `lower`: the
/// reverse of the order of the process start, whichever DLL Windows mapped first. For each DLL it calls the thread
/// routine before the start routine, and it calls the program's routine after all the DLLs.
const THREAD_DETACH: [&str; 4] = [
    "thread detach: routine 3",
    "thread detach: routine 1",
    "thread detach: routine 2",
    "thread detach: routine 99",
];

/// The lines for the end of the process. Windows calls the DLLs in the reverse of the order of the process start, for each
/// DLL the thread routine before the start routine, and the program's routine after all the DLLs.
const PROCESS_DETACH: [&str; 4] = [
    "retax_test_upper: stop",
    "retax_test_lower: tls stop",
    "retax_test_lower: stop",
    "test binary: process detach",
];

#[test]
fn windows_calls_in_this_order_when_upper_is_loaded_first() {
    // Windows maps `upper` first and `lower` for it second, and a new thread reaches the DLLs in that order: `upper`, then
    // `lower`. Together with the test below, this shows that a thread start follows the order of the mapping, not the
    // order of the imports.
    let thread_attach = [
        "thread attach: routine 3",
        "thread attach: routine 1",
        "thread attach: routine 2",
        "thread attach: routine 99",
    ];
    assert_child_prints(
        false,
        &[
            PROCESS_ATTACH.as_slice(),
            thread_attach.as_slice(),
            THREAD_DETACH.as_slice(),
            PROCESS_DETACH.as_slice(),
        ]
        .concat(),
    );
}

#[test]
fn windows_calls_in_this_order_when_lower_is_loaded_first() {
    // Windows maps `lower` first and `upper` second, and a new thread reaches the DLLs in that order: `lower`, then
    // `upper`. The exit of the thread and the end of the process keep the order of the test above.
    let thread_attach = [
        "thread attach: routine 1",
        "thread attach: routine 2",
        "thread attach: routine 3",
        "thread attach: routine 99",
    ];
    assert_child_prints(
        true,
        &[
            PROCESS_ATTACH.as_slice(),
            thread_attach.as_slice(),
            THREAD_DETACH.as_slice(),
            PROCESS_DETACH.as_slice(),
        ]
        .concat(),
    );
}

/// Runs this binary again as the child, in the scenario that `lower_first` names, and asserts that the lines that it
/// printed and that this test knows are `expected`, in order.
fn assert_child_prints(lower_first: bool, expected: &[&str]) {
    let mut command = Command::new(env::current_exe().expect("the test binary has a path"));
    command
        .args(["--exact", "child", "--nocapture"])
        .env(FOLDER_VAR, common::titles::built());
    if lower_first {
        command.env(LOWER_FIRST_VAR, "1");
    } else {
        command.env_remove(LOWER_FIRST_VAR);
    }
    let output = command.output().expect("the child process starts");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the child failed with {}:\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );

    // The test harness prints lines of its own, such as the count of tests. Only the lines that the DLLs, the child and the
    // program's routine print are compared.
    let seen: Vec<&str> = stdout
        .lines()
        .filter(|line| {
            ["retax_test_", "thread ", "test binary: "]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
        .collect();
    assert_eq!(
        seen, expected,
        "the order of the calls differs; the child printed:\n{stdout}\nstderr:\n{stderr}"
    );
}

/// The work of the child process. It is a test only because the parent runs this binary again with `--exact child`. With
/// no `FOLDER_VAR` in the environment it does nothing, so a normal run of this file passes it at once.
#[test]
fn child() {
    if let Some(folder) = env::var_os(FOLDER_VAR) {
        run_child(Path::new(&folder));
    }
}

/// Loads the DLLs from `folder`, starts and joins one thread, prints the log's entries for that thread, and ends the
/// process with `exit`, which makes Windows call the end of the process for each DLL.
fn run_child(folder: &Path) -> ! {
    if env::var_os(LOWER_FIRST_VAR).is_some() {
        load_library(&folder.join("retax_test_lower.dll"));
    }
    // `upper` imports `lower`, which sits in the same folder. `LOAD_WITH_ALTERED_SEARCH_PATH` makes Windows search that
    // folder for the import, because the path to `upper` is absolute.
    load_library(&folder.join("retax_test_upper.dll"));
    let lower = loaded_module("retax_test_lower.dll");

    let read_log_address = symbol(lower, c"lower_log");
    // SAFETY: `lower_log` is exported with this signature by the lower test DLL, `test-titles/lower/src/lib.rs`. Both types
    // are function pointers, so they have the same size.
    let read_log =
        unsafe { transmute::<unsafe extern "system" fn() -> isize, LogRead>(read_log_address) };
    let push_address = symbol(lower, c"lower_log_push");

    STDOUT.store(
        io::stdout().as_raw_handle().expose_provenance(),
        Ordering::Release,
    );
    LOG_PUSH.store(push_address as usize, Ordering::Release);

    let worker = thread::spawn(current_thread)
        .join()
        .expect("the worker thread does not panic");

    let mut entries = [[0u32; 3]; LOG_CAPACITY];
    let room = u32::try_from(entries.len()).expect("the capacity fits in a u32");
    let out = entries.as_mut_ptr();
    // SAFETY: `out` points at `entries`, which has room for `room` entries of three `u32`s, which is what `read_log` may
    // write.
    let count = unsafe { read_log(out, room) };
    let count = usize::try_from(count).expect("the count fits in a usize");
    for &[thread, routine, reason] in entries.iter().take(count) {
        if thread == worker {
            println!("{}: routine {routine}", reason_name(reason));
        }
    }

    process::exit(0)
}

/// The words for a reason that the log holds.
fn reason_name(reason: u32) -> String {
    match reason {
        DLL_THREAD_ATTACH => "thread attach".to_string(),
        DLL_THREAD_DETACH => "thread detach".to_string(),
        other => format!("thread reason {other}"),
    }
}

/// Loads the DLL at `path`, which must be absolute, and its imports from the DLL's own folder. The module stays loaded
/// until the process ends.
fn load_library(path: &Path) {
    let path = wide(path.as_os_str());
    // SAFETY: `path` is a NUL-terminated UTF-16 string that lives for the whole call. A null file handle tells
    // LoadLibraryExW to open the file itself.
    let module =
        unsafe { LoadLibraryExW(path.as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    assert!(
        !module.is_null(),
        "LoadLibraryExW failed: {}",
        io::Error::last_os_error()
    );
}

/// The handle of the DLL that is loaded under the file name `name`.
fn loaded_module(name: &str) -> HMODULE {
    let name = wide(OsStr::new(name));
    // SAFETY: `name` is a NUL-terminated UTF-16 string that lives for the whole call.
    let module = unsafe { GetModuleHandleW(name.as_ptr()) };
    assert!(!module.is_null(), "the DLL is loaded");
    module
}

/// The address of the export `name` of `module`. The caller has to give it the signature that the DLL's source gives it.
fn symbol(module: HMODULE, name: &CStr) -> unsafe extern "system" fn() -> isize {
    // SAFETY: `module` is a handle that Windows gave this process, and the DLL is never unloaded. `name` is a
    // NUL-terminated string that lives for the whole call.
    unsafe { GetProcAddress(module, name.as_ptr().cast()) }.expect("the DLL has the export")
}

/// A NUL-terminated UTF-16 copy of `text`, for a Windows call that takes a wide string.
fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(Some(0)).collect()
}

/// The id of the calling thread.
fn current_thread() -> u32 {
    // SAFETY: GetCurrentThreadId takes no arguments and only reads the calling thread's id.
    unsafe { GetCurrentThreadId() }
}
