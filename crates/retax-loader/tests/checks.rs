//! The refusal checks and the entry point check, run on the fixture from `common::pe()`, and the test of the DLL builder
//! in `common::library`, whose DLLs the library checks accept.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the helpers that read the built DLL are not test functions, so clippy.toml's test allowances miss them; a bad offset is a bug in the builder"
)]

mod common;

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, TlsSpec, library, offsets};
use common::pe;
use common::program::put;
use retax_loader::{
    LoadError, MAX_IMAGE_SIZE, TlsPlan, check_library, check_supported, entry_rva, exception_table,
    helper_dll, layout, library_entry_rva, protection_plan, relocate, tls_plan,
};
use retax_pe::{
    DataDirectory, Export, Exports, ImportEntry, ImportLibrary, PeError, PeFile, Relocation,
    RelocationBlock, parse,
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
        empty_names: Vec::new(),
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

/// The `N` bytes at file offset `at`.
fn read<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    bytes[at..at + N]
        .try_into()
        .expect("the field lies inside the file")
}

/// The file offset of `rva`, which must lie inside a section's span. The builder pads each section's raw data to the file
/// alignment, so the raw data covers the whole span.
fn file_offset(pe: &PeFile, rva: u32) -> usize {
    let section = pe
        .sections
        .iter()
        .find(|section| {
            rva >= section.virtual_address && rva - section.virtual_address < section.virtual_size
        })
        .expect("the RVA lies in a section");
    usize::try_from(section.raw_offset + (rva - section.virtual_address))
        .expect("a u32 fits in usize")
}

/// The text at file offset `at`, up to its NUL byte.
fn text_at(bytes: &[u8], at: usize) -> String {
    let len = bytes[at..]
        .iter()
        .position(|&byte| byte == 0)
        .expect("the text ends with a NUL byte");
    String::from_utf8(bytes[at..at + len].to_vec()).expect("the text is UTF-8")
}

/// The RVA of the slot that the stub at `rva` jumps through. The stub must be `jmp [rip+disp32]`, and the displacement
/// counts from the end of its six bytes.
fn jump_slot(bytes: &[u8], pe: &PeFile, rva: u32) -> u32 {
    let at = file_offset(pe, rva);
    assert_eq!(
        bytes[at..at + 2],
        [0xFF, 0x25],
        "the stub at {rva:#x} is a jump through memory"
    );
    let displacement = i32::from_le_bytes(read(bytes, at + 2));
    u32::try_from(i64::from(rva) + 6 + i64::from(displacement)).expect("the slot is in the image")
}

/// The `N` bytes of the export with `ordinal`, from its first byte on.
fn export_code<const N: usize>(bytes: &[u8], pe: &PeFile, ordinal: u32) -> [u8; N] {
    let exports = pe.exports.as_ref().expect("the DLL has exports");
    let export = exports
        .functions
        .iter()
        .find(|export| export.ordinal == ordinal)
        .expect("the export exists");
    read(bytes, file_offset(pe, export.rva))
}

/// A DLL spec with every kind of export and import. Its exports are in neither ordinal nor name order, ordinal 3 has no
/// export, and ordinal 4 has no name. Its four imports are two by name from `one.dll` and two by ordinal from `two.dll`,
/// so the import with flat index 2 is the first one of the second library.
fn mixed_spec() -> LibrarySpec {
    let named = |name: &str| ImportSpec::Name(name.to_string());
    LibrarySpec {
        exports: vec![
            ExportSpec::CallsImport {
                name: "Calls".to_string(),
                ordinal: 7,
                import: 2,
            },
            ExportSpec::Forwarder {
                name: "Mid".to_string(),
                ordinal: 5,
                target: "other.Target".to_string(),
            },
            ExportSpec::Returns {
                name: None,
                ordinal: 4,
                value: 9,
            },
            ExportSpec::Returns {
                name: Some("Zulu".to_string()),
                ordinal: 1,
                value: 0x1234_5678,
            },
            ExportSpec::Faults {
                name: "Alpha".to_string(),
                ordinal: 2,
            },
        ],
        imports: vec![
            ("one.dll".to_string(), vec![named("First"), named("Second")]),
            (
                "two.dll".to_string(),
                vec![ImportSpec::Ordinal(3), ImportSpec::Ordinal(9)],
            ),
        ],
        entry: EntrySpec::JumpsToImport(0),
        tls: None,
        exceptions: false,
    }
}

