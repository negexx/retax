//! The allocation functions of `xmem.dll`, end to end. Each case runs the built `retax` on one of the `xmem` test
//! programs, in a title folder of its own with `retax_test_xmem.dll` beside it. A program returns `PASS` when all its
//! checks pass, and its failed check's number otherwise.

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::path::PathBuf;
use std::process::{Command, Output};

use common::titles::copy_xmem_title;
use common::{
    assert_errors_then, assert_not_started, entries, file_bytes, fresh_dir, run_title, stderr,
    temp_folder, title_folder,
};

/// What `retax run` prints for a program that returned `PASS`, which is 0x600D.
const PASSED: &str = "program returned 24589\n";

/// The variable that names a case of `xmem_plain`.
const CASE_VARIABLE: &str = "RETAX_TEST_XMEM_CASE";

/// A new folder `name` with `program` and its DLL in a title folder. Gives the folder, the title folder and the temp
/// folder.
fn xmem_title(name: &str, program: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = fresh_dir("xmem", name);
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    copy_xmem_title(&title, program);
    (root, title, tmp)
}

/// Runs `retax run` on `program` in a new folder `name`.
fn run_xmem(name: &str, program: &str) -> Output {
    let (root, title, tmp) = xmem_title(name, program);
    run_title(&root, &title, program, &tmp)
}

/// Runs `retax run` on `xmem_plain.exe` in a new folder `name`, with `case` as its case. Checks that the run left nothing
/// in the temp folder and did not change the title folder.
fn run_case(name: &str, case: &str) -> Output {
    let (root, title, tmp) = xmem_title(name, "xmem_plain.exe");
    let before = file_bytes(&title);
    let output = Command::new(env!("CARGO_BIN_EXE_retax"))
        .arg("run")
        .arg(title.join("xmem_plain.exe"))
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

/// Checks that the program returned `PASS` and that `retax run` printed no error.
fn assert_passed(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(output));
    assert_eq!(String::from_utf8_lossy(&output.stdout), PASSED);
    assert_eq!(stderr(output), "");
}

#[test]
fn the_hooks_of_a_program_get_the_calls_of_the_program_and_of_its_dll() {
    assert_passed(&run_xmem("hooks", "xmem_hooks.exe"));
}

#[test]
fn a_program_with_only_one_hook_is_not_started() {
    let output = run_xmem("hooks_one", "xmem_hooks_one.exe");

    assert_not_started(
        &output,
        &["__XMemAllocationHooks__ holds only one of its two functions"],
    );
}

#[test]
fn a_program_with_a_hook_outside_its_code_is_not_started() {
    let output = run_xmem("hooks_outside", "xmem_hooks_outside.exe");

    assert_not_started(
        &output,
        &["the allocate function of __XMemAllocationHooks__ is not in the program's code"],
    );
}

#[test]
fn a_program_without_hooks_gets_the_default_blocks() {
    assert_passed(&run_xmem("plain", "xmem_plain.exe"));
}

#[test]
fn freeing_an_address_that_is_no_block_stops_the_program() {
    let output = run_case("free_default", "free-default");

    assert_errors_then(
        &output,
        &["xmem.dll XMemFreeDefault: address 0x1234 is not understood"],
        "program was stopped",
    );
}
