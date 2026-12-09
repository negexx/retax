//! Ending this process at once, for a program that must not run on.

use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

/// Ends this process with the exit code `code`, and runs no more code in it: no value is dropped, no thread-local
/// destructor runs, and no DLL is told that the process ends, as `ExitProcess` would. Output that is still buffered is
/// lost, so write and flush it first.
pub fn end_now(code: u32) -> ! {
    // SAFETY: GetCurrentProcess takes no arguments and returns a pseudo-handle for this process, which needs no
    // closing.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: `process` is the handle of this process, which has every access right. Ending the process leaves no code
    // in it that could see a half-done state.
    unsafe { TerminateProcess(process, code) };
    // TerminateProcess does not return when it ends the calling process, so it has failed.
    std::process::abort()
}