#[test]
fn a_built_dll_has_the_exports_and_imports_of_its_spec_and_is_accepted() {
    let bytes = library(&mixed_spec());
    let pe = parse(&bytes).expect("the built DLL parses");
    assert_eq!(pe.machine, 0x8664);
    assert_eq!(pe.characteristics, 0x2022);

    // Each name selects its own ordinal, in spite of the order of the spec, and the gap at ordinal 3 lists nothing.
    let exports = pe
        .exports
        .as_ref()
        .expect("the DLL has an export directory");
    assert_eq!(exports.ordinal_base, 1);
    let listed: Vec<(u32, Vec<&str>)> = exports
        .functions
        .iter()
        .map(|export| {
            (
                export.ordinal,
                export.names.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (1, vec!["Zulu"]),
            (2, vec!["Alpha"]),
            (4, vec![]),
            (5, vec!["Mid"]),
            (7, vec!["Calls"])
        ]
    );

    // Code is in `.text`. The forwarder lies in the export directory, and its text there is the target.
    let text = pe
        .sections
        .iter()
        .find(|section| section.name == ".text")
        .expect("the DLL has a .text section");
    let in_text =
        |rva: u32| (text.virtual_address..text.virtual_address + text.virtual_size).contains(&rva);
    let directory = pe.data_directories[0];
    let in_directory = |rva: u32| (directory.rva..directory.rva + directory.size).contains(&rva);
    for export in &exports.functions {
        assert!(
            export.rva < pe.size_of_image,
            "ordinal {} is in the image",
            export.ordinal
        );
        if export.ordinal == 5 {
            assert!(
                in_directory(export.rva),
                "the forwarder is in the directory"
            );
            assert_eq!(
                text_at(&bytes, file_offset(&pe, export.rva)),
                "other.Target"
            );
        } else {
            assert!(in_text(export.rva), "ordinal {} is code", export.ordinal);
            assert!(
                !in_directory(export.rva),
                "ordinal {} is code",
                export.ordinal
            );
        }
    }

    // The imports, library by library and entry by entry, in the order of the spec.
    let hinted = |name: &str| ImportEntry::Name {
        hint: 0,
        name: name.to_string(),
    };
    assert_eq!(pe.imports.len(), 2);
    assert_eq!(pe.imports[0].name, "one.dll");
    assert_eq!(pe.imports[0].entries, [hinted("First"), hinted("Second")]);
    assert_eq!(pe.imports[1].name, "two.dll");
    assert_eq!(
        pe.imports[1].entries,
        [ImportEntry::Ordinal(3), ImportEntry::Ordinal(9)]
    );

    // One DIR64 fixup, on a stored pointer that holds the preferred address of code in the image.
    assert_eq!(pe.relocations.len(), 1);
    let block = &pe.relocations[0];
    assert_eq!(block.entries.len(), 1);
    assert_eq!(block.entries[0].kind, 10);
    let pointer_rva = block.page_rva + u32::from(block.entries[0].offset);
    let stored = u64::from_le_bytes(read(&bytes, file_offset(&pe, pointer_rva)));
    assert!(stored >= pe.image_base, "the pointer is a virtual address");
    assert!(in_text(
        u32::try_from(stored - pe.image_base).expect("the pointer is in the image")
    ));

    assert_ne!(pe.entry_point_rva, 0);
    assert_eq!(library_entry_rva(&pe), Ok(Some(pe.entry_point_rva)));
    assert_eq!(check_library(&pe), Ok(()));
}

#[test]
fn a_dll_with_no_entry_point_and_nothing_else_is_accepted() {
    let spec = LibrarySpec {
        exports: Vec::new(),
        imports: Vec::new(),
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    };
    let pe = parse(&library(&spec)).expect("the built DLL parses");
    assert_eq!(pe.entry_point_rva, 0);
    assert_eq!(library_entry_rva(&pe), Ok(None));
    assert!(pe.imports.is_empty(), "the DLL imports nothing");
    let exports = pe
        .exports
        .as_ref()
        .expect("the DLL has an export directory");
    assert!(exports.functions.is_empty(), "the DLL exports nothing");
    assert_eq!(check_library(&pe), Ok(()));
}

#[test]
fn each_stub_is_the_instruction_that_its_spec_names() {
    let bytes = library(&mixed_spec());
    let pe = parse(&bytes).expect("the built DLL parses");
    // `mov eax, 0x12345678; ret`, `ud2` and `mov eax, 9; ret`.
    assert_eq!(
        export_code::<6>(&bytes, &pe, 1),
        [0xB8, 0x78, 0x56, 0x34, 0x12, 0xC3]
    );
    assert_eq!(export_code::<2>(&bytes, &pe, 2), [0x0F, 0x0B]);
    assert_eq!(export_code::<6>(&bytes, &pe, 4), [0xB8, 9, 0, 0, 0, 0xC3]);

    // `xor eax, eax; ret`
    let spec = LibrarySpec {
        exports: Vec::new(),
        imports: Vec::new(),
        entry: EntrySpec::ReturnsZero,
        tls: None,
        exceptions: false,
    };
    let bytes = library(&spec);
    let pe = parse(&bytes).expect("the built DLL parses");
    let at = file_offset(&pe, pe.entry_point_rva);
    assert_eq!(read::<3>(&bytes, at), [0x31, 0xC0, 0xC3]);
}

#[test]
fn a_jump_goes_through_the_slot_of_the_import_with_that_flat_index() {
    // One export for each import, and the entry on the last one.
    let mut spec = mixed_spec();
    spec.exports = (1..=4_u16)
        .zip(0_usize..)
        .map(|(ordinal, import)| ExportSpec::CallsImport {
            name: format!("Calls{ordinal}"),
            ordinal,
            import,
        })
        .collect();
    spec.entry = EntrySpec::JumpsToImport(3);
    let bytes = library(&spec);
    let pe = parse(&bytes).expect("the built DLL parses");

    // The slots in spec order: eight bytes apart in one library's address table, and the next library's table after it.
    let slots: Vec<u32> = pe
        .imports
        .iter()
        .flat_map(|library| {
            (0..u32::try_from(library.entries.len()).expect("a small count"))
                .map(|index| library.address_table_rva + 8 * index)
        })
        .collect();
    assert_eq!(slots.len(), 4);
    for (index, slot) in slots.iter().enumerate() {
        assert_eq!(slots.iter().filter(|other| *other == slot).count(), 1);
        let ordinal = u32::try_from(index + 1).expect("a small ordinal");
        let exports = pe.exports.as_ref().expect("the DLL has exports");
        let rva = exports.functions[index].rva;
        assert_eq!(exports.functions[index].ordinal, ordinal);
        assert_eq!(jump_slot(&bytes, &pe, rva), *slot, "export {ordinal}");
    }
    assert_eq!(jump_slot(&bytes, &pe, pe.entry_point_rva), slots[3]);
}

#[test]
fn each_offset_reaches_the_field_that_a_test_patches() {
    let spec = mixed_spec();
    let bytes = library(&spec);
    let offsets = offsets(&spec);
    let pe = parse(&bytes).expect("the built DLL parses");
    let patched = |at: usize, value: &[u8]| {
        let mut copy = bytes.clone();
        put(&mut copy, at, value);
        copy
    };

    assert_eq!(
        parse(&patched(offsets.machine, &0x014Cu16.to_le_bytes())),
        Err(PeError::UnsupportedMachine(0x014C))
    );

    let not_a_dll = patched(offsets.characteristics, &0x0022u16.to_le_bytes());
    assert_eq!(
        check_library(&parse(&not_a_dll).expect("the patched DLL parses")),
        refused("the file is not a DLL")
    );

    // The first fixup is a DIR64 fixup, and becomes type 3.
    let fixup = u16::from_le_bytes(read(&bytes, offsets.relocation_entry));
    assert_eq!(fixup >> 12, 10);
    let type_3 = patched(
        offsets.relocation_entry,
        &((3 << 12) | (fixup & 0x0FFF)).to_le_bytes(),
    );
    assert_eq!(
        check_library(&parse(&type_3).expect("the patched DLL parses")),
        refused("unsupported relocation type 3")
    );

    // Directory 13 is the delay-import table. RVA 0x1E0 is in the zero padding of the headers, so its first descriptor is
    // zero and the table parses as empty.
    let mut delayed = patched(offsets.directory_13_rva, &0x1E0u32.to_le_bytes());
    put(
        &mut delayed,
        offsets.directory_13_size,
        &32u32.to_le_bytes(),
    );
    let delayed = parse(&delayed).expect("the patched DLL parses");
    assert_eq!(
        delayed.data_directories[13],
        DataDirectory {
            rva: 0x1E0,
            size: 32
        }
    );
    assert_eq!(
        check_library(&delayed),
        refused("the program has delay-loaded imports")
    );

    let no_entry = patched(offsets.entry_point, &0u32.to_le_bytes());
    assert_eq!(
        library_entry_rva(&parse(&no_entry).expect("the patched DLL parses")),
        Ok(None)
    );
    let far_entry = patched(offsets.entry_point, &pe.size_of_image.to_le_bytes());
    assert_eq!(
        library_entry_rva(&parse(&far_entry).expect("the patched DLL parses")),
        Err(LoadError::OutOfBounds("entry point"))
    );

    let moved = patched(offsets.image_base, &0x2_0000_0000u64.to_le_bytes());
    assert_eq!(
        parse(&moved).expect("the patched DLL parses").image_base,
        0x2_0000_0000
    );

    // A smaller image leaves the exports in `.text` outside it.
    let small = patched(offsets.size_of_image, &0x1000u32.to_le_bytes());
    assert_eq!(
        check_library(&parse(&small).expect("the patched DLL parses")),
        Err(LoadError::OutOfBounds("export"))
    );
}

/// The bytes of the 24-byte template of `thread_spec`.
fn template() -> Vec<u8> {
    (1..=24_u8).collect()
}

/// A DLL with per-thread data and an exception table. It has one import, `host.dll` `Hook`, which has flat index 0. Its
/// first thread routine returns 0, and its second jumps through the slot of the import.
fn thread_spec() -> LibrarySpec {
    LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("Value".to_string()),
            ordinal: 1,
            value: 7,
        }],
        imports: vec![(
            "host.dll".to_string(),
            vec![ImportSpec::Name("Hook".to_string())],
        )],
        entry: EntrySpec::ReturnsZero,
        tls: Some(TlsSpec {
            template: template(),
            callbacks: vec![EntrySpec::ReturnsZero, EntrySpec::JumpsToImport(0)],
        }),
        exceptions: true,
    }
}

