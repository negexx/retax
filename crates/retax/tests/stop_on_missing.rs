//! `retax run --stop-on-missing`, end to end. Each case runs the built `retax` on a hand-made program, in a title folder of
//! its own. Without the option, a program with a missing import is not started, and every missing import is listed. With
//! it, the program starts, and its first call to a missing function stops it, with the library and the function named, or
//! with the DLL beside the program that made the call named. `XMemVirtualQuery` and `XMemGetWorkingSetStatistics` are never
//! answered by a stand-in, so they stand for missing functions here. No program binary is in the repository.

mod common;

use std::fs::{self, File};
use std::process::{Command, Output, Stdio};

use common::library::{EntrySpec, ExportSpec, TlsSpec, library};
use common::{
    Import, assert_errors_then, assert_not_started, dll_spec, export, fresh_dir, names, program,
    run_title, run_title_with, stderr, temp_folder, title_folder, write_file,
};

/// The option that starts a program with missing functions and stops it at the first one it calls.
const STOP_ON_MISSING: &str = "--stop-on-missing";

/// A function that no stand-in answers, and that `xmem.dll` does not provide on a PC.
const MISSING: &str = "XMemVirtualQuery";

/// Another function that nothing answers, so that one DLL can import two missing functions.
const OTHER: &str = "XMemGetWorkingSetStatistics";

/// The bytes of `mid.dll`, which exports `function` and imports `functions` from `xmem.dll`.
fn mid_dll(function: ExportSpec, functions: &[&str]) -> Vec<u8> {
    library(&dll_spec(
        vec![function],
        vec![names("xmem.dll", functions)],
    ))
}

/// Checks that the run printed `lines` as its errors, then said that the program was stopped, exited with 1 and printed
/// nothing on stdout.
fn assert_stopped(output: &Output, lines: &[&str]) {
    assert_errors_then(output, lines, "program was stopped");
}

#[test]
fn without_the_option_every_missing_import_is_listed_and_the_program_is_not_started() {
    let root = fresh_dir("stop_on_missing", "listed");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_file(
        &title,
        "game.exe",
        &program("mid.dll", &Import::Name("value")),
    );
    write_file(
        &title,
        "mid.dll",
        &mid_dll(export(Some("value"), 1, 5), &[MISSING, OTHER]),
    );

    let output = run_title(&root, &title, "game.exe", &tmp);

    assert_not_started(
        &output,
        &[
            "mid.dll: missing import xmem.dll XMemVirtualQuery",
            "mid.dll: missing import xmem.dll XMemGetWorkingSetStatistics",
        ],
    );
}

#[test]
fn with_the_option_a_program_that_calls_a_missing_function_is_stopped_and_the_function_is_named() {
    let root = fresh_dir("stop_on_missing", "program_calls");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_file(
        &title,
        "game.exe",
        &program("xmem.dll", &Import::Name(MISSING)),
    );

    let output = run_title_with(&root, &title, &[STOP_ON_MISSING], "game.exe", &tmp);

    assert_stopped(
        &output,
        &["the program called a missing function: xmem.dll XMemVirtualQuery"],
    );
}

#[test]
fn with_the_option_a_missing_ordinal_that_the_program_calls_is_stopped_and_the_ordinal_is_named() {
    let root = fresh_dir("stop_on_missing", "ordinal_calls");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_file(
        &title,
        "game.exe",
        &program("xmem.dll", &Import::Ordinal(3)),
    );

    let output = run_title_with(&root, &title, &[STOP_ON_MISSING], "game.exe", &tmp);

    assert_stopped(
        &output,
        &["the program called a missing function: xmem.dll ordinal 3"],
    );
}

#[test]
fn with_the_option_a_dll_that_never_calls_a_missing_function_lets_the_program_return() {
    let root = fresh_dir("stop_on_missing", "never_calls");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_file(
        &title,
        "game.exe",
        &program("mid.dll", &Import::Name("value")),
    );
    write_file(
        &title,
        "mid.dll",
        &mid_dll(export(Some("value"), 1, 5), &[MISSING]),
    );

    let output = run_title_with(&root, &title, &[STOP_ON_MISSING], "game.exe", &tmp);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "program returned 5\n"
    );
    assert_eq!(stderr(&output), "");
}

