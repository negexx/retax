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

/// Runs `retax run` on `program` in a new folder `name`, with `case` as its case. Checks that the run left nothing in
/// the temp folder and did not change the title folder.
fn run_program_case(name: &str, program: &str, case: &str) -> Output {
    let (root, title, tmp) = xmem_title(name, program);
    let before = file_bytes(&title);
    let output = Command::new(env!("CARGO_BIN_EXE_retax"))
        .arg("run")
        .arg(title.join(program))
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

/// Runs `retax run` on `xmem_plain.exe` in a new folder `name`, with `case` as its case.
fn run_case(name: &str, case: &str) -> Output {
    run_program_case(name, "xmem_plain.exe", case)
}

/// Checks that the program returned `PASS` and that `retax run` printed no error.
fn assert_passed(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(output));
    assert_eq!(String::from_utf8_lossy(&output.stdout), PASSED);
    assert_eq!(stderr(output), "");
}

/// Checks a run that stopped at an address, which Windows picks, so only its form is checked. The first error line is
/// `before`, then hexadecimal digits, then ` is not understood`. The second is `program was stopped`. The exit code
/// is 1 and stdout is empty.
fn assert_stopped_at_an_address(output: &Output, before: &str) {
    let text = stderr(output);
    let (line, last) = text
        .split_once('\n')
        .expect("the run printed two error lines");
    let digits = line
        .strip_prefix(before)
        .and_then(|rest| rest.strip_suffix(" is not understood"));
    assert!(
        digits.is_some_and(|digits| {
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
        }),
        "the stop does not give an address: {line}"
    );
    assert_eq!(last, "error: program was stopped\n");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(output.status.code(), Some(1));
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
fn a_program_without_hooks_passes_all_its_checks() {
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

#[test]
fn a_console_flag_that_is_not_zero_stops_the_program() {
    let output = run_case("flags", "flags");

    assert_errors_then(
        &output,
        &["xmem.dll XMemVirtualAlloc: flags 0x1 is not understood"],
        "program was stopped",
    );
}

#[test]
fn a_type_that_retax_does_not_understand_stops_the_program() {
    let output = run_case("type", "type");

    assert_errors_then(
        &output,
        &["xmem.dll XMemVirtualAlloc: type 0x82000 is not understood"],
        "program was stopped",
    );
}

#[test]
fn a_protection_that_is_two_base_values_stops_the_program() {
    let output = run_case("protect", "protect");

    assert_errors_then(
        &output,
        &["xmem.dll XMemVirtualAlloc: protect 0x14 is not understood"],
        "program was stopped",
    );
}

#[test]
fn a_protection_that_mapped_pages_cannot_have_stops_at_the_reservation() {
    let output = run_case("map_protect", "map-protect");

    assert_errors_then(
        &output,
        &["xmem.dll XMemVirtualAlloc: protect 0x20 is not understood"],
        "program was stopped",
    );
}

#[test]
fn committing_inside_a_mappable_reservation_stops_the_program() {
    let output = run_case("commit_inside", "commit-inside");

    assert_stopped_at_an_address(&output, "error: xmem.dll XMemVirtualAlloc: address 0x");
}

#[test]
fn the_gpu_memory_program_passes_its_checks() {
    assert_passed(&run_xmem("gpu_memory", "gpu_memory.exe"));
}

#[test]
fn a_null_address_to_the_memory_setup_function_stops_the_program() {
    let output = run_program_case("gpu_memory_null", "gpu_memory.exe", "configure-null");

    assert_errors_then(
        &output,
        &["D3D12ConfigureVirtualMemoryX was passed a null address"],
        "program was stopped",
    );
}

#[test]
fn a_stray_byte_in_the_memory_setup_settings_stops_the_program() {
    let output = run_program_case("gpu_memory_byte", "gpu_memory.exe", "configure-byte");

    assert_errors_then(
        &output,
        &["D3D12ConfigureVirtualMemoryX: settings byte 8 is 0x1, which retax does not understand"],
        "program was stopped",
    );
}

#[test]
fn a_console_flag_that_is_not_listed_stops_the_program() {
    let output = run_program_case("gpu_memory_flags", "gpu_memory.exe", "unlisted-flags");

    assert_errors_then(
        &output,
        &["xmem.dll XMemVirtualAlloc: flags 0x2 is not understood"],
        "program was stopped",
    );
}

#[test]
fn a_large_page_type_without_commit_stops_the_program() {
    let output = run_program_case(
        "gpu_memory_large_reserve",
        "gpu_memory.exe",
        "large-reserve",
    );

    assert_errors_then(
        &output,
        &["xmem.dll XMemVirtualAlloc: type 0x20002000 is not understood"],
        "program was stopped",
    );
}

#[test]
fn a_large_page_type_without_reserve_stops_the_program() {
    let output = run_program_case("gpu_memory_large_commit", "gpu_memory.exe", "large-commit");

    assert_errors_then(
        &output,
        &["xmem.dll XMemVirtualAlloc: type 0x20001000 is not understood"],
        "program was stopped",
    );
}

#[test]
fn a_placeholder_type_stops_the_program() {
    let output = run_program_case("gpu_memory_placeholder", "gpu_memory.exe", "placeholder");

    assert_errors_then(
        &output,
        &["xmem.dll XMemVirtualAlloc: type 0x42000 is not understood"],
        "program was stopped",
    );
}

#[test]
fn graphics_access_bits_alone_stop_the_program() {
    let output = run_program_case("gpu_memory_graphics", "gpu_memory.exe", "graphics-only");

    assert_errors_then(
        &output,
        &["xmem.dll XMemVirtualAlloc: protect 0x2000 is not understood"],
        "program was stopped",
    );
}

#[test]
fn a_physical_page_flag_that_is_not_listed_stops_the_program() {
    let output = run_program_case(
        "gpu_memory_page_flags",
        "gpu_memory.exe",
        "unlisted-page-flags",
    );

    assert_errors_then(
        &output,
        &["xmem.dll XMemAllocatePhysicalPages: flags 0x480 is not understood"],
        "program was stopped",
    );
}
