//! The host program, written by `host_exe` and started for real. Each test starts the host as a child process, after
//! `quiet_crash_dialogs`, and waits for it with a time limit. A host that fails then shows as an exit code or a panic,
//! not as a hang or an error dialog.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "the helpers are not test functions, so clippy.toml's test allowances do not cover them; a failed setup should stop the test"
)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::thread;
use std::time::{Duration, Instant};

use common::library::{EntrySpec, ExportSpec, LibrarySpec, library};
use common::program::{program, program_with_thread_routine, put};
use common::titles;
use retax_loader::{
    HOST_EXPORT, HOST_LOAD_FAILED, TlsPlan, host_exe, program_tls, quiet_crash_dialogs,
};
use retax_pe::parse;

/// How long a host may run before the test gives up on it.
const WAIT: Duration = Duration::from_secs(10);

#[test]
fn program_tls_gives_the_template_and_index_of_a_program_with_per_thread_data() {
    let mut bytes = program_with_thread_routine(0x1_4000_1010);
    // The directory's end is 0x20 bytes past its start, so the template is the 32 bytes at RVA 0x1A0 of the header page.
    put(&mut bytes, 0x1A8, &0x1_4000_01C0u64.to_le_bytes());

    let plan = program_tls(&bytes)
        .expect("the program is planned")
        .expect("the program has per-thread data");
    assert_eq!(plan.template, bytes[0x1A0..0x1C0].to_vec());
    assert_eq!(plan.index_rva, 0x1C8, "the index slot is at RVA 0x1C8");
    assert_eq!(plan.callback_rvas, vec![0x1010], "the one thread routine");
    assert_eq!(plan.characteristics, 0);
}

#[test]
fn program_tls_of_a_program_without_per_thread_data_is_none() {
    assert_eq!(
        program_tls(&program()).expect("the program is planned"),
        None
    );
}

#[test]
fn program_tls_reads_the_per_thread_data_of_a_built_test_title() {
    let bytes = fs::read(titles::built().join("basic.exe")).expect("the test title is built");
    let directory = parse(&bytes)
        .expect("basic.exe parses")
        .tls
        .expect("basic.exe has per-thread data");

    let plan = program_tls(&bytes)
        .expect("basic.exe is planned")
        .expect("basic.exe has per-thread data");
    let len = directory.raw_data_end_va - directory.raw_data_start_va
        + u64::from(directory.size_of_zero_fill);
    assert_eq!(
        plan.template.len(),
        usize::try_from(len).expect("the data fits in memory"),
        "the template is the data and its zero fill"
    );
    assert_eq!(
        plan.characteristics, directory.characteristics,
        "the characteristics are the directory's"
    );
}

#[test]
fn the_host_calls_the_export_of_a_dll_in_a_non_ascii_folder_and_exits_with_its_result() {
    for (case, plan) in [("without", None), ("with", Some(plan_with(64)))] {
        let root = fresh_dir(&format!("result-{case}"));
        let dll = write_dll(&root.join("dll-ü"), &dll_exporting(HOST_EXPORT, 0x2A));
        let host = write_host(&root, plan.as_ref(), &dll);
        assert_eq!(
            run_host(&host),
            Some(0x2A),
            "the host exits with the export's result, {case} per-thread data"
        );
    }
}

#[test]
fn a_missing_dll_gives_the_load_failed_exit_code() {
    let root = fresh_dir("missing");
    let host = write_host(&root, None, &root.join("dll-ü").join("retax_child.dll"));
    assert_eq!(run_host(&host), Some(load_failed()));
}

#[test]
fn a_dll_without_the_export_gives_the_load_failed_exit_code() {
    let root = fresh_dir("no-export");
    let dll = write_dll(
        &root.join("dll-ü"),
        &dll_exporting("some_other_export", 0x2A),
    );
    let host = write_host(&root, None, &dll);
    assert_eq!(run_host(&host), Some(load_failed()));
}

/// A plan whose data is the bytes 1 to `len`, with the characteristics that the tests use.
fn plan_with(len: u8) -> TlsPlan {
    TlsPlan {
        template: (1..=len).collect(),
        index_rva: 0x1C8,
        callback_rvas: Vec::new(),
        characteristics: 0,
    }
}

/// A DLL with no imports and no entry point, whose one export `name` returns `value`.
fn dll_exporting(name: &str, value: u32) -> Vec<u8> {
    library(&LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some(name.to_string()),
            ordinal: 1,
            value,
        }],
        imports: Vec::new(),
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    })
}

/// The exit code that a host gives when it cannot load its DLL.
fn load_failed() -> i32 {
    i32::try_from(HOST_LOAD_FAILED).expect("the code is small")
}

/// A new, empty folder under this test target's temp folder.
fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("host-{name}-{}", process::id()));
    fs::create_dir_all(&dir).expect("the test folder can be created");
    dir
}

/// Writes `bytes` as `retax_child.dll` in `folder`, creating the folder, and gives the file's path.
fn write_dll(folder: &Path, bytes: &[u8]) -> PathBuf {
    fs::create_dir_all(folder).expect("the DLL folder can be created");
    let path = folder.join("retax_child.dll");
    fs::write(&path, bytes).expect("the DLL can be written");
    path
}

/// Writes the host for `plan` and `dll` as `host.exe` in `folder`, and gives its path.
fn write_host(folder: &Path, plan: Option<&TlsPlan>, dll: &Path) -> PathBuf {
    let bytes = host_exe(plan, dll).expect("the host is written");
    let path = folder.join("host.exe");
    fs::write(&path, bytes).expect("the host can be written");
    path
}

/// Starts `host` after making the error mode quiet, and gives its exit code. A host that does not exit within `WAIT`
/// is stopped, and the test fails.
fn run_host(host: &Path) -> Option<i32> {
    quiet_crash_dialogs();
    let mut child = Command::new(host).spawn().expect("the host starts");
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("the host can be polled") {
            return status.code();
        }
        if start.elapsed() >= WAIT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the host did not exit within {WAIT:?}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}