#[test]
fn with_the_option_a_dll_that_calls_a_missing_function_is_stopped_and_the_dll_is_named() {
    let root = fresh_dir("stop_on_missing", "dll_calls");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_file(
        &title,
        "game.exe",
        &program("mid.dll", &Import::Name("call")),
    );
    let call = ExportSpec::CallsImport {
        name: "call".to_string(),
        ordinal: 1,
        import: 0,
    };
    write_file(&title, "mid.dll", &mid_dll(call, &[MISSING]));

    let output = run_title_with(&root, &title, &[STOP_ON_MISSING], "game.exe", &tmp);

    assert_stopped(
        &output,
        &["mid.dll called a missing function: xmem.dll XMemVirtualQuery"],
    );
}

#[test]
fn with_the_option_a_beside_dll_that_lacks_an_imported_export_is_not_started() {
    let root = fresh_dir("stop_on_missing", "lacks_export");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_file(
        &title,
        "game.exe",
        &program("mid.dll", &Import::Name("value")),
    );
    let without_value = library(&dll_spec(vec![export(Some("other"), 1, 1)], Vec::new()));
    write_file(&title, "mid.dll", &without_value);

    let output = run_title_with(&root, &title, &[STOP_ON_MISSING], "game.exe", &tmp);

    assert_not_started(&output, &["missing import mid.dll value"]);
}

#[test]
fn with_the_option_a_stop_in_a_dll_with_per_thread_data_leaves_no_helper_dll_behind() {
    // Per-thread data makes retax write a helper DLL into the run folder, and the stopped child has loaded it. The folder
    // must still be removed, which `run_title_with` checks.
    let root = fresh_dir("stop_on_missing", "helper_dll");
    let tmp = temp_folder(&root);
    let title = title_folder(&root);
    write_file(
        &title,
        "game.exe",
        &program("mid.dll", &Import::Name("call")),
    );
    let call = ExportSpec::CallsImport {
        name: "call".to_string(),
        ordinal: 1,
        import: 0,
    };
    let mut spec = dll_spec(vec![call], vec![names("xmem.dll", &[MISSING])]);
    spec.tls = Some(TlsSpec {
        template: vec![1; 8],
        callbacks: vec![EntrySpec::ReturnsZero],
    });
    write_file(&title, "mid.dll", &library(&spec));

    let output = run_title_with(&root, &title, &[STOP_ON_MISSING], "game.exe", &tmp);

    assert_stopped(
        &output,
        &["mid.dll called a missing function: xmem.dll XMemVirtualQuery"],
    );
}

#[test]
fn a_stop_is_recorded_when_stderr_cannot_be_written() {
    // The child's stderr is a file that is open for reading only, so each write to it fails. The stop must still be
    // recorded, and the child must end with the exit code of a stop, which is 4.
    let root = fresh_dir("stop_on_missing", "unwritable_stderr");
    let title = title_folder(&root);
    let game = write_file(
        &title,
        "game.exe",
        &program("xmem.dll", &Import::Name(MISSING)),
    );
    let run_folder = root.join("run");
    fs::create_dir(&run_folder).expect("create the run folder");
    let unwritable = File::open(&game).expect("open the program for reading");

    let output = Command::new(env!("CARGO_BIN_EXE_retax"))
        .arg("run-child")
        .arg(&run_folder)
        .arg(&game)
        .arg(STOP_ON_MISSING)
        .stderr(Stdio::from(unwritable))
        .output()
        .expect("run the child");

    assert_eq!(output.status.code(), Some(4), "{:?}", output.status);
    assert_eq!(
        fs::read_to_string(run_folder.join("status")).expect("read the status file"),
        "loaded\nstopped\n"
    );
}
