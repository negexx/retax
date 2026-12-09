//! Layout and relocation, run on the fixtures from `common`. Each test starts from the zeroed image that
//! `load` reserves, `SizeOfImage` bytes long, and checks which bytes change.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the helpers below are not test functions, so clippy.toml's test allowances do not cover them; a bad offset or a failed setup in a helper is a test bug that should panic"
)]

mod common;

use common::{file, pe};
use retax_loader::{LoadError, layout, relocate};
use retax_pe::{PeFile, Relocation, RelocationBlock};

/// The zeroed image that `load` reserves for `pe`: `SizeOfImage` bytes.
fn blank_image(pe: &PeFile) -> Vec<u8> {
    vec![0; usize::try_from(pe.size_of_image).expect("SizeOfImage fits in usize")]
}

/// Asserts that `image[start..end]` holds only `byte`.
fn assert_filled(image: &[u8], start: usize, end: usize, byte: u8) {
    assert!(
        image[start..end].iter().all(|&b| b == byte),
        "{start:#x}..{end:#x} is not all {byte:#x}"
    );
}

/// Writes `bytes` at `rva`.
fn put(image: &mut [u8], rva: usize, bytes: &[u8]) {
    image[rva..rva + bytes.len()].copy_from_slice(bytes);
}

/// The little-endian u64 at `rva`.
fn read_u64(image: &[u8], rva: usize) -> u64 {
    let bytes: [u8; 8] = image[rva..rva + 8].try_into().expect("eight bytes");
    u64::from_le_bytes(bytes)
}

/// `pe()` with its relocation blocks replaced by `relocations`.
fn with_relocations(relocations: Vec<RelocationBlock>) -> PeFile {
    PeFile {
        relocations,
        ..pe()
    }
}

/// One block on `page_rva` with a single fixup of `kind` at `offset`.
fn fixup(page_rva: u32, offset: u16, kind: u8) -> Vec<RelocationBlock> {
    vec![RelocationBlock {
        page_rva,
        entries: vec![Relocation { kind, offset }],
    }]
}

#[test]
fn headers_and_sections_are_copied_to_their_rvas() {
    let pe = pe();
    let mut image = blank_image(&pe);
    layout(&pe, &file(), &mut image).expect("the fixture lays out");

    // The headers are copied as they are: the program compares its own ImageBase with its real base.
    assert_filled(&image, 0, 0x200, 0x11);
    assert_filled(&image, 0x200, 0x1000, 0);
    // `.text` has a virtual size of 0x100, below its raw size of 0x200, so only 0x100 bytes are copied.
    assert_filled(&image, 0x1000, 0x1100, 0x22);
    assert_filled(&image, 0x1100, 0x1200, 0);
    // `.data` has a virtual size of 0x1000, so the 0x200 bytes from the file are followed by zeros.
    assert_filled(&image, 0x2000, 0x2200, 0x33);
    assert_filled(&image, 0x2200, 0x3000, 0);
}

#[test]
fn a_section_whose_virtual_size_runs_past_the_image_is_refused() {
    let mut pe = pe();
    pe.sections[1].virtual_size = 0x1001;
    assert_eq!(
        layout(&pe, &file(), &mut blank_image(&pe)),
        Err(LoadError::OutOfBounds("section"))
    );
}

#[test]
fn a_section_whose_raw_data_lies_past_the_file_is_refused() {
    let mut pe = pe();
    pe.sections[1].raw_offset = 0x500;
    assert_eq!(
        layout(&pe, &file(), &mut blank_image(&pe)),
        Err(LoadError::OutOfBounds("section"))
    );
}

#[test]
fn a_section_whose_rva_plus_span_overflows_u32_is_refused() {
    // Each case's RVA plus its span is past 0xFFFF_FFFF. Wrapped to 32 bits, the sums would be 0x1000
    // and 0, which both lie inside the image, so a wrapping check would accept them.
    let cases = [(0xFFFF_F000, 0x2000, 0x200), (0xFFFF_FE00, 0, 0x200)];
    for (rva, virtual_size, raw_size) in cases {
        let mut pe = pe();
        pe.sections[1].virtual_address = rva;
        pe.sections[1].virtual_size = virtual_size;
        pe.sections[1].raw_size = raw_size;
        assert_eq!(
            layout(&pe, &file(), &mut blank_image(&pe)),
            Err(LoadError::OutOfBounds("section")),
            "RVA {rva:#x}, virtual size {virtual_size:#x}, raw size {raw_size:#x}"
        );
    }
}

#[test]
fn headers_longer_than_the_file_or_the_image_are_refused() {
    let longer_than_the_file = PeFile {
        size_of_headers: 0x800,
        ..pe()
    };
    assert_eq!(
        layout(
            &longer_than_the_file,
            &file(),
            &mut blank_image(&longer_than_the_file)
        ),
        Err(LoadError::OutOfBounds("headers"))
    );

    // A 0x4000-byte file holds 0x3001 bytes of headers, but the 0x3000-byte image does not.
    let longer_than_the_image = PeFile {
        size_of_headers: 0x3001,
        ..pe()
    };
    let big_file = vec![0x11u8; 0x4000];
    assert_eq!(
        layout(
            &longer_than_the_image,
            &big_file,
            &mut blank_image(&longer_than_the_image)
        ),
        Err(LoadError::OutOfBounds("headers"))
    );
}

