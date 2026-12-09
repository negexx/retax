//! The refusal checks and the entry point check, run on the fixture from `common::pe()`.

mod common;

use common::pe;
use retax_loader::{
    LoadError, MAX_IMAGE_SIZE, check_library, check_supported, entry_rva, helper_dll,
    library_entry_rva,
};
use retax_pe::{
    DataDirectory, Export, Exports, ImportLibrary, PeError, PeFile, Relocation, RelocationBlock,
    parse,
};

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

/// `pe()` with the DLL flag set.
fn dll() -> PeFile {
    let mut pe = pe();
    pe.characteristics = 0x2022;
    pe
}

/// An export table with one function at `rva`, which no name selects.
fn export_at(rva: u32) -> Exports {
    Exports {
        name: "library.dll".to_string(),
        ordinal_base: 1,
        functions: vec![Export {
            ordinal: 1,
            rva,
            names: Vec::new(),
        }],
    }
}

#[test]
fn a_supported_program_is_accepted() {
    assert_eq!(check_supported(&pe()), Ok(()));
}

#[test]
fn each_refusal_gives_its_exact_message() {
    // Each case changes one thing in `pe()`, so exactly one check fails.
    let cases: [(&str, Change); 13] = [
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
        (
            "data directory 5 has an address or a size but not both",
            |pe| {
                pe.data_directories[5].rva = 0;
            },
        ),
        (
            "data directory 5 has an address or a size but not both",
            |pe| {
                pe.data_directories[5].size = 0;
            },
        ),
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
        ("the program has no headers size", |pe| {
            pe.size_of_headers = 0;
        }),
        (
            "the image size is not a multiple of the section alignment",
            |pe| {
                pe.size_of_image = 0x3001;
            },
        ),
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

#[test]
fn the_headers_and_image_size_checks_come_after_the_section_alignment_check() {
    // Each step repairs the first failing check, so the next message names the next check.
    let mut pe = pe();
    pe.section_alignment = 0x800;
    pe.size_of_headers = 0;
    pe.size_of_image = 0x3001;
    assert_eq!(
        check_supported(&pe),
        refused("section alignment 0x800 is below the page size")
    );

    pe.section_alignment = 0x1000;
    assert_eq!(
        check_supported(&pe),
        refused("the program has no headers size")
    );

    pe.size_of_headers = 0x200;
    assert_eq!(
        check_supported(&pe),
        refused("the image size is not a multiple of the section alignment")
    );

    pe.size_of_image = 0x3000;
    assert_eq!(check_supported(&pe), Ok(()));
}

#[test]
fn a_delay_import_directory_is_refused_even_when_no_delay_import_is_listed() {
    // A zero first descriptor lists no delay imports, but the directory still has an RVA and a size.
    let mut pe = pe();
    pe.data_directories[13] = DataDirectory {
        rva: 0x2900,
        size: 32,
    };
    assert_eq!(
        check_supported(&pe),
        refused("the program has delay-loaded imports")
    );
}

#[test]
fn a_table_with_only_an_rva_or_only_a_size_is_refused() {
    let rva_only = DataDirectory {
        rva: 0x2800,
        size: 0,
    };
    let size_only = DataDirectory { rva: 0, size: 12 };
    for index in [1, 3, 5, 9, 13] {
        for dir in [rva_only, size_only] {
            let mut pe = pe();
            pe.data_directories[index] = dir;
            assert_eq!(
                check_supported(&pe),
                refused(&format!(
                    "data directory {index} has an address or a size but not both"
                )),
                "directory {index} set to {dir:?}"
            );
        }
    }
}

#[test]
fn a_program_whose_other_tables_are_complete_is_accepted() {
    let mut pe = pe();
    pe.data_directories[1] = DataDirectory {
        rva: 0x2100,
        size: 40,
    };
    pe.data_directories[3] = DataDirectory {
        rva: 0x2400,
        size: 24,
    };
    pe.data_directories[9] = DataDirectory {
        rva: 0x2600,
        size: 40,
    };
    assert_eq!(check_supported(&pe), Ok(()));
}

#[test]
fn a_relocation_directory_with_no_fixups_is_refused() {
    // The parser drops padding entries and empty blocks, so a directory that holds only those has no
    // fixups to list.
    let mut pe = pe();
    pe.relocations = Vec::new();
    assert_eq!(
        check_supported(&pe),
        refused("the program has no relocation information")
    );
}

#[test]
fn a_parsed_delay_directory_with_a_zero_first_descriptor_is_refused() {
    // The helper DLL sets the DLL bit, so the test clears it (Characteristics at 0x56) for the check to
    // reach the delay-import test. Data directory 13 is at 0x130. Its RVA 0x1040 starts the template,
    // which is all zero, so the first descriptor is zero. A 64-byte template makes .data's VirtualSize
    // 0x94, so the 32-byte descriptor lies inside it.
    let mut bytes = helper_dll(&[0u8; 64], 0).expect("a 64-byte zero template is accepted");
    bytes[0x56..0x58].copy_from_slice(&0x0022u16.to_le_bytes());
    bytes[0x130..0x134].copy_from_slice(&0x1040u32.to_le_bytes());
    bytes[0x134..0x138].copy_from_slice(&20u32.to_le_bytes());
    let pe = parse(&bytes).expect("the patched helper DLL parses");
    assert!(pe.delay_imports.is_empty(), "the first descriptor is zero");
    assert_eq!(
        check_supported(&pe),
        refused("the program has delay-loaded imports")
    );
}

#[test]
fn a_dll_is_accepted() {
    assert_eq!(check_library(&dll()), Ok(()));
}

#[test]
fn a_program_is_refused_as_a_library_and_a_dll_as_a_program() {
    assert_eq!(check_library(&pe()), refused("the file is not a DLL"));
    assert_eq!(check_supported(&dll()), refused("the program is a DLL"));
}

#[test]
fn a_dll_gets_the_same_text_as_a_program_for_each_shared_refusal() {
    // Each case changes one thing, as `each_refusal_gives_its_exact_message` does. The DLL flag is set
    // after the change, so only the shared check fails.
    let cases: [(&str, Change); 5] = [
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
            pe.relocations = Vec::new();
        }),
        ("unsupported relocation type 3", |pe| {
            pe.relocations = fixup(3);
        }),
    ];
    for (message, change) in cases {
        let mut program = pe();
        change(&mut program);
        let mut library = pe();
        change(&mut library);
        library.characteristics |= 0x2000;
        assert_eq!(check_library(&library), refused(message), "{message}");
        assert_eq!(
            check_library(&library),
            check_supported(&program),
            "{message}"
        );
    }
}

