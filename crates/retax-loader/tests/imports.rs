//! Import resolution, run on the fixture from `common` with the imports that each test sets. The system
//! resolver is run against the real kernel32.dll, which every Windows process has.

mod common;

use common::pe;
use retax_loader::{
    LoadError, Slot, StandIn, Symbol, resolve_imports, system_resolver, write_slots,
};
use retax_pe::{ImportEntry, ImportLibrary, PeFile};

/// `pe()` with one import library, `library`, whose address table is at `address_table_rva` and whose
/// imports are `entries`.
fn with_imports(library: &str, address_table_rva: u32, entries: Vec<ImportEntry>) -> PeFile {
    PeFile {
        imports: vec![ImportLibrary {
            name: library.to_string(),
            address_table_rva,
            entries,
        }],
        ..pe()
    }
}

/// An import by name, with a zero hint.
fn by_name(name: &str) -> ImportEntry {
    ImportEntry::Name {
        hint: 0,
        name: name.to_string(),
    }
}

/// A system resolver that resolves nothing.
fn no_system(_library: &str, _entry: &ImportEntry) -> Option<u64> {
    None
}

/// Whether `resolve_imports` asks the system resolver about an import from `library`.
fn is_asked(library: &str) -> bool {
    let mut asked = false;
    let pe = with_imports(library, 0x2000, vec![by_name("Answer")]);
    let _ = resolve_imports(&pe, &[], |_, _| {
        asked = true;
        None
    });
    asked
}

#[test]
fn a_stand_in_by_name_and_by_ordinal_fills_its_slots_without_asking_the_system() {
    let pe = with_imports(
        "standin.dll",
        0x2000,
        vec![by_name("Answer"), ImportEntry::Ordinal(7)],
    );
    let stand_ins = [
        StandIn {
            library: "standin.dll",
            symbol: Symbol::Name("Answer"),
            address: 0x1111,
        },
        StandIn {
            library: "standin.dll",
            symbol: Symbol::Ordinal(7),
            address: 0x2222,
        },
    ];
    // Both imports have stand-ins, so the system resolver must not be asked about either.
    let slots = resolve_imports(&pe, &stand_ins, |library, _| {
        panic!("the system resolver was asked about {library}")
    })
    .expect("both imports have stand-ins");
    assert_eq!(
        slots,
        vec![
            Slot {
                rva: 0x2000,
                address: 0x1111
            },
            Slot {
                rva: 0x2008,
                address: 0x2222
            },
        ]
    );
}

#[test]
fn library_names_match_without_regard_to_ascii_case_and_symbol_names_do_not() {
    let stand_ins = [StandIn {
        library: "a.dll",
        symbol: Symbol::Name("Answer"),
        address: 0x1111,
    }];

    let pe = with_imports("A.DLL", 0x2000, vec![by_name("Answer")]);
    assert_eq!(
        resolve_imports(&pe, &stand_ins, no_system),
        Ok(vec![Slot {
            rva: 0x2000,
            address: 0x1111
        }])
    );

    let pe = with_imports("a.dll", 0x2000, vec![by_name("answer")]);
    assert_eq!(
        resolve_imports(&pe, &stand_ins, no_system),
        Err(LoadError::MissingImports(vec!["a.dll answer".to_string()]))
    );
}

#[test]
fn every_missing_import_is_listed_in_file_order() {
    let pe = PeFile {
        imports: vec![
            ImportLibrary {
                name: "b.dll".to_string(),
                address_table_rva: 0x2000,
                entries: vec![by_name("X"), ImportEntry::Ordinal(3)],
            },
            ImportLibrary {
                name: "c.dll".to_string(),
                address_table_rva: 0x2010,
                entries: vec![by_name("Y")],
            },
        ],
        ..pe()
    };
    assert_eq!(
        resolve_imports(&pe, &[], no_system),
        Err(LoadError::MissingImports(vec![
            "b.dll X".to_string(),
            "b.dll ordinal 3".to_string(),
            "c.dll Y".to_string(),
        ]))
    );
}

#[test]
fn a_slot_past_the_end_of_the_image_is_refused_at_once() {
    // Two 8-byte slots from 0x2FF8 end at 0x3008, past SizeOfImage 0x3000. The first import is missing,
    // but the refusal for the slot comes first and is the only error returned.
    let pe = with_imports("b.dll", 0x2FF8, vec![by_name("Missing"), by_name("Also")]);
    assert_eq!(
        resolve_imports(&pe, &[], no_system),
        Err(LoadError::OutOfBounds("import slot"))
    );
}

