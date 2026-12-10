//! Unit tests that a stop would end. A stop exits the process, so such a test runs in a child process of this test binary,
//! and the child runs only that test.

use std::env;
use std::process::Command;

/// Marks the child process, so that the test it runs does its work instead of starting another child.
const CHILD: &str = "RETAX_GPU_UNIT_CHILD";

/// In the test process, runs the test `name` in a child process, checks that the child passed and ran exactly that test,
/// and gives true, so the caller returns at once. In the child process it gives false, so the caller runs its body.
pub(crate) fn in_child(name: &str) -> bool {
    if env::var_os(CHILD).is_some() {
        return false;
    }
    let output = Command::new(env::current_exe().expect("the path of this test binary"))
        .args([name, "--exact", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .expect("the child process starts");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{name} failed in its child process\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    // A name that matches no test runs zero tests, which passes, so the count is checked too.
    assert!(
        stdout.contains("running 1 test\n"),
        "{name} did not run as exactly one test\nstdout:\n{stdout}"
    );
    // The test that ran must be the named one, so its line is looked for. With --nocapture, the test's own output can
    // come between that line and its `ok`, so only the start of the line is checked.
    let line = format!("test {name} ...");
    assert!(
        stdout.lines().any(|text| text.starts_with(&line)),
        "the child did not run {name}\nstdout:\n{stdout}"
    );
    true
}