/// Whether `rva` lies in the span of `.text`.
fn in_text(pe: &PeFile, rva: u32) -> bool {
    let text = pe
        .sections
        .iter()
        .find(|section| section.name == ".text")
        .expect("the DLL has a .text section");
    (text.virtual_address..text.virtual_address + text.virtual_size).contains(&rva)
}

/// The RVAs that the base relocation table fixes with a DIR64 fixup. Any other entry must be padding, type 0.
fn dir64_targets(pe: &PeFile) -> Vec<u32> {
    let mut targets = Vec::new();
    for block in &pe.relocations {
        for entry in &block.entries {
            assert!(
                matches!(entry.kind, 0 | 10),
                "a fixup of type {}",
                entry.kind
            );
            if entry.kind == 10 {
                targets.push(block.page_rva + u32::from(entry.offset));
            }
        }
    }
    targets
}

#[test]
fn a_dll_with_per_thread_data_and_an_exception_table_parses_and_is_accepted() {
    let bytes = library(&thread_spec());
    let pe = parse(&bytes).expect("the built DLL parses");
    assert_eq!(
        pe.sections
            .iter()
            .map(|section| section.name.as_str())
            .collect::<Vec<_>>(),
        [".text", ".rdata"]
    );

    // The directory gives back the template, in the image between the start and end addresses.
    let tls = pe.tls.as_ref().expect("the DLL has a TLS directory");
    assert_eq!(pe.data_directories[9].size, 40);
    let rva = |va: u64| u32::try_from(va - pe.image_base).expect("an address in the image");
    let start = rva(tls.raw_data_start_va);
    assert_eq!(rva(tls.raw_data_end_va) - start, 24);
    let at = file_offset(&pe, start);
    assert_eq!(bytes[at..at + 24], template()[..]);
    assert_eq!(tls.size_of_zero_fill, 0);
    assert_eq!(tls.characteristics, 0);

    // The index slot is four zero bytes inside the image.
    let index = rva(tls.address_of_index_va);
    assert!(
        index + 4 <= pe.size_of_image,
        "the index slot is in the image"
    );
    assert_eq!(read::<4>(&bytes, file_offset(&pe, index)), [0; 4]);

    // Two thread routines in `.text`: `xor eax, eax; ret`, and a jump through the slot of the import.
    let callbacks: Vec<u32> = tls.callbacks.iter().map(|&va| rva(va)).collect();
    assert_eq!(callbacks.len(), 2);
    assert!(callbacks.iter().all(|&callback| in_text(&pe, callback)));
    assert_eq!(
        read::<3>(&bytes, file_offset(&pe, callbacks[0])),
        [0x31, 0xC0, 0xC3]
    );
    assert_eq!(
        jump_slot(&bytes, &pe, callbacks[1]),
        pe.imports[0].address_table_rva
    );

    // One exception entry that covers one 16-byte cell of `.text`, with a four-byte unwind info: version 1, no flags, no
    // prolog and no codes.
    assert_eq!(pe.data_directories[3].size, 12);
    assert_eq!(pe.exceptions.len(), 1);
    let function = &pe.exceptions[0];
    assert!(in_text(&pe, function.begin_rva));
    assert_eq!(function.end_rva - function.begin_rva, 16);
    assert!(in_text(&pe, function.end_rva - 1));
    assert_eq!(function.unwind_info_rva % 4, 0);
    assert_eq!(
        read::<4>(&bytes, file_offset(&pe, function.unwind_info_rva)),
        [1, 0, 0, 0]
    );

    // Each stored absolute address has a DIR64 fixup, and no other fixup is there: the stored pointer of every DLL, the four
    // address fields of the TLS directory, and the two thread routines in the callbacks array make seven.
    let targets = dir64_targets(&pe);
    assert_eq!(targets.len(), 7, "{targets:x?}");
    for target in targets {
        let stored = u64::from_le_bytes(read(&bytes, file_offset(&pe, target)));
        assert!(
            (pe.image_base..pe.image_base + u64::from(pe.size_of_image)).contains(&stored),
            "the address at {target:#x} is in the image"
        );
    }

    assert_eq!(check_library(&pe), Ok(()));
}

