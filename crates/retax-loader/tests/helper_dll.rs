//! The helper DLL's bytes, read back with `retax_pe::parse`. Windows is not involved here: step 5
//! loads the same bytes for real.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "the tests compute expected addresses and sizes from constants, and an overflow there is a test bug"
)]

use retax_loader::{HELPER_IMAGE_BASE, LoadError, MAX_TLS_TEMPLATE, helper_dll};
use retax_pe::{DataDirectory, Relocation, RelocationBlock, Section, Tls, parse};

/// The characteristics that the tests pass. The TLS directory must carry them through unchanged.
const CHARACTERISTICS: u32 = 0x0030_0000;

#[test]
fn a_40_byte_template_gives_the_layout_that_windows_needs() {
    let template: Vec<u8> = (1..=40).collect();
    let bytes = helper_dll(&template, CHARACTERISTICS).expect("a 40-byte template is accepted");
    let pe = parse(&bytes).expect("the helper DLL parses");
    let base = HELPER_IMAGE_BASE;

    assert_ne!(pe.characteristics & 0x2000, 0, "the file is a DLL");
    assert_eq!(pe.dll_characteristics, 0x0160);
    assert_eq!(pe.entry_point_rva, 0);
    assert_eq!(pe.size_of_image, 0x2000);
    assert_eq!(
        pe.data_directories.get(1),
        Some(&DataDirectory {
            rva: 0x1068,
            size: 20,
        }),
        "the import directory is one empty descriptor after the template"
    );
    assert_eq!(
        pe.sections,
        vec![Section {
            name: ".data".to_string(),
            virtual_address: 0x1000,
            virtual_size: 0x7C,
            raw_offset: 0x200,
            raw_size: 0x200,
            characteristics: 0xC000_0040,
        }]
    );
    assert_eq!(
        pe.tls,
        Some(Tls {
            raw_data_start_va: base + 0x1040,
            raw_data_end_va: base + 0x1068,
            address_of_index_va: base + 0x1028,
            callbacks_va: 0,
            size_of_zero_fill: 0,
            characteristics: CHARACTERISTICS,
            callbacks: Vec::new(),
        })
    );
    assert_eq!(
        pe.relocations,
        vec![RelocationBlock {
            page_rva: 0x1000,
            entries: vec![
                Relocation {
                    kind: 10,
                    offset: 0,
                },
                Relocation {
                    kind: 10,
                    offset: 8,
                },
                Relocation {
                    kind: 10,
                    offset: 0x10,
                },
            ],
        }]
    );
    assert!(pe.imports.is_empty(), "the helper imports nothing");
    assert!(
        pe.delay_imports.is_empty(),
        "the helper has no delay imports"
    );
    assert!(pe.exports.is_none(), "the helper exports nothing");
    assert_eq!(
        bytes.get(0x228..0x22C),
        Some(&[0xFF; 4][..]),
        "the index slot starts as the sentinel"
    );
    // The file is 0x200 + R bytes, with R the 0x200-aligned size of the 0x40-byte block, the template and the
    // empty import directory.
    assert_eq!(bytes.len(), 0x400, "the file is 0x200 + R bytes");
    assert_eq!(
        bytes.get(0x240..0x240 + template.len()),
        Some(template.as_slice()),
        "the template starts at 0x240"
    );
    assert!(
        bytes
            .iter()
            .skip(0x240 + template.len())
            .all(|&byte| byte == 0),
        "the rest of the file is zero padding"
    );
}

#[test]
fn an_empty_template_still_gives_a_directory() {
    let bytes = helper_dll(&[], CHARACTERISTICS).expect("an empty template is accepted");
    let pe = parse(&bytes).expect("the helper DLL parses");
    let tls = pe.tls.expect("the TLS directory is present");
    assert_eq!(tls.raw_data_start_va, HELPER_IMAGE_BASE + 0x1040);
    assert_eq!(tls.raw_data_end_va, tls.raw_data_start_va);
}

#[test]
fn a_template_of_exactly_the_limit_is_accepted() {
    let limit = usize::try_from(MAX_TLS_TEMPLATE).expect("the limit fits in usize");
    let template = vec![0u8; limit];
    let bytes =
        helper_dll(&template, CHARACTERISTICS).expect("a template at the limit is accepted");
    let pe = parse(&bytes).expect("the helper DLL parses");
    let tls = pe.tls.expect("the TLS directory is present");
    assert_eq!(
        tls.raw_data_end_va,
        HELPER_IMAGE_BASE + 0x1040 + u64::from(MAX_TLS_TEMPLATE)
    );
}

#[test]
fn a_template_over_the_limit_is_refused() {
    let over = usize::try_from(MAX_TLS_TEMPLATE).expect("the limit fits in usize") + 1;
    let error = helper_dll(&vec![0u8; over], CHARACTERISTICS)
        .expect_err("a template over the limit is refused");
    assert_eq!(
        error,
        LoadError::Refused(format!("per-thread data of {over} bytes is over the limit"))
    );
}
