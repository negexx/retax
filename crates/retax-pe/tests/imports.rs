#![allow(
    clippy::arithmetic_side_effects,
    reason = "the helpers lay out small test tables with constant offsets, and an overflow there is a test bug"
)]

mod common;

use common::{A_INT, DELAY_DESCRIPTOR, IMPORT_DESCRIPTOR, SECTION_TABLE, TestImage, write_imports};
use retax_pe::{
    ImportEntry, ImportLibrary, MAX_IMPORT_LIBRARIES, MAX_IMPORTS_PER_LIBRARY, MAX_TOTAL_IMPORTS,
    PeError, parse,
};

const ORDINAL_1: u64 = 0x8000_0000_0000_0001;

fn a_dll() -> ImportLibrary {
    ImportLibrary {
        name: "a.dll".to_string(),
        address_table_rva: 0x1120,
        entries: vec![
            ImportEntry::Name {
                hint: 3,
                name: "Foo".to_string(),
            },
            ImportEntry::Ordinal(7),
        ],
    }
}

fn d_dll() -> ImportLibrary {
    ImportLibrary {
        name: "d.dll".to_string(),
        address_table_rva: 0x1370,
        entries: vec![ImportEntry::Name {
            hint: 0,
            name: "Bar".to_string(),
        }],
    }
}

/// An image whose `.rdata` section covers all `len` bytes, so a test can lay out tables of any size.
fn image_of_len(len: u32) -> TestImage {
    let mut image = TestImage::new();
    image.bytes.resize(len as usize, 0);
    let size = len - 0x1000;
    image.put_u32(SECTION_TABLE + 8, size);
    image.put_u32(SECTION_TABLE + 16, size);
    image
}

/// An image with `imports` import descriptors and `delays` delay descriptors. They all name `a.dll`
/// and read one shared thunk table of `entries` ordinal imports.
fn shared_table_image(imports: u32, delays: u32, entries: u32) -> TestImage {
    let delays_at = IMPORT_DESCRIPTOR + 20 * (imports + 1);
    let name_at = delays_at + 32 * (delays + 1);
    let thunks_at = name_at + 8;
    let mut image = image_of_len(thunks_at + 8 * (entries + 1));
    image.put_bytes(name_at, b"a.dll\0");
    for index in 0..imports {
        let at = IMPORT_DESCRIPTOR + 20 * index;
        image.put_u32(at, thunks_at);
        image.put_u32(at + 12, name_at);
        image.put_u32(at + 16, thunks_at);
    }
    for index in 0..delays {
        let at = delays_at + 32 * index;
        image.put_u32(at, 1);
        image.put_u32(at + 4, name_at);
        image.put_u32(at + 16, thunks_at);
    }
    for index in 0..entries {
        image.put_u64(thunks_at + 8 * index, ORDINAL_1);
    }
    image.set_dir(1, IMPORT_DESCRIPTOR, 20 * (imports + 1));
    if delays > 0 {
        image.set_dir(13, delays_at, 32 * (delays + 1));
    }
    image
}

#[test]
fn reads_import_and_delay_import_libraries() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    let pe = parse(&image.bytes).expect("image with imports parses");
    assert_eq!(pe.imports, vec![a_dll()]);
    assert_eq!(pe.delay_imports, vec![d_dll()]);
}

#[test]
fn first_thunk_is_read_when_original_first_thunk_is_zero() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u32(IMPORT_DESCRIPTOR, 0);
    let pe = parse(&image.bytes).expect("image parses");
    assert_eq!(pe.imports, vec![a_dll()]);
}

#[test]
fn address_table_rva_is_stored_as_read_even_when_zero() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u32(IMPORT_DESCRIPTOR + 16, 0);
    image.put_u32(DELAY_DESCRIPTOR + 12, 0);
    let pe = parse(&image.bytes).expect("image parses");
    assert_eq!(pe.imports[0].address_table_rva, 0);
    assert_eq!(pe.delay_imports[0].address_table_rva, 0);
}

#[test]
fn descriptor_without_any_thunk_table_is_malformed() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u32(IMPORT_DESCRIPTOR, 0);
    image.put_u32(IMPORT_DESCRIPTOR + 16, 0);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "import descriptor"
        })
    );
}

#[test]
fn descriptor_without_a_name_is_malformed() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u32(IMPORT_DESCRIPTOR + 12, 0);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "import descriptor"
        })
    );
}

#[test]
fn thunk_list_without_terminator_runs_out_of_section() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    // Ordinal thunks fill the rest of the section, so no zero thunk ends the list.
    image.put_u32(IMPORT_DESCRIPTOR, 0x3000);
    for at in (0x3000..0x4000).step_by(8) {
        image.put_u64(at, ORDINAL_1);
    }
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::RvaOutOfBounds {
            what: "import thunk",
            rva: 0x4000
        })
    );
}

#[test]
fn library_name_without_nul_is_unterminated() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u32(IMPORT_DESCRIPTOR + 12, 0x3FF0);
    image.put_bytes(0x3FF0, &[b'x'; 16]);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::UnterminatedName {
            what: "import library name",
            rva: 0x3FF0
        })
    );
}

#[test]
fn import_name_without_nul_is_unterminated() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u64(A_INT, 0x3FF8);
    image.put_bytes(0x3FF8, &[b'x'; 8]);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::UnterminatedName {
            what: "import name",
            rva: 0x3FFA
        })
    );
}

#[test]
fn delay_descriptor_without_rva_flag_is_unsupported() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u32(DELAY_DESCRIPTOR, 0);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Unsupported {
            what: "VA-based delay import descriptor"
        })
    );
}

