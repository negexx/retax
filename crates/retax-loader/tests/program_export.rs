//! `Loaded::read_program_export` reads an export of the loaded program from its memory, and refuses a name that points
//! nowhere. `Loaded::is_program_code` tells whether an address is in the program's own code.
//!
//! A process holds one loaded program, so this file loads once, and its one test makes every check on that load. None of
//! the program's code is run.

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::path::Path;

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, library, offsets};
use common::program::put;
use retax_loader::{LoadError, load_with_libraries};

/// What `f` returns, and its code: `mov eax, 0x12345678; ret`.
const F_VALUE: u32 = 0x1234_5678;
const F_CODE: [u8; 6] = [0xB8, 0x78, 0x56, 0x34, 0x12, 0xC3];
/// The RVAs of the two sections of a hand-made image.
const TEXT_RVA: u32 = 0x1000;
const RDATA_RVA: u32 = 0x2000;
/// The file offset of the `Characteristics` of the second section header, `.rdata`'s.
const RDATA_CHARACTERISTICS: usize = 0x170 + 36;

/// A program that exports `f` and the forwarder `g`, and imports `M` from `mid.dll`. Its `.rdata` has no access once it is
/// loaded, so that there is memory of the image that cannot be read.
fn program() -> Vec<u8> {
    let spec = LibrarySpec {
        exports: vec![
            ExportSpec::Returns {
                name: Some("f".to_string()),
                ordinal: 1,
                value: F_VALUE,
            },
            ExportSpec::Forwarder {
                name: "g".to_string(),
                ordinal: 2,
                target: "x.Func".to_string(),
            },
            // Two slots at RVA 0. The name `zq` becomes `f` below, so `f` has a second export after the real one.
            ExportSpec::Empty {
                name: "zq".to_string(),
                ordinal: 3,
            },
            ExportSpec::Empty {
                name: "h".to_string(),
                ordinal: 4,
            },
        ],
        imports: vec![(
            "mid.dll".to_string(),
            vec![ImportSpec::Name("M".to_string())],
        )],
        entry: EntrySpec::ReturnsZero,
        tls: None,
        exceptions: false,
    };
    let mut bytes = library(&spec);
    // The name `zq` is in the file once, in the export name table. Changing it to `f` gives `f` a second export, as
    // duplicate_export.rs does with `g`. The write puts `f` and its own NUL over `zq`; the NUL that ended `zq` stays
    // after them.
    let places: Vec<usize> = bytes
        .windows(3)
        .enumerate()
        .filter(|(_, window)| *window == b"zq\0")
        .map(|(at, _)| at)
        .collect();
    assert_eq!(places.len(), 1, "the name zq is in the file once");
    let at = *places.first().expect("the name zq is in the file");
    put(&mut bytes, at, b"f\0");
    // The same file with the DLL flag cleared is a program.
    put(
        &mut bytes,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    put(&mut bytes, RDATA_CHARACTERISTICS, &0u32.to_le_bytes());
    bytes
}

/// `mid.dll`, with the one export `M`.
fn mid() -> Vec<u8> {
    library(&LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("M".to_string()),
            ordinal: 1,
            value: 5,
        }],
        imports: Vec::new(),
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    })
}

/// `rva` or a size in an image, as a `usize`.
fn wide(value: u32) -> usize {
    usize::try_from(value).expect("a u32 fits in usize")
}

#[test]
fn a_loaded_programs_export_is_read_and_only_its_own_code_is_code() {
    let bytes = program();
    let pe = retax_pe::parse(&bytes).expect("the program parses");
    let f = pe
        .exports
        .iter()
        .flat_map(|table| &table.functions)
        .find(|function| function.names.iter().any(|name| name == "f"))
        .expect("the program exports f")
        .rva;

    let loaded = load_with_libraries(
        &bytes,
        &[],
        &mut |name| Ok((name == "mid.dll").then(mid)),
        Path::new(env!("CARGO_TARGET_TMPDIR")),
    )
    .expect("the program loads");
    let bases = loaded.module_bases();
    let [(_, dll), (_, base)] = bases.as_slice() else {
        panic!("a DLL and the program, not {bases:?}");
    };
    let (dll, base) = (*dll, *base);
    let read = |name: &str, len: usize| loaded.read_program_export(name, len);

    assert_eq!(read("f", F_CODE.len()), Ok(Some(F_CODE.to_vec())));
    assert_eq!(read("absent", 6), Ok(None));
    assert_eq!(
        read("M", 6),
        Ok(None),
        "an export of a DLL is not the program's"
    );
    assert_eq!(
        read("g", 6),
        Err(LoadError::Refused(
            "the export g is a forwarder".to_string()
        ))
    );
    assert_eq!(
        read("h", F_CODE.len()),
        Err(LoadError::Refused(
            "the export h points nowhere".to_string()
        ))
    );

    // Up to the end of `.text` can be read, and one byte more is in `.rdata`, which cannot.
    let to_rdata = wide(RDATA_RVA - f);
    assert_eq!(
        read("f", to_rdata).map(|found| found.map(|found| found.len())),
        Ok(Some(to_rdata))
    );
    let unreadable = Err(LoadError::Refused(
        "the export f is in memory that cannot be read".to_string(),
    ));
    assert_eq!(read("f", to_rdata + 1), unreadable);
    // Up to the end of the image is inside it, and one byte more is not.
    let to_end = wide(pe.size_of_image - f);
    assert_eq!(read("f", to_end), unreadable);
    let outside = Err(LoadError::OutOfBounds("export"));
    assert_eq!(read("f", to_end + 1), outside);
    assert_eq!(read("f", usize::MAX), outside);

    assert!(loaded.is_program_code(base + wide(f)), "f is code");
    for (address, what) in [
        (base, "a header"),
        (base + wide(RDATA_RVA), "data"),
        (base + wide(pe.size_of_image), "the end of the image"),
        (base - 1, "before the image"),
        (dll + wide(TEXT_RVA), "the code of a DLL"),
    ] {
        assert!(
            !loaded.is_program_code(address),
            "{what} is not the program's code"
        );
    }
}
