//! The title drive `G:`, end to end. The test runs the built `retax` on the `title_drive` test program, in a title
//! folder of its own. The program reads and tries to write through `G:`. It returns `PASS` when all its checks pass, and
//! its failed check's number otherwise.

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

// The tests of `retax-files` write the same title folder, and record what it holds in the same way.
#[path = "../../retax-files/tests/common/mod.rs"]
mod files;

use common::titles::copy_xmem_title;
use common::{entries, fresh_dir, run, stderr, temp_folder};

/// The test program.
const PROGRAM: &str = "title_drive.exe";

/// What `retax run` prints for a program that returned `PASS`, which is 0x600D.
const PASSED: &str = "program returned 24589\n";

#[test]
fn the_title_drive_program_passes_its_checks() {
    let root = fresh_dir("title_drive", "checks");
    let tmp = temp_folder(&root);
    // `root/title`, with another data file beside it, which `G:\..\` must not reach.
    let title = files::write_title(&root);
    copy_xmem_title(&title, PROGRAM);
    let before = files::snapshot(&title);

    let output = run(&root, &title.join(PROGRAM), &tmp);

    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        PASSED,
        "stderr: {}",
        stderr(&output)
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(stderr(&output), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(
        files::snapshot(&title),
        before,
        "the program's folder changed"
    );
}