/// Parses `bytes` and lays the image out as the loader does, with its relocations applied for `base`.
fn laid_out(bytes: &[u8], base: u64) -> (PeFile, Vec<u8>) {
    let pe = parse(bytes).expect("the DLL parses");
    let mut image = vec![0; usize::try_from(pe.size_of_image).expect("a u32 fits in usize")];
    layout(&pe, bytes, &mut image).expect("the DLL lays out");
    relocate(&pe, &mut image, base).expect("the DLL relocates");
    (pe, image)
}

/// What `tls_plan` says about the DLL in `bytes`, laid out at a base that is not the preferred one.
fn plan_of(bytes: &[u8]) -> Result<Option<TlsPlan>, LoadError> {
    let (pe, image) = laid_out(bytes, 0x2_0000_0000);
    tls_plan(&pe, &image)
}

/// What `exception_table` says about the DLL in `bytes`, laid out at a base that is not the preferred one.
fn table_of(bytes: &[u8]) -> Result<Option<(u32, u32)>, LoadError> {
    let (pe, image) = laid_out(bytes, 0x2_0000_0000);
    let plan = protection_plan(&pe).expect("the DLL has a protection plan");
    exception_table(&pe, &image, &plan)
}

#[test]
fn the_loader_plans_the_per_thread_data_and_finds_the_exception_table_of_a_relocated_dll() {
    let bytes = library(&thread_spec());
    let base = 0x2_0000_0000;
    let (pe, image) = laid_out(&bytes, base);
    assert_ne!(base, pe.image_base);

    let tls = pe.tls.as_ref().expect("the DLL has a TLS directory");
    let rva = |va: u64| u32::try_from(va - pe.image_base).expect("an address in the image");
    let plan = tls_plan(&pe, &image)
        .expect("the plan is made")
        .expect("the DLL has a plan");
    assert_eq!(plan.template, template());
    assert_eq!(plan.index_rva, rva(tls.address_of_index_va));
    assert_eq!(
        plan.callback_rvas,
        tls.callbacks.iter().map(|&va| rva(va)).collect::<Vec<_>>()
    );
    assert_eq!(plan.callback_rvas.len(), 2);
    assert!(plan.callback_rvas.iter().all(|&rva| in_text(&pe, rva)));
    assert_eq!(plan.characteristics, 0);

    // The relocated array holds the thread routines at the new base, so the fixups reach it.
    let array = usize::try_from(rva(tls.callbacks_va)).expect("a u32 fits in usize");
    for (index, callback) in plan.callback_rvas.iter().enumerate() {
        let stored = u64::from_le_bytes(read(&image, array + 8 * index));
        assert_eq!(stored, base + u64::from(*callback));
    }

    let protections = protection_plan(&pe).expect("the DLL has a protection plan");
    assert_eq!(
        exception_table(&pe, &image, &protections),
        Ok(Some((pe.data_directories[3].rva, 1)))
    );
}

