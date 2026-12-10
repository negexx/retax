//! Ends the run when the program asks for something retax does not implement.

use std::io::{self, Write};
use std::panic;
use std::process;
use std::sync::OnceLock;

static HOOK: OnceLock<fn(&str) -> !> = OnceLock::new();

/// Sets what a stop calls with its message, instead of printing it and exiting with code 4. The first call wins.
///
/// The hook is called on the program's threads. If it panics, the panic is caught, and the stop still prints the
/// message and exits with code 4.
pub fn set_stop_hook(hook: fn(&str) -> !) {
    // A later call is ignored, as documented.
    let _ = HOOK.set(hook);
}

/// Ends the run with `message`. It never returns to the program.
pub(crate) fn stop(message: &str) -> ! {
    if let Some(hook) = HOOK.get() {
        // The hook never returns, so `catch_unwind` returns only when the hook panics. The panic must not leave
        // this function, because the program's C-called code would then abort the process.
        let _ = panic::catch_unwind(|| hook(message));
    }
    // Not `eprintln!`, which panics when stderr cannot be written.
    let _ = writeln!(io::stderr(), "error: {message}");
    process::exit(4);
}
