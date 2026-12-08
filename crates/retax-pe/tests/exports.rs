mod common;

use common::{EXPORT_DIRECTORY, EXPORT_NAME_ORDINALS, EXPORT_NAMES, TestImage, write_exports};
use retax_pe::{Export, Exports, MAX_EXPORTS, PeError, parse};

fn exports() -> Exports {
    Exports {
        name: "e.dll".to_string(),
        ordinal_base: 5,
        functions: vec![
            Export {
                ordinal: 5,
                rva: 0x2200,
                name: None,
            },
            Export {
                ordinal: 7,
                rva: 0x2300,
                name: Some("Exported".to_string()),
            },
        ],
    }
}

#[test]
fn reads_exports_by_ordinal_and_name() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    let pe = parse(&image.bytes).expect("image with exports parses");
    assert_eq!(pe.exports, Some(exports()));
}

#[test]
fn image_without_export_directory_has_no_exports() {
    let pe = parse(&TestImage::new().bytes).expect("image parses");
    assert_eq!(pe.exports, None);
}

#[test]
fn function_count_over_limit_is_too_many_before_any_table_is_read() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    image.put_u32(EXPORT_DIRECTORY + 20, 0xFFFF_FFFF);
    // The function table is unmapped too. The count is checked first, so the error is `TooMany`.
    image.put_u32(EXPORT_DIRECTORY + 28, 0x9000_0000);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::TooMany {
            what: "export functions",
            limit: MAX_EXPORTS
        })
    );
}

#[test]
fn name_count_over_limit_is_too_many_before_any_table_is_read() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    image.put_u32(EXPORT_DIRECTORY + 24, 0xFFFF_FFFF);
    image.put_u32(EXPORT_DIRECTORY + 32, 0x9000_0000);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::TooMany {
            what: "export names",
            limit: MAX_EXPORTS
        })
    );
}

#[test]
fn name_ordinal_past_the_function_table_is_malformed() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    // Index 3 is past the three functions.
    image.put_u16(EXPORT_NAME_ORDINALS, 3);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "export name ordinal"
        })
    );
}

#[test]
fn ordinal_past_32_bits_is_malformed() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    // Base 0xFFFF_FFFE is fine for index 0, but index 2 gives 0x1_0000_0000.
    image.put_u32(EXPORT_DIRECTORY + 16, 0xFFFF_FFFE);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "export ordinal"
        })
    );
}

#[test]
fn function_table_at_rva_zero_is_malformed() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    image.put_u32(EXPORT_DIRECTORY + 28, 0);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "export function"
        })
    );
}

#[test]
fn directory_name_at_rva_zero_is_malformed() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    image.put_u32(EXPORT_DIRECTORY + 12, 0);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "export directory"
        })
    );
}

#[test]
fn name_rva_zero_in_name_table_is_malformed() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    // RVA 0 maps to the DOS header, which would read as the name "MZ".
    image.put_u32(EXPORT_NAMES, 0);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "export name"
        })
    );
}

#[test]
fn name_table_at_rva_zero_with_names_is_malformed() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    image.put_u32(EXPORT_DIRECTORY + 32, 0);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "export name"
        })
    );
}

#[test]
fn name_ordinal_table_at_rva_zero_with_names_is_malformed() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    image.put_u32(EXPORT_DIRECTORY + 36, 0);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "export name ordinal"
        })
    );
}

#[test]
fn name_ordinals_are_not_biased_by_ordinal_base() {
    let mut image = TestImage::new();
    write_exports(&mut image);
    // Name ordinals are not biased by Base: index 0 is ordinal 5, not 5 - 5.
    image.put_u16(EXPORT_NAME_ORDINALS, 0);
    let pe = parse(&image.bytes).expect("image parses");
    let functions = pe.exports.expect("exports present").functions;
    assert_eq!(functions[0].name.as_deref(), Some("Exported"));
    assert_eq!(functions[0].ordinal, 5);
    assert_eq!(functions[1].name, None);
}