/// Reads the `u64` at file offset `at`.
fn read_u64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(read(bytes, at))
}

/// Reads the `u32` at file offset `at`.
fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(read(bytes, at))
}

#[test]
fn each_thread_data_and_exception_offset_reaches_its_field() {
    let spec = thread_spec();
    let bytes = library(&spec);
    let offsets = offsets(&spec);
    let pe = parse(&bytes).expect("the built DLL parses");
    let tls = pe.tls.as_ref().expect("the DLL has a TLS directory");
    let fields = offsets.tls.expect("the spec has a TLS directory");

    assert_eq!(
        read_u32(&bytes, offsets.directory_9_rva),
        pe.data_directories[9].rva
    );
    assert_eq!(read_u32(&bytes, offsets.directory_9_size), 40);
    assert_eq!(
        read_u32(&bytes, offsets.directory_3_rva),
        pe.data_directories[3].rva
    );
    assert_eq!(read_u32(&bytes, offsets.directory_3_size), 12);

    assert_eq!(read_u64(&bytes, fields.start), tls.raw_data_start_va);
    assert_eq!(read_u64(&bytes, fields.end), tls.raw_data_end_va);
    assert_eq!(read_u64(&bytes, fields.index), tls.address_of_index_va);
    assert_eq!(read_u64(&bytes, fields.callbacks), tls.callbacks_va);
    assert_eq!(
        read_u64(
            &bytes,
            fields.first_callback.expect("the spec has callbacks")
        ),
        tls.callbacks[0]
    );
    assert_eq!(bytes[fields.template..fields.template + 24], template()[..]);

    let function = &pe.exceptions[0];
    let exception = offsets.exception.expect("the spec has an exception table");
    assert_eq!(read_u32(&bytes, exception.begin), function.begin_rva);
    assert_eq!(read_u32(&bytes, exception.end), function.end_rva);
    assert_eq!(
        read_u32(&bytes, exception.unwind_info),
        function.unwind_info_rva
    );

    // A spec without them has no such fields to patch, and its directories are empty.
    let plain = offsets_of_plain_spec();
    assert!(plain.tls.is_none() && plain.exception.is_none());
    let bytes = library(&mixed_spec());
    assert_eq!(read_u64(&bytes, plain.directory_9_rva), 0);
    assert_eq!(read_u64(&bytes, plain.directory_3_rva), 0);
}

