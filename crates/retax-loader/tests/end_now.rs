//! `end_now` ends the process at once: no value is dropped, and nothing that `ExitProcess` would run is run.
//!
//! The test runs this binary again as a child process (`--exact child`), because `end_now` ends the process that calls
//! it.

#![allow(
    clippy::expect_used,
    reason = "the helpers below are not test functions, so clippy.toml's test allowances do not cover them; a failed setup should stop the test"
)]

use std::env;
use std::io::{self, Write};
use std::process::Command;

use retax_loader::end_now;

/// The variable that makes the `child` test do its work.
const CHILD_VAR: &str = "RETAX_END_NOW_CHILD";

/// The line that the child prints just before it calls `end_now`.
const ARMED_LINE: &str = "armed";

/// The line that the guard prints when it is dropped.
const DROPPED_LINE: &str = "dropped";

/// The line that the thread-local destructor prints.
const THREAD_LOCAL_LINE: &str = "thread-local destroyed";

/// Prints its line when it is dropped.
struct PrintOnDrop(&'static str);

impl Drop for PrintOnDrop {
    fn drop(&mut self) {
        // A failed write is ignored: a destructor must not panic.
        let _ = writeln!(io::stdout(), "{}", self.0);
    }
}

thread_local! {
    /// Windows runs the destructor of the thread that calls `ExitProcess`.
    static THREAD_GUARD: PrintOnDrop = const { PrintOnDrop(THREAD_LOCAL_LINE) };
}

#[test]
fn end_now_ends_with_the_code_and_runs_no_destructor() {
    let output = Command::new(env::current_exe().expect("the test binary has a path"))
        .args(["--exact", "child", "--nocapture"])
        .env(CHILD_VAR, "1")
        .output()
        .expect("the child process starts");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let printed = |wanted: &str| stdout.lines().any(|line| line.ends_with(wanted));

    assert_eq!(
        output.status.code(),
        Some(4),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(printed(ARMED_LINE), "the child printed:\n{stdout}");
    assert!(!printed(DROPPED_LINE), "the child printed:\n{stdout}");
    assert!(!printed(THREAD_LOCAL_LINE), "the child printed:\n{stdout}");
}

/// The work of the child process. It is a test only because the parent runs this binary again with `--exact child`. With
/// no `CHILD_VAR` in the environment it does nothing, so a normal run of this file passes it at once.
#[test]
fn child() {
    if env::var_os(CHILD_VAR).is_none() {
        return;
    }
    let _guard = PrintOnDrop(DROPPED_LINE);
    // The first use of the thread-local registers its destructor.
    THREAD_GUARD.with(|_| {});
    println!("{ARMED_LINE}");
    end_now(4);
}
