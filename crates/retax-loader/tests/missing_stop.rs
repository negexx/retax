//! `load_with_options` with `stop_on_missing`: an import that nothing answers gets a stand-in, and a call to it passes
//! the stand-in's message to the stop function.
//!
//! A process holds one loaded program, and a stop ends the process, so each case runs this binary again as a child
//! process (`--exact child`).

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::env;
use std::path::Path;
use std::process::Command;

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, library, offsets};
use common::program::put;
use retax_loader::{LoadError, LoadOptions, end_now, load_with_libraries, load_with_options};

/// The variable that names the case of the `child` test, and makes it do its work.
const CASE_VAR: &str = "RETAX_MISSING_STOP_CASE";
/// The code that the stop function ends the child with.
const STOP_CODE: u32 = 9;
/// What the stop function prints before the message.
const STOPPED: &str = "stopped: ";
/// What the child prints before the number that the program returns.
const RETURNED: &str = "returned ";
/// What `M` of `mid.dll` returns, in the case where it calls nothing.
const M_VALUE: u32 = 5;

fn stop(message: &str) -> ! {
    println!("{STOPPED}{message}");
    end_now(STOP_CODE);
}

fn name(import: &str) -> ImportSpec {
    ImportSpec::Name(import.to_string())
}

/// A program with these imports, whose entry point jumps to the import with the flat index `jump`.
fn program(imports: Vec<(&str, Vec<ImportSpec>)>, jump: usize) -> Vec<u8> {
    let spec = LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("P".to_string()),
            ordinal: 1,
            value: 1,
        }],
        imports: imports
            .into_iter()
            .map(|(library, entries)| (library.to_string(), entries))
            .collect(),
        entry: EntrySpec::JumpsToImport(jump),
        tls: None,
        exceptions: false,
    };
    let mut bytes = library(&spec);
    // The same file with the DLL flag cleared is a program.
    put(
        &mut bytes,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    bytes
}

/// `mid.dll`, whose export `M` is `export`, and which imports `entries` from `x.dll`.
fn mid(export: ExportSpec, entries: Vec<ImportSpec>) -> Vec<u8> {
    library(&LibrarySpec {
        exports: vec![export],
        imports: vec![("x.dll".to_string(), entries)],
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    })
}

/// `M` of `mid.dll`, which calls the import with the flat index `import` of `mid.dll`.
fn m_calls(import: usize) -> ExportSpec {
    ExportSpec::CallsImport {
        name: "M".to_string(),
        ordinal: 1,
        import,
    }
}

/// The program of a case, and `mid.dll` if the case has one. Nothing answers an import of `standin.dll` or `x.dll`.
#[allow(clippy::panic, reason = "an unknown case is a bug in this file")]
fn files(case: &str) -> (Vec<u8>, Option<Vec<u8>>) {
    let two_ordinals = || vec![ImportSpec::Ordinal(2), ImportSpec::Ordinal(3)];
    let both = |jump| {
        program(
            vec![
                ("mid.dll", vec![name("M")]),
                ("standin.dll", vec![name("Answer")]),
            ],
            jump,
        )
    };
    match case {
        // The stand-ins are `Other`, then `Answer`.
        "program" => (
            program(
                vec![("standin.dll", vec![name("Other"), name("Answer")])],
                1,
            ),
            None,
        ),
        // The stand-ins are ordinal 2, then ordinal 3.
        "dll" => (
            program(vec![("mid.dll", vec![name("M")])], 0),
            Some(mid(m_calls(1), two_ordinals())),
        ),
        // The stand-ins of `mid.dll` come first, so the program's `Answer` is the third.
        "after-dll" => (both(1), Some(mid(m_calls(1), two_ordinals()))),
        "never" => (
            both(0),
            Some(mid(
                ExportSpec::Returns {
                    name: Some("M".to_string()),
                    ordinal: 1,
                    value: M_VALUE,
                },
                two_ordinals(),
            )),
        ),
        other => panic!("there is no case {other}"),
    }
}

