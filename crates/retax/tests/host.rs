//! `retax run` and the process that the program runs in, end to end. Each test runs the built `retax` on a test program in
//! a folder of its own. No program binary is in the repository.

#![allow(
    clippy::expect_used,
    reason = "the helpers are not test functions, so clippy.toml's test allowances do not cover them; a failed setup should stop the test"
)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{
    entries, file_bytes, fresh_dir, retax, run_title, stderr, temp_folder, title_folder, titles,
};

/// What `retax run` prints for `basic.exe`: the lines of its DLLs, and its result when every check passes.
const BASIC_OUTPUT: &str = "retax_test_lower: tls start\n\
    retax_test_lower: start\n\
    retax_test_upper: start\n\
    retax_test_upper: stop\n\
    retax_test_lower: tls stop\n\
    retax_test_lower: stop\n\
    program returned 24589\n";

#[test]
fn the_end_calls_run_when_the_program_calls_exit_process() {
    let root = fresh_dir("host", "exit_process");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    copy_program(&title, "exit_process.exe");

    let output = run_title(&root, &title, "exit_process.exe", &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "end call\nprogram ended itself with code 7\n"
    );
}

#[test]
fn a_program_finds_its_data_in_slot_zero_on_every_kind_of_thread() {
    // The program returns 0x5107 when every check passes, and otherwise the number of the first check that fails.
    let root = fresh_dir("host", "slot_zero");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    copy_program(&title, "slot_zero.exe");

    let output = run_title(&root, &title, "slot_zero.exe", &tmp);

    assert_eq!(stderr(&output), "");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "program returned 20743\n"
    );
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn a_missing_dll_is_reported_and_planted_copies_are_not_loaded() {
    let root = fresh_dir("host", "missing_dll");
    let tmp = temp_folder(&root);
    let copy = copy_retax(&root);
    let (current, title) = plant(&root);

    let output = run_copy(&copy, &current, &title.join("basic.exe"), &tmp);

    assert_eq!(
        stderr(&output),
        "error: retax_child.dll is missing beside retax.exe\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

#[test]
fn a_planted_dll_in_the_current_or_program_folder_is_not_loaded() {
    let root = fresh_dir("host", "planted_dll");
    let tmp = temp_folder(&root);
    let copy = copy_retax(&root);
    fs::copy(
        retax().with_file_name("retax_child.dll"),
        copy.with_file_name("retax_child.dll"),
    )
    .expect("copy retax_child.dll");
    let (current, title) = plant(&root);
    let before = file_bytes(&title);

    let output = run_copy(&copy, &current, &title.join("basic.exe"), &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(String::from_utf8_lossy(&output.stdout), BASIC_OUTPUT);
    assert_eq!(stderr(&output), "");
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}

#[test]
fn a_dll_that_cannot_be_loaded_is_reported() {
    let root = fresh_dir("host", "garbage_dll");
    let tmp = temp_folder(&root);
    let copy = copy_retax(&root);
    fs::write(copy.with_file_name("retax_child.dll"), b"not a dll").expect("write the garbage DLL");
    let title = title_folder(&root);
    titles::copy_title(&title);

    let output = run_copy(&copy, &root, &title.join("basic.exe"), &tmp);

    assert_eq!(stderr(&output), "error: cannot load retax_child.dll\n");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(entries(&tmp), 0, "a run folder was left behind");
}

/// Copies the test program `name` into `title`.
fn copy_program(title: &Path, name: &str) {
    fs::copy(titles::built().join(name), title.join(name)).expect("copy the test program");
}

/// Copies `retax.exe`, without its DLL, into `root/bin`, and gives the copy.
fn copy_retax(root: &Path) -> PathBuf {
    let bin = root.join("bin");
    fs::create_dir_all(&bin).expect("create the bin folder");
    let copy = bin.join("retax.exe");
    fs::copy(retax(), &copy).expect("copy retax.exe");
    copy
}

/// Makes a current folder and a title folder with the test program inside `root`, and puts a file in each that has the
/// DLL's name and is not a DLL. Gives the two folders.
fn plant(root: &Path) -> (PathBuf, PathBuf) {
    let current = root.join("cwd");
    fs::create_dir_all(&current).expect("create the current folder");
    let title = title_folder(root);
    titles::copy_title(&title);
    for folder in [&current, &title] {
        fs::write(folder.join("retax_child.dll"), b"not a dll").expect("plant a file");
    }
    (current, title)
}

/// Runs `run <program>` with the copy of retax at `copy`, from `current_dir`, with the temp folder set to `tmp`.
fn run_copy(copy: &Path, current_dir: &Path, program: &Path, tmp: &Path) -> Output {
    Command::new(copy)
        .arg("run")
        .arg(program)
        .current_dir(current_dir)
        .env("TMP", tmp)
        .env("TEMP", tmp)
        .output()
        .expect("run the copy of retax")
}