#[test]
fn the_library_checks_run_in_order_after_the_dll_flag() {
    // Each step repairs the first failing check, so the next message names the next check.
    let mut library = dll();
    library.delay_imports = vec![delay_library()];
    library.relocations = fixup(3);
    library.exports = Some(export_at(0x3000));
    assert_eq!(
        check_library(&library),
        refused("the program has delay-loaded imports")
    );

    library.delay_imports.clear();
    assert_eq!(
        check_library(&library),
        refused("unsupported relocation type 3")
    );

    library.relocations = fixup(10);
    assert_eq!(
        check_library(&library),
        Err(LoadError::OutOfBounds("export"))
    );

    library.characteristics = 0x0022;
    assert_eq!(check_library(&library), refused("the file is not a DLL"));
}

#[test]
fn a_built_dll_is_accepted_after_parsing() {
    // `helper_dll` writes relocations, a TLS directory and an empty import table, and no exports.
    let bytes = helper_dll(&[0u8; 64], 0).expect("a 64-byte zero template is accepted");
    let pe = parse(&bytes).expect("the helper DLL parses");
    assert_eq!(check_library(&pe), Ok(()));
}

#[test]
fn a_dll_that_is_not_x64_is_refused_by_the_parser() {
    // The machine type follows the PE signature at 0x40, so it is at 0x44.
    let mut bytes = helper_dll(&[0u8; 64], 0).expect("a 64-byte zero template is accepted");
    bytes[0x44..0x46].copy_from_slice(&0x014Cu16.to_le_bytes());
    assert_eq!(parse(&bytes), Err(PeError::UnsupportedMachine(0x014C)));
}

#[test]
fn an_export_outside_the_image_is_refused() {
    // SizeOfImage is 0x3000, and this library has no export directory, so no RVA is a forwarder.
    let mut library = dll();
    library.exports = Some(export_at(0x3000));
    assert_eq!(
        check_library(&library),
        Err(LoadError::OutOfBounds("export"))
    );

    library.exports = Some(export_at(0x8000));
    assert_eq!(
        check_library(&library),
        Err(LoadError::OutOfBounds("export"))
    );
}

#[test]
fn a_forwarder_inside_the_export_directory_is_accepted() {
    // An export whose RVA lies inside the export directory is a forwarder, and is accepted even at or
    // past SizeOfImage. The directory runs from 0x2F00 to 0x3100, so 0x3000 is inside it and 0x3100 is
    // not: the end is exclusive.
    let mut library = dll();
    library.data_directories[0] = DataDirectory {
        rva: 0x2F00,
        size: 0x200,
    };
    library.exports = Some(export_at(0x3000));
    assert_eq!(check_library(&library), Ok(()));

    library.exports = Some(export_at(0x3100));
    assert_eq!(
        check_library(&library),
        Err(LoadError::OutOfBounds("export"))
    );
}

#[test]
fn the_library_entry_point_is_optional_and_must_be_inside_the_image() {
    let mut library = dll();
    library.entry_point_rva = 0;
    assert_eq!(library_entry_rva(&library), Ok(None));

    library.entry_point_rva = 0x1000;
    assert_eq!(library_entry_rva(&library), Ok(Some(0x1000)));

    library.entry_point_rva = 0x2FFF;
    assert_eq!(library_entry_rva(&library), Ok(Some(0x2FFF)));

    library.entry_point_rva = 0x3000;
    assert_eq!(
        library_entry_rva(&library),
        Err(LoadError::OutOfBounds("entry point"))
    );

    library.entry_point_rva = 0x4000;
    assert_eq!(
        library_entry_rva(&library),
        Err(LoadError::OutOfBounds("entry point"))
    );
}