/// Runs the case `case` in a child process. Gives its exit code, and the lines that it printed.
fn run_child(case: &str) -> (Option<i32>, String) {
    let output = Command::new(env::current_exe().expect("the test binary has a path"))
        .args(["--exact", "child", "--nocapture"])
        .env(CASE_VAR, case)
        .output()
        .expect("the child process starts");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    (output.status.code(), format!("{stdout}{stderr}"))
}

/// Whether a line of `printed` ends with `wanted`. The test harness may write on the same line before it.
fn printed(printed: &str, wanted: &str) -> bool {
    printed.lines().any(|line| line.ends_with(wanted))
}

/// Runs `case` and checks that its program was stopped with `message`.
fn assert_stopped(case: &str, message: &str) {
    let (code, output) = run_child(case);
    assert_eq!(
        code,
        i32::try_from(STOP_CODE).ok(),
        "the child printed:\n{output}"
    );
    assert!(
        printed(&output, &format!("{STOPPED}{message}")),
        "the child printed:\n{output}"
    );
}

#[test]
fn a_program_that_calls_a_missing_function_is_stopped_with_its_name() {
    assert_stopped(
        "program",
        "the program called a missing function: standin.dll Answer",
    );
}

#[test]
fn a_dll_that_calls_a_missing_ordinal_is_stopped_with_the_dll_named() {
    assert_stopped("dll", "mid.dll called a missing function: x.dll ordinal 3");
}

#[test]
fn a_stand_in_of_the_program_is_numbered_after_those_of_a_dll() {
    assert_stopped(
        "after-dll",
        "the program called a missing function: standin.dll Answer",
    );
}

#[test]
fn a_missing_function_that_is_never_called_does_not_stop_the_program() {
    let (code, output) = run_child("never");
    assert_eq!(code, Some(0), "the child printed:\n{output}");
    assert!(
        printed(&output, &format!("{RETURNED}{M_VALUE}")),
        "the child printed:\n{output}"
    );
    assert!(!output.contains(STOPPED), "the child printed:\n{output}");
}

#[test]
fn without_the_option_a_program_with_a_missing_function_is_refused() {
    // A refused load gives the process back, and no other test of this process loads.
    let (program, _) = files("program");
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let refused = LoadError::MissingImports(vec![
        "standin.dll Other".to_string(),
        "standin.dll Answer".to_string(),
    ]);
    let error = load_with_libraries(&program, &[], &mut |_| Ok(None), folder)
        .expect_err("nothing answers the imports");
    assert_eq!(error, refused);
    let error = load_with_options(
        &program,
        &[],
        &mut |_| Ok(None),
        folder,
        LoadOptions::default(),
    )
    .expect_err("the default options give no stand-ins");
    assert_eq!(error, refused);
}

/// The work of the child process. It is a test only because the parent runs this binary again with `--exact child`. With
/// no `CASE_VAR` in the environment it does nothing, so a normal run of this file passes it at once.
#[test]
fn child() {
    let Ok(case) = env::var(CASE_VAR) else {
        return;
    };
    let (program, mid) = files(&case);
    let loaded = load_with_options(
        &program,
        &[],
        &mut |library| Ok(mid.clone().filter(|_| library == "mid.dll")),
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        LoadOptions {
            stop_on_missing: Some(stop),
            ..LoadOptions::default()
        },
    )
    .expect("the program loads with stand-ins");
    // SAFETY: the program and `mid.dll` are hand-made stubs with no thread routines. The entry point jumps through an
    // import slot to a stub of `mid.dll`, which returns a number or jumps through a slot again, or to a stand-in, which
    // calls `stop`, and that ends this process. The process is expendable.
    let result = unsafe { loaded.run() }.expect("the program runs");
    println!("{RETURNED}{result}");
}
