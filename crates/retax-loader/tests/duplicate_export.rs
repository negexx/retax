//! `Loaded::read_program_export` when two exports of the program have one name. The export table lists the first export
//! first, and the loader's table of names keeps the first export of each name, so the first export's code is the one read.
//!
//! A process holds one loaded program, so this file loads once, and its one test makes the check on that load. None of
//! the program's code is run.

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::path::Path;

use common::library::{EntrySpec, ExportSpec, LibrarySpec, library, offsets};
use common::program::put;
use retax_loader::load_with_libraries;

/// The code of the first export: `mov eax, 0x12345678; ret`.
const FIRST_VALUE: u32 = 0x1234_5678;
const FIRST_CODE: [u8; 6] = [0xB8, 0x78, 0x56, 0x34, 0x12, 0xC3];

/// A program with two exports, `f` and then `g`. The builder refuses two exports with one name, so the second export is
/// built as `g` and its name is changed to `f` in the file afterwards.
fn program() -> Vec<u8> {
    let spec = LibrarySpec {
        exports: vec![
            ExportSpec::Returns {
                name: Some("f".to_string()),
                ordinal: 1,
                value: FIRST_VALUE,
            },
            ExportSpec::Returns {
                name: Some("g".to_string()),
                ordinal: 2,
                value: 2,
            },
        ],
        imports: Vec::new(),
        entry: EntrySpec::ReturnsZero,
        tls: None,
        exceptions: false,
    };
    let mut bytes = library(&spec);
    // The name `g` with its NUL byte is in the file once, in the export name table.
    let places: Vec<usize> = bytes
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| *pair == b"g\0")
        .map(|(at, _)| at)
        .collect();
    assert_eq!(places.len(), 1, "the name g is in the file once");
    let at = *places.first().expect("the name g is in the file");
    put(&mut bytes, at, b"f");
    // The same file with the DLL flag cleared is a program.
    put(
        &mut bytes,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    bytes
}

#[test]
fn the_first_of_two_exports_with_one_name_is_the_one_read() {
    let bytes = program();
    let loaded = load_with_libraries(
        &bytes,
        &[],
        &mut |_| Ok(None),
        Path::new(env!("CARGO_TARGET_TMPDIR")),
    )
    .expect("the program loads");
    assert_eq!(
        loaded.read_program_export("f", FIRST_CODE.len()),
        Ok(Some(FIRST_CODE.to_vec())),
        "the export that comes first in the export table counts"
    );
}
