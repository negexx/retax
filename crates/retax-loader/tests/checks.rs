//! The refusal checks and the entry point check, run on the fixture from `common::pe()`.

mod common;

use common::pe;
use retax_loader::{LoadError, MAX_IMAGE_SIZE, check_supported, entry_rva};
use retax_pe::{DataDirectory, ImportLibrary, PeFile, Relocation, RelocationBlock};

/// Changes one thing in a `PeFile`.
type Change = fn(&mut PeFile);

/// The result that `check_supported` gives when it refuses for `reason`.
fn refused(reason: &str) -> Result<(), LoadError> {
    Err(LoadError::Refused(reason.to_string()))
}

/// A delay-loaded import from `d.dll`, which the loader refuses.
fn delay_library() -> ImportLibrary {
    ImportLibrary {
        name: "d.dll".to_string(),
        address_table_rva: 0x2000,
        entries: Vec::new(),
    }
}

/// One relocation block for page 0x1000, with a single fixup of `kind`.
fn fixup(kind: u8) -> Vec<RelocationBlock> {
    vec![RelocationBlock {
        page_rva: 0x1000,
        entries: vec![Relocation { kind, offset: 0 }],
    }]
}

#[test]
fn a_supported_program_is_accepted() {
    assert_eq!(check_supported(&pe()), Ok(()));
}

#[test]
fn each_refusal_gives_its_exact_message() {
    // Each case changes one thing in `pe()`, so exactly one check fails.
    let cases: [(&str, Change); 11] = [
        ("the program is a DLL", |pe| pe.characteristics = 0x2022),
        ("the file is not an executable image", |pe| {
            pe.characteristics = 0x0020;
        }),
        ("the program has delay-loaded imports", |pe| {
            pe.delay_imports = vec![delay_library()];
        }),
        ("the program has no relocation information", |pe| {
            pe.characteristics = 0x0023;
        }),
        ("the program has no relocation information", |pe| {
            pe.data_directories.truncate(5);
        }),
        ("the program has no relocation information", |pe| {
            pe.data_directories[5].rva = 0;
        }),
        ("the program has no relocation information", |pe| {
            pe.data_directories[5].size = 0;
        }),
        ("unsupported relocation type 3", |pe| {
            pe.relocations = fixup(3);
        }),
        ("image size 0x0 is over the limit", |pe| {
            pe.size_of_image = 0;
        }),
        ("image size 0x40000001 is over the limit", |pe| {
            pe.size_of_image = 0x4000_0001;
        }),
        ("section alignment 0x800 is below the page size", |pe| {
            pe.section_alignment = 0x800;
        }),
    ];
    for (message, change) in cases {
        let mut pe = pe();
        change(&mut pe);
        assert_eq!(check_supported(&pe), refused(message), "{message}");
    }
}

#[test]
fn the_checks_run_in_order_and_stop_at_the_first_failure() {
    // Every check fails at once. Each step below repairs the first failing check, so the next
    // message names the next check.
    let mut pe = pe();
    pe.characteristics = 0x2001; // a DLL, with relocations stripped, that is not an executable
    pe.delay_imports = vec![delay_library()];
    pe.data_directories.truncate(5);
    pe.relocations = fixup(3);
    pe.size_of_image = 0;
    pe.section_alignment = 0x800;
    assert_eq!(check_supported(&pe), refused("the program is a DLL"));

    pe.characteristics = 0x0001;
    assert_eq!(
        check_supported(&pe),
        refused("the file is not an executable image")
    );

    pe.characteristics = 0x0003;
    assert_eq!(
        check_supported(&pe),
        refused("the program has delay-loaded imports")
    );

    pe.delay_imports.clear();
    assert_eq!(
        check_supported(&pe),
        refused("the program has no relocation information")
    );

    pe.characteristics = 0x0002;
    assert_eq!(
        check_supported(&pe),
        refused("the program has no relocation information")
    );

    pe.data_directories.push(DataDirectory {
        rva: 0x2800,
        size: 12,
    });
    assert_eq!(
        check_supported(&pe),
        refused("unsupported relocation type 3")
    );

    pe.relocations = fixup(10);
    assert_eq!(
        check_supported(&pe),
        refused("image size 0x0 is over the limit")
    );

    pe.size_of_image = 0x3000;
    assert_eq!(
        check_supported(&pe),
        refused("section alignment 0x800 is below the page size")
    );

    pe.section_alignment = 0x1000;
    assert_eq!(check_supported(&pe), Ok(()));
}

#[test]
fn the_size_limit_and_a_dir64_fixup_are_accepted() {
    let mut pe = pe();
    pe.size_of_image = MAX_IMAGE_SIZE;
    pe.relocations = fixup(10);
    assert_eq!(check_supported(&pe), Ok(()));
}

#[test]
fn the_entry_point_must_be_inside_the_image() {
    let mut pe = pe();
    assert_eq!(entry_rva(&pe), Ok(0x1000));

    pe.entry_point_rva = 0;
    assert_eq!(
        entry_rva(&pe),
        Err(LoadError::Refused(
            "the program has no entry point".to_string()
        ))
    );

    pe.entry_point_rva = 0x3000;
    assert_eq!(entry_rva(&pe), Err(LoadError::OutOfBounds("entry point")));

    pe.entry_point_rva = 0x2FFF;
    assert_eq!(entry_rva(&pe), Ok(0x2FFF));
}
