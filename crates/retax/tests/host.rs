//! `retax run` and the process that the program runs in, end to end. Each test runs the built `retax` on a test program in
//! a folder of its own. No program binary is in the repository.

mod common;

use std::fs;

use common::{fresh_dir, run, stderr, temp_folder, title_folder, titles};

#[test]
fn the_end_calls_run_when_the_program_calls_exit_process() {
    let root = fresh_dir("host", "exit_process");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    let program = title.join("exit_process.exe");
    fs::copy(titles::built().join("exit_process.exe"), &program).expect("copy the test program");

    let output = run(&root, &program, &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "end call\nprogram ended itself with code 7\n"
    );
}
