//! The factory of `XCRDAPI.dll`, end to end. Each test runs the built `retax` on the `dstorage` test program, in a title
//! folder of its own. The program returns `PASS` when all its checks pass, and its failed check's number otherwise.

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::path::PathBuf;
use std::process::{Command, Output};

use common::titles::copy_xmem_title;
use common::{
    assert_errors_then, entries, file_bytes, fresh_dir, retax, run_title, stderr, temp_folder,
    title_folder,
};

/// The test program.
const PROGRAM: &str = "dstorage.exe";

/// What `retax run` prints for a program that returned `PASS`, which is 0x600D.
const PASSED: &str = "program returned 24589\n";

/// The variable that names a case of the program.
const CASE_VARIABLE: &str = "RETAX_TEST_XMEM_CASE";

/// A new folder `name` with the program in a title folder. Gives the folder, the title folder and the temp folder.
fn dstorage_title(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = fresh_dir("dstorage", name);
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    copy_xmem_title(&title, PROGRAM);
    (root, title, tmp)
}

/// Runs `retax run` on the program in a new folder `name`, with `case` as its case. Checks that the run left nothing in
/// the temp folder and did not change the title folder.
fn run_case(name: &str, case: &str) -> Output {
    let (root, title, tmp) = dstorage_title(name);
    let before = file_bytes(&title);
    let output = Command::new(retax())
        .arg("run")
        .arg(title.join(PROGRAM))
        .current_dir(&root)
        .env("TMP", &tmp)
        .env("TEMP", &tmp)
        .env(CASE_VARIABLE, case)
        .output()
        .expect("run retax");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
    output
}

#[test]
fn the_factory_program_passes_its_checks() {
    let (root, title, tmp) = dstorage_title("checks");
    let output = run_title(&root, &title, PROGRAM, &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(String::from_utf8_lossy(&output.stdout), PASSED);
    assert_eq!(stderr(&output), "");
}

#[test]
fn a_method_retax_does_not_answer_stops_the_program() {
    let output = run_case("unanswered", "unanswered");

    assert_errors_then(
        &output,
        &["XCRDAPI.dll IDStorageFactory method 3 is not answered"],
        "program was stopped",
    );
}