#[test]
fn an_address_table_at_rva_zero_is_refused() {
    let stand_ins = [StandIn {
        library: "standin.dll",
        symbol: Symbol::Name("Answer"),
        address: 0x1111,
    }];
    let pe = with_imports("standin.dll", 0, vec![by_name("Answer")]);
    assert_eq!(
        resolve_imports(&pe, &stand_ins, no_system),
        Err(LoadError::OutOfBounds("import slot"))
    );
}

#[test]
fn a_library_name_that_is_not_plain_is_missing_and_the_system_is_never_asked() {
    // Each name would reach a file outside System32, or would end early at a NUL, or is too long for Windows.
    let too_long = "a".repeat(256);
    for name in [
        "..\\x.dll",
        "C:x.dll",
        "..//x.dll",
        "x.dll\0",
        too_long.as_str(),
    ] {
        let pe = with_imports(name, 0x2000, vec![by_name("Answer")]);
        let result = resolve_imports(&pe, &[], |library, _| {
            panic!("the system resolver was asked about {library:?}")
        });
        assert_eq!(
            result,
            Err(LoadError::MissingImports(vec![format!("{name} Answer")])),
            "library {name:?}"
        );
    }
}

#[test]
fn only_library_names_of_up_to_255_utf16_units_are_asked() {
    assert!(is_asked(&"a".repeat(255)));
    assert!(!is_asked(&"a".repeat(256)));
    // A character outside the Basic Multilingual Plane takes two UTF-16 units, so 128 of them are 256 units.
    assert!(!is_asked(&"\u{1D538}".repeat(128)));
}

#[test]
fn a_system_answer_fills_the_slot_and_the_resolver_gets_the_library_and_the_entry() {
    let pe = with_imports("other.dll", 0x2000, vec![by_name("Thing")]);
    let mut asked = Vec::new();
    let slots = resolve_imports(&pe, &[], |library, entry| {
        asked.push((library.to_string(), entry.clone()));
        Some(0x3333)
    })
    .expect("the system resolver answers");
    assert_eq!(
        slots,
        vec![Slot {
            rva: 0x2000,
            address: 0x3333
        }]
    );
    assert_eq!(asked, vec![("other.dll".to_string(), by_name("Thing"))]);
}

#[test]
fn write_slots_stores_each_address_little_endian_and_refuses_a_slot_that_does_not_fit() {
    let mut image = vec![0u8; 16];
    write_slots(
        &mut image,
        &[Slot {
            rva: 8,
            address: 0x1122_3344_5566_7788,
        }],
    )
    .expect("a slot that ends at the end of the image fits");
    assert_eq!(&image[..8], &[0u8; 8]);
    assert_eq!(&image[8..], &0x1122_3344_5566_7788u64.to_le_bytes());

    assert_eq!(
        write_slots(&mut image, &[Slot { rva: 9, address: 1 }]),
        Err(LoadError::OutOfBounds("import slot"))
    );
    assert_eq!(
        write_slots(
            &mut image,
            &[Slot {
                rva: u32::MAX,
                address: 1
            }]
        ),
        Err(LoadError::OutOfBounds("import slot"))
    );
}

#[test]
fn the_system_resolver_finds_a_kernel32_export_and_refuses_the_rest() {
    let mut resolve = system_resolver();
    let get_current_process_id = by_name("GetCurrentProcessId");
    assert!(resolve("kernel32.dll", &get_current_process_id).is_some());
    // The same name in other case gives the same answer.
    assert!(resolve("KERNEL32.DLL", &get_current_process_id).is_some());
    assert_eq!(resolve("KERNEL32.DLL", &ImportEntry::Ordinal(0)), None);
    assert_eq!(resolve("kernel32.dll", &by_name("RetaxNoSuchExport")), None);
    assert_eq!(
        resolve("retax_no_such_library.dll", &get_current_process_id),
        None
    );
}

#[test]
fn the_system_resolver_never_passes_a_path_or_a_nul_to_windows() {
    // Each name would load kernel32.dll if Windows were given it as written, so a None is the refusal.
    let mut resolve = system_resolver();
    let get_current_process_id = by_name("GetCurrentProcessId");
    for name in [
        "C:\\Windows\\System32\\kernel32.dll",
        "C:kernel32.dll",
        "\\\\?\\C:\\Windows\\System32\\kernel32.dll",
        "kernel32.dll\0.exe",
    ] {
        assert_eq!(
            resolve(name, &get_current_process_id),
            None,
            "{name:?} is refused"
        );
    }
}