#[test]
fn thunk_with_bits_31_to_62_set_is_malformed() {
    for thunk in [
        0x8000_0000u64,
        0x8000_1140,
        0x1_0000_1140,
        0x4000_0000_0000_1140,
    ] {
        let mut image = TestImage::new();
        write_imports(&mut image);
        image.put_u64(A_INT, thunk);
        assert_eq!(
            parse(&image.bytes),
            Err(PeError::Malformed {
                what: "import thunk"
            }),
            "thunk {thunk:#x}"
        );
    }
}

#[test]
fn ordinal_import_uses_the_low_16_bits() {
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u64(A_INT + 8, 0x8000_0000_0001_0007);
    let pe = parse(&image.bytes).expect("image parses");
    assert_eq!(pe.imports[0].entries[1], ImportEntry::Ordinal(7));
}

#[test]
fn import_directory_in_headers_past_file_end_is_truncated() {
    let mut image = TestImage::new();
    // No raw data is needed, so the file can end inside the headers.
    image.put_u32(SECTION_TABLE + 16, 0);
    image.set_dir(1, 0x1B0, 20);
    assert_eq!(
        parse(&image.bytes[..0x1B8]),
        Err(PeError::Truncated {
            what: "import descriptor",
            offset: 0x1B0
        })
    );
}

#[test]
fn imports_per_library_at_the_limit_are_accepted() {
    let pe = parse(&shared_table_image(1, 0, MAX_IMPORTS_PER_LIBRARY).bytes)
        .expect("a library at the import limit parses");
    assert_eq!(
        pe.imports[0].entries.len(),
        MAX_IMPORTS_PER_LIBRARY as usize
    );
}

#[test]
fn imports_per_library_past_the_limit_are_too_many() {
    assert_eq!(
        parse(&shared_table_image(1, 0, MAX_IMPORTS_PER_LIBRARY + 1).bytes),
        Err(PeError::TooMany {
            what: "imports per library",
            limit: MAX_IMPORTS_PER_LIBRARY
        })
    );
}

#[test]
fn import_libraries_at_the_limit_are_accepted() {
    let pe = parse(&shared_table_image(MAX_IMPORT_LIBRARIES, 0, 1).bytes)
        .expect("libraries at the limit parse");
    assert_eq!(pe.imports.len(), MAX_IMPORT_LIBRARIES as usize);
}

#[test]
fn import_libraries_past_the_limit_are_too_many() {
    assert_eq!(
        parse(&shared_table_image(MAX_IMPORT_LIBRARIES + 1, 0, 1).bytes),
        Err(PeError::TooMany {
            what: "import libraries",
            limit: MAX_IMPORT_LIBRARIES
        })
    );
}

#[test]
fn delay_libraries_past_the_limit_are_too_many() {
    assert_eq!(
        parse(&shared_table_image(1, MAX_IMPORT_LIBRARIES + 1, 1).bytes),
        Err(PeError::TooMany {
            what: "delay import libraries",
            limit: MAX_IMPORT_LIBRARIES
        })
    );
}

#[test]
fn imports_are_capped_across_both_tables() {
    // 17 libraries of 65536 imports share one thunk table: the 17th exceeds the total.
    assert_eq!(
        parse(&shared_table_image(17, 0, MAX_IMPORTS_PER_LIBRARY).bytes),
        Err(PeError::TooMany {
            what: "imports",
            limit: MAX_TOTAL_IMPORTS
        })
    );
    // 16 import libraries reach the total exactly, so one delay import more is too many.
    assert_eq!(
        parse(&shared_table_image(16, 1, MAX_IMPORTS_PER_LIBRARY).bytes),
        Err(PeError::TooMany {
            what: "imports",
            limit: MAX_TOTAL_IMPORTS
        })
    );
}

#[test]
fn total_imports_at_the_limit_are_accepted() {
    let pe = parse(&shared_table_image(16, 0, MAX_IMPORTS_PER_LIBRARY).bytes)
        .expect("16 libraries of 65536 imports reach the total exactly");
    assert_eq!(pe.imports.len(), 16);
}

#[test]
fn library_name_in_raw_data_past_virtual_size_is_not_read() {
    // The virtual size ends at RVA 0x1200, where `write_imports` puts "a.dll". That name is raw data only, and `layout`
    // leaves it zero in the loaded image, so the parser refuses it.
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u32(SECTION_TABLE + 8, 0x200);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::UnterminatedName {
            what: "import library name",
            rva: 0x1200,
        })
    );
}

#[test]
fn function_name_in_raw_data_past_virtual_size_is_not_read() {
    // The virtual size ends at RVA 0x1F02. The hint of `Foo` is at 0x1F00, inside it. Its name at 0x1F02 is past it.
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u64(A_INT, 0x1F00);
    image.put_u16(0x1F00, 3);
    image.put_bytes(0x1F02, b"Foo\0");
    image.put_u32(SECTION_TABLE + 8, 0xF02);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::UnterminatedName {
            what: "import name",
            rva: 0x1F02,
        })
    );
}

#[test]
fn imports_inside_virtual_size_are_read_when_raw_data_is_larger() {
    // Every table and name that `write_imports` writes is below RVA 0x1400, so 0x400 bytes of virtual size hold them.
    let mut image = TestImage::new();
    write_imports(&mut image);
    image.put_u32(SECTION_TABLE + 8, 0x400);
    let pe = parse(&image.bytes).expect("image parses");
    assert_eq!(pe.imports, vec![a_dll()]);
    assert_eq!(pe.delay_imports, vec![d_dll()]);
}
