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
    assert_errors_then, entries, file_bytes, fresh_dir, retax, stderr, temp_folder, title_folder,
    write_file,
};

/// The test program.
const PROGRAM: &str = "dstorage.exe";

/// What `retax run` prints for a program that returned `PASS`, which is 0x600D.
const PASSED: &str = "program returned 24589\n";

/// What `retax run` prints for a program that returned 5, the number of check 5.
const CHECK_5_FAILED: &str = "program returned 5\n";

/// What `retax run` prints for a program that returned 6, the number of check 6.
const CHECK_6_FAILED: &str = "program returned 6\n";

/// What `retax run` prints for a program that returned `FILE_NOT_OPENED`, which is 0x0BAF.
const FILE_NOT_OPENED: &str = "program returned 2991\n";

/// The variable that names a case of the program.
const CASE_VARIABLE: &str = "RETAX_TEST_XMEM_CASE";

/// The file of the title folder that the program opens.
const DATA_FILE: &str = "retax-dstorage-test-data.bin";

/// The file of the title folder that the program must not find. A test puts it there to make check 6 fail.
const ABSENT_FILE: &str = "retax-dstorage-test-absent.bin";

/// A new folder `name` with the program and the files `files` in a title folder. Gives the folder, the title folder and
/// the temp folder.
fn dstorage_title(name: &str, files: &[&str]) -> (PathBuf, PathBuf, PathBuf) {
    let root = fresh_dir("dstorage", name);
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    copy_xmem_title(&title, PROGRAM);
    for file in files {
        write_file(&title, file, b"retax");
    }
    (root, title, tmp)
}

/// Runs `retax run` on the program in a new folder `name`, with `case` as its case and `files` in its title folder. With
/// no case, the variable is removed, so one set where the tests run does not reach the program. Checks that the run left
/// nothing in the temp folder and did not change the title folder.
fn run_case(name: &str, case: Option<&str>, files: &[&str]) -> Output {
    let (root, title, tmp) = dstorage_title(name, files);
    let before = file_bytes(&title);
    let mut command = Command::new(retax());
    command
        .arg("run")
        .arg(title.join(PROGRAM))
        .current_dir(&root)
        .env("TMP", &tmp)
        .env("TEMP", &tmp);
    match case {
        Some(case) => command.env(CASE_VARIABLE, case),
        None => command.env_remove(CASE_VARIABLE),
    };
    let output = command.output().expect("run retax");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
    output
}

/// Checks that `retax run` printed `returned` on stdout, with exit code 0 and nothing on stderr.
fn assert_returned(output: &Output, returned: &str) {
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(output));
    assert_eq!(String::from_utf8_lossy(&output.stdout), returned);
    assert_eq!(stderr(output), "");
}

#[test]
fn the_factory_program_passes_its_checks() {
    let output = run_case("checks", None, &[DATA_FILE]);

    assert_returned(&output, PASSED);
}

#[test]
fn a_method_retax_does_not_answer_stops_the_program() {
    let output = run_case("unanswered", Some("unanswered"), &[DATA_FILE]);

    assert_errors_then(
        &output,
        &["XCRDAPI.dll IDStorageFactory method 3 is not answered"],
        "program was stopped",
    );
}

#[test]
fn a_file_method_retax_does_not_answer_stops_the_program() {
    let output = run_case("file-unanswered", Some("file-unanswered"), &[DATA_FILE]);

    assert_errors_then(
        &output,
        &["XCRDAPI.dll IDStorageFile method 3 is not answered"],
        "program was stopped",
    );
}

#[test]
fn the_program_fails_check_5_without_its_data_file() {
    let output = run_case("data-file-missing", None, &[]);

    assert_returned(&output, CHECK_5_FAILED);
}

#[test]
fn the_program_fails_check_6_when_the_absent_file_is_there() {
    let output = run_case("absent-file-present", None, &[DATA_FILE, ABSENT_FILE]);

    assert_returned(&output, CHECK_6_FAILED);
}

#[test]
fn a_file_case_whose_file_is_missing_says_the_file_did_not_open() {
    let output = run_case("file-unanswered-missing", Some("file-unanswered"), &[]);

    assert_returned(&output, FILE_NOT_OPENED);
}
