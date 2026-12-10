//! The load with `program_in_slot_zero` that succeeds. A process holds one loaded program, so this test has a process of
//! its own.

#![allow(clippy::expect_used, reason = "setup failures are test bugs")]

mod common;

use std::fs;
use std::path::Path;
use std::process;

use common::library::{EntrySpec, ExportSpec, LibrarySpec, TlsSpec, library};
use common::program::program;
use retax_loader::{LoadOptions, load_with_options};

#[test]
fn a_program_without_per_thread_data_is_at_its_preferred_base_and_its_dll_keeps_a_helper() {
    // The DLL that answers the program's one import. It has per-thread data of its own.
    let dll = library(&LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("Answer".to_string()),
            ordinal: 1,
            value: 7,
        }],
        imports: Vec::new(),
        entry: EntrySpec::None,
        tls: Some(TlsSpec {
            template: vec![0x5A; 16],
            callbacks: Vec::new(),
        }),
        exceptions: false,
    });
    let folder =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("slot-zero-load-{}", process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the test folder can be created");

    let loaded = load_with_options(
        &program(),
        &[],
        &mut |name| Ok((name == "standin.dll").then(|| dll.clone())),
        &folder,
        LoadOptions {
            program_in_slot_zero: true,
            ..LoadOptions::default()
        },
    )
    .expect("the program loads");

    assert_eq!(
        loaded.module_bases().last(),
        Some(&(String::new(), 0x1_4000_0000))
    );
    assert_eq!(
        fs::read_dir(&folder)
            .expect("the folder can be listed")
            .count(),
        1,
        "the DLL has its helper DLL"
    );
}