/// The offsets of `mixed_spec`, which has neither per-thread data nor an exception table.
fn offsets_of_plain_spec() -> common::library::LibraryOffsets {
    offsets(&mixed_spec())
}

#[test]
fn the_loader_refuses_a_patched_thread_routine_per_thread_index_or_template() {
    let spec = thread_spec();
    let bytes = library(&spec);
    let offsets = offsets(&spec);
    let fields = offsets.tls.expect("the spec has a TLS directory");
    let pe = parse(&bytes).expect("the built DLL parses");
    let patched = |at: usize, value: u64| {
        let mut copy = bytes.clone();
        put(&mut copy, at, &value.to_le_bytes());
        copy
    };
    let past_the_image = pe.image_base + u64::from(pe.size_of_image);
    let callback = fields.first_callback.expect("the spec has callbacks");

    // The unpatched DLL has a plan.
    assert!(matches!(plan_of(&bytes), Ok(Some(_))));

    // A thread routine past the end of the image, and one below the image base.
    for value in [past_the_image, past_the_image + 0x1000, 0x1000] {
        assert_eq!(
            plan_of(&patched(callback, value)),
            Err(LoadError::OutOfBounds("thread routine")),
            "{value:#x}"
        );
    }
    // The index slot, whose four bytes must all lie in the image, a half inside it or far outside.
    for value in [past_the_image - 2, past_the_image + 0x1000, 0] {
        assert_eq!(
            plan_of(&patched(fields.index, value)),
            Err(LoadError::OutOfBounds("per-thread index")),
            "{value:#x}"
        );
    }
    // The template's start and end.
    for at in [fields.start, fields.end] {
        for value in [past_the_image + 0x1000, 0] {
            assert_eq!(
                plan_of(&patched(at, value)),
                Err(LoadError::OutOfBounds("per-thread data")),
                "{at:#x} {value:#x}"
            );
        }
    }

    // A zero callbacks pointer is a directory without thread routines.
    let plan = plan_of(&patched(fields.callbacks, 0))
        .expect("the plan is made")
        .expect("the DLL has a plan");
    assert_eq!(plan.callback_rvas, Vec::<u32>::new());
    assert_eq!(plan.template, template());

    // A callbacks pointer outside the image is a table that the parser cannot read.
    let error = parse(&patched(fields.callbacks, past_the_image + 0x1000))
        .expect_err("the array is outside the image");
    println!("callbacks pointer outside the image: parse gives {error:?}");

    // A zero directory 9 is no directory.
    let mut none = bytes.clone();
    put(&mut none, offsets.directory_9_rva, &0u32.to_le_bytes());
    put(&mut none, offsets.directory_9_size, &0u32.to_le_bytes());
    assert_eq!(plan_of(&none), Ok(None));
    // A directory 9 outside the image is a directory that the parser cannot read.
    let mut far = bytes.clone();
    put(
        &mut far,
        offsets.directory_9_rva,
        &pe.size_of_image.to_le_bytes(),
    );
    let error = parse(&far).expect_err("the directory is outside the image");
    println!("directory 9 outside the image: parse gives {error:?}");
}