#[test]
fn an_image_that_is_not_size_of_image_bytes_is_refused() {
    let pe = pe();
    for len in [0x2FFF, 0x3001] {
        assert_eq!(
            layout(&pe, &file(), &mut vec![0u8; len]),
            Err(LoadError::OutOfBounds("image")),
            "image of {len:#x} bytes"
        );
    }
}

#[test]
fn extreme_section_fields_are_refused_without_a_panic() {
    let extremes = [0, 0x1000, 0xFFFF_F000, u32::MAX];
    for va in extremes {
        for virtual_size in extremes {
            for raw_offset in extremes {
                for raw_size in extremes {
                    let mut pe = pe();
                    pe.sections[1].virtual_address = va;
                    pe.sections[1].virtual_size = virtual_size;
                    pe.sections[1].raw_offset = raw_offset;
                    pe.sections[1].raw_size = raw_size;
                    let result = layout(&pe, &file(), &mut blank_image(&pe));
                    assert!(
                        matches!(result, Ok(()) | Err(LoadError::OutOfBounds("section"))),
                        "RVA {va:#x}, virtual size {virtual_size:#x}, raw {raw_offset:#x} and {raw_size:#x}: {result:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_dir64_fixup_adds_the_difference_between_the_bases() {
    let pe = with_relocations(fixup(0x2000, 8, 10));
    let mut image = blank_image(&pe);
    put(&mut image, 0x2008, &0x1_4000_1234u64.to_le_bytes());
    relocate(&pe, &mut image, 0x2_0000_0000).expect("a fixup inside the image is applied");
    assert_eq!(read_u64(&image, 0x2008), 0x2_0000_1234);

    // A base below the preferred one gives a negative difference, which wraps.
    let mut image = blank_image(&pe);
    put(&mut image, 0x2008, &0x1_4000_1234u64.to_le_bytes());
    relocate(&pe, &mut image, 0x1000_0000).expect("a fixup inside the image is applied");
    assert_eq!(read_u64(&image, 0x2008), 0x1000_1234);
}

#[test]
fn the_last_fixup_that_fits_is_applied_and_the_next_one_is_refused() {
    // Offset 0xFF8 on page 0x2000 ends exactly at the image's end, 0x3000.
    let pe = with_relocations(fixup(0x2000, 0xFF8, 10));
    let mut image = blank_image(&pe);
    put(&mut image, 0x2FF8, &0x1_4000_0000u64.to_le_bytes());
    relocate(&pe, &mut image, 0x1_5000_0000).expect("offset 0xFF8 fits");
    assert_eq!(read_u64(&image, 0x2FF8), 0x1_5000_0000);

    // Offset 0xFF9 would end at 0x3001.
    let pe = with_relocations(fixup(0x2000, 0xFF9, 10));
    assert_eq!(
        relocate(&pe, &mut blank_image(&pe), 0x1_5000_0000),
        Err(LoadError::OutOfBounds("relocation"))
    );
}

#[test]
fn a_page_rva_near_u32_max_is_refused_without_overflow() {
    // Each page plus its offset, or plus the 8 bytes of the fixup, is past 0xFFFF_FFFF. Wrapped to 32
    // bits, the first sum would be 0xFFE, inside the image, and the second would be 0.
    for (page_rva, offset) in [(0xFFFF_FFFF, 0xFFF), (0xFFFF_FFF8, 0)] {
        let pe = with_relocations(fixup(page_rva, offset, 10));
        assert_eq!(
            relocate(&pe, &mut blank_image(&pe), 0x2_0000_0000),
            Err(LoadError::OutOfBounds("relocation")),
            "page {page_rva:#x} with offset {offset:#x}"
        );
    }
}

#[test]
fn extreme_fixups_are_refused_without_a_panic() {
    let pages = [0, 0x2FF8, 0xFFFF_F000, u32::MAX];
    let offsets = [0, 0xFF8, 0xFFF];
    for page_rva in pages {
        for offset in offsets {
            let pe = with_relocations(fixup(page_rva, offset, 10));
            let result = relocate(&pe, &mut blank_image(&pe), 0x2_0000_0000);
            assert!(
                matches!(result, Ok(()) | Err(LoadError::OutOfBounds("relocation"))),
                "page {page_rva:#x} with offset {offset:#x}: {result:?}"
            );
        }
    }
}

#[test]
fn an_unsupported_relocation_type_is_refused() {
    let pe = with_relocations(fixup(0x2000, 0, 3));
    assert_eq!(
        relocate(&pe, &mut blank_image(&pe), 0x2_0000_0000),
        Err(LoadError::Refused(
            "unsupported relocation type 3".to_string()
        ))
    );
}