#[test]
fn the_loader_refuses_a_patched_exception_table() {
    let spec = thread_spec();
    let bytes = library(&spec);
    let offsets = offsets(&spec);
    let fields = offsets.exception.expect("the spec has an exception table");
    let pe = parse(&bytes).expect("the built DLL parses");
    let function = pe.exceptions[0].clone();
    let patched = |at: usize, value: u32| {
        let mut copy = bytes.clone();
        put(&mut copy, at, &value.to_le_bytes());
        copy
    };

    // The unpatched DLL has a table of one entry.
    assert_eq!(table_of(&bytes), Ok(Some((pe.data_directories[3].rva, 1))));

    // An unwind info that is not 4-aligned, and one that is outside the image.
    assert_eq!(
        table_of(&patched(fields.unwind_info, function.unwind_info_rva + 1)),
        Err(LoadError::Refused(
            "the unwind info is not aligned".to_string()
        ))
    );
    assert_eq!(
        table_of(&patched(fields.unwind_info, pe.size_of_image)),
        Err(LoadError::OutOfBounds("exception table"))
    );
    // A code range that is empty, reversed, or past the end of the image.
    for (at, value) in [
        (fields.begin, function.end_rva),
        (fields.begin, function.end_rva + 1),
        (fields.end, function.begin_rva),
        (fields.end, pe.size_of_image + 1),
    ] {
        assert_eq!(
            table_of(&patched(at, value)),
            Err(LoadError::OutOfBounds("exception table")),
            "{at:#x} {value:#x}"
        );
    }

    // A zero directory 3 is no table.
    let mut none = bytes.clone();
    put(&mut none, offsets.directory_3_rva, &0u32.to_le_bytes());
    put(&mut none, offsets.directory_3_size, &0u32.to_le_bytes());
    assert_eq!(table_of(&none), Ok(None));
}

/// A deterministic hash of `bytes`: FNV-1a over 64 bits.
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
    })
}

#[test]
fn a_spec_without_per_thread_data_or_an_exception_table_builds_the_dll_it_always_did() {
    // These two hashes and lengths were taken from the builder before it knew about per-thread data and exception tables.
    let empty = LibrarySpec {
        exports: Vec::new(),
        imports: Vec::new(),
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    };
    for (spec, hash, len) in [
        (mixed_spec(), 0x7582_D771_6937_31DE, 1536),
        (empty, 0xC9CF_AF1E_A501_64B0, 1536),
    ] {
        let bytes = library(&spec);
        assert_eq!(bytes.len(), len);
        assert_eq!(fingerprint(&bytes), hash);
        let pe = parse(&bytes).expect("the built DLL parses");
        assert!(pe.tls.is_none() && pe.exceptions.is_empty());
        assert_eq!(pe.data_directories[9], DataDirectory { rva: 0, size: 0 });
        assert_eq!(pe.data_directories[3], DataDirectory { rva: 0, size: 0 });
    }
}
