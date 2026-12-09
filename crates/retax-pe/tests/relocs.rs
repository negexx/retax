#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "the helpers lay out test tables at constant offsets and slice the image they build; a bad offset is a test bug that should panic"
)]

mod common;

use common::{
    OPTIONAL, RELOC_BLOCK, RUNTIME_FUNCTIONS, SECTION_TABLE, TestImage, full_image,
    write_exceptions, write_relocs,
};
use retax_pe::{
    MAX_EXCEPTION_ENTRIES, MAX_RELOCATIONS, PeError, Relocation, RelocationBlock, RuntimeFunction,
    parse,
};

/// An image whose `.rdata` section covers all `len` bytes, so a test can lay out tables of any size.
fn image_of_len(len: u32) -> TestImage {
    let mut image = TestImage::new();
    image.bytes.resize(len as usize, 0);
    let size = len - 0x1000;
    image.put_u32(SECTION_TABLE + 8, size);
    image.put_u32(SECTION_TABLE + 16, size);
    image
}

/// An image whose one relocation block holds `count` kind-10 entries and no padding.
fn image_with_relocations(count: u32) -> TestImage {
    let size = 8 + 2 * count;
    let mut image = image_of_len(RELOC_BLOCK + size);
    image.put_u32(RELOC_BLOCK, 0x1000);
    image.put_u32(RELOC_BLOCK + 4, size);
    let entries = (RELOC_BLOCK + 8) as usize..(RELOC_BLOCK + size) as usize;
    let (pairs, _) = image.bytes[entries].as_chunks_mut::<2>();
    for pair in pairs {
        pair.copy_from_slice(&0xA000u16.to_le_bytes());
    }
    image.set_dir(5, RELOC_BLOCK, size);
    image
}

/// An image whose exception directory holds `count` zeroed runtime functions.
fn image_with_exceptions(count: u32) -> TestImage {
    let size = 12 * count;
    let mut image = image_of_len(RUNTIME_FUNCTIONS + size);
    image.set_dir(3, RUNTIME_FUNCTIONS, size);
    image
}

/// An image with the two runtime functions of `write_exceptions`, and a `size`-byte exception
/// directory at them whose last 4 bytes are `tail`.
fn image_with_exception_tail(size: u32, tail: u32) -> TestImage {
    let mut image = TestImage::new();
    write_exceptions(&mut image);
    image.put_u32(RUNTIME_FUNCTIONS + size - 4, tail);
    image.set_dir(3, RUNTIME_FUNCTIONS, size);
    image
}

#[test]
fn relocation_block_keeps_fixups_and_drops_padding() {
    let mut image = TestImage::new();
    write_relocs(&mut image);
    let pe = parse(&image.bytes).expect("image with relocations parses");
    assert_eq!(
        pe.relocations,
        vec![RelocationBlock {
            page_rva: 0x1000,
            entries: vec![
                Relocation {
                    kind: 10,
                    offset: 0x010,
                },
                Relocation {
                    kind: 10,
                    offset: 0x020,
                },
            ],
        }]
    );
}

#[test]
fn exception_table_reads_runtime_functions() {
    let mut image = TestImage::new();
    write_exceptions(&mut image);
    let pe = parse(&image.bytes).expect("image with exceptions parses");
    assert_eq!(
        pe.exceptions,
        vec![
            RuntimeFunction {
                begin_rva: 0x1000,
                end_rva: 0x1040,
                unwind_info_rva: 0x3500,
            },
            RuntimeFunction {
                begin_rva: 0x1040,
                end_rva: 0x1080,
                unwind_info_rva: 0x3510,
            },
        ]
    );
}

#[test]
fn full_image_fills_every_field() {
    let pe = parse(&full_image().bytes).expect("full image parses");
    assert_eq!(pe.imports.len(), 1);
    assert_eq!(pe.delay_imports.len(), 1);
    assert!(pe.exports.is_some());
    assert!(pe.tls.is_some());
    assert_eq!(pe.relocations.len(), 1);
    assert_eq!(pe.exceptions.len(), 2);
}

#[test]
fn block_size_zero_is_malformed() {
    let mut image = TestImage::new();
    write_relocs(&mut image);
    image.put_u32(RELOC_BLOCK + 4, 0);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "base relocation block",
        })
    );
}

#[test]
fn odd_block_size_is_malformed() {
    let mut image = TestImage::new();
    write_relocs(&mut image);
    image.put_u32(RELOC_BLOCK + 4, 13);
    // The directory is 13 bytes too, so no byte is left over for another check to reject.
    image.set_dir(5, RELOC_BLOCK, 13);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "base relocation block",
        })
    );
}

#[test]
fn block_larger_than_the_directory_is_malformed() {
    let mut image = TestImage::new();
    write_relocs(&mut image);
    image.set_dir(5, RELOC_BLOCK, 12);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "base relocation block",
        })
    );
}

#[test]
fn directory_shorter_than_a_block_header_is_malformed() {
    let mut image = TestImage::new();
    write_relocs(&mut image);
    image.set_dir(5, RELOC_BLOCK, 4);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "base relocation block",
        })
    );
}

#[test]
fn relocation_directory_size_past_the_input_is_out_of_bounds() {
    // The size is checked against the mapped input before any block is read.
    let mut image = TestImage::new();
    image.set_dir(5, RELOC_BLOCK, u32::MAX);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::RvaOutOfBounds {
            what: "base relocation directory",
            rva: RELOC_BLOCK,
        })
    );
}

#[test]
fn header_only_blocks_are_dropped_and_bounded_by_the_directory() {
    // 512 blocks of 8 bytes fill the directory, which is 4096 bytes: the rest of the section.
    let mut image = TestImage::new();
    for index in 0..512 {
        image.put_u32(RELOC_BLOCK + 8 * index, 0x1000 + index);
        image.put_u32(RELOC_BLOCK + 8 * index + 4, 8);
    }
    image.set_dir(5, RELOC_BLOCK, 4096);
    let pe = parse(&image.bytes).expect("image parses");
    assert_eq!(pe.relocations, Vec::new());
}

#[test]
fn all_padding_block_is_dropped_next_to_a_real_one() {
    let mut image = TestImage::new();
    // Block 0: page 0x1000 with two padding entries (zero) and no fixups. The loop must step past it.
    image.put_u32(RELOC_BLOCK, 0x1000);
    image.put_u32(RELOC_BLOCK + 4, 12);
    // Block 1: page 0x2000 with one kind-10 fixup at offset 0x010, then a padding entry.
    image.put_u32(RELOC_BLOCK + 12, 0x2000);
    image.put_u32(RELOC_BLOCK + 16, 12);
    image.put_u16(RELOC_BLOCK + 20, 0xA010);
    image.set_dir(5, RELOC_BLOCK, 24);
    let pe = parse(&image.bytes).expect("image parses");
    assert_eq!(
        pe.relocations,
        vec![RelocationBlock {
            page_rva: 0x2000,
            entries: vec![Relocation {
                kind: 10,
                offset: 0x010,
            }],
        }]
    );
}

#[test]
fn exception_directory_size_not_a_multiple_of_12_is_malformed() {
    let mut image = TestImage::new();
    write_exceptions(&mut image);
    image.set_dir(3, RUNTIME_FUNCTIONS, 13);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "exception directory",
        })
    );
}

#[test]
fn exception_table_ending_in_a_terminator_gives_its_entries() {
    // 12n+4 bytes: the two entries, then the 0xFFFFFFFF terminator, which is not an entry.
    let pe = parse(&image_with_exception_tail(28, 0xFFFF_FFFF).bytes)
        .expect("table with a terminator parses");
    assert_eq!(
        pe.exceptions,
        vec![
            RuntimeFunction {
                begin_rva: 0x1000,
                end_rva: 0x1040,
                unwind_info_rva: 0x3500,
            },
            RuntimeFunction {
                begin_rva: 0x1040,
                end_rva: 0x1080,
                unwind_info_rva: 0x3510,
            },
        ]
    );
}

#[test]
fn exception_directory_of_only_a_terminator_has_no_entries() {
    // The directory is the terminator alone, at the table's first word. The two functions written
    // after it lie outside the directory, so they are not read.
    let pe = parse(&image_with_exception_tail(4, 0xFFFF_FFFF).bytes)
        .expect("terminator-only table parses");
    assert_eq!(pe.exceptions, Vec::new());
}

#[test]
fn exception_table_ending_in_other_bytes_is_malformed() {
    for tail in [0x0000_0000, 0xFFFF_FFFE, 0x0FFF_FFFF] {
        assert_eq!(
            parse(&image_with_exception_tail(28, tail).bytes),
            Err(PeError::Malformed {
                what: "exception directory",
            }),
            "tail {tail:#010x}"
        );
    }
}

#[test]
fn exception_directory_of_another_remainder_ending_in_a_terminator_is_malformed() {
    // 12n+8 with a terminator-shaped last word: only a size of 12n+4 may end in a terminator.
    assert_eq!(
        parse(&image_with_exception_tail(32, 0xFFFF_FFFF).bytes),
        Err(PeError::Malformed {
            what: "exception directory",
        })
    );
}

#[test]
fn exception_directory_past_the_end_of_the_file_is_truncated() {
    // SizeOfHeaders is 0x5000, so RVA 0x3FF8 maps to file offset 0x3FF8 with 0x1008 bytes mapped.
    // The 16-byte directory (an entry and a terminator) ends at 0x4008, past the 0x4000-byte input.
    // The whole directory is range-checked before any entry or the terminator is read.
    let mut image = TestImage::new();
    image.put_u32(OPTIONAL + 60, 0x5000);
    image.set_dir(3, 0x3FF8, 16);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Truncated {
            what: "exception directory",
            offset: 0x3FF8,
        })
    );
}

#[test]
fn exception_count_over_the_limit_is_too_many() {
    // The count is checked from the directory size, before the table is read.
    let mut image = TestImage::new();
    image.set_dir(3, RUNTIME_FUNCTIONS, 12 * (MAX_EXCEPTION_ENTRIES + 1));
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::TooMany {
            what: "exception entries",
            limit: MAX_EXCEPTION_ENTRIES,
        })
    );
}

#[test]
fn exception_count_with_a_terminator_over_the_limit_is_too_many() {
    // 12n+4 bytes are n entries and a terminator, so this is MAX_EXCEPTION_ENTRIES + 1 entries.
    // The count is checked from the directory size, before the table is read.
    let mut image = TestImage::new();
    image.set_dir(3, RUNTIME_FUNCTIONS, 12 * (MAX_EXCEPTION_ENTRIES + 1) + 4);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::TooMany {
            what: "exception entries",
            limit: MAX_EXCEPTION_ENTRIES,
        })
    );
}

#[test]
fn exactly_max_exception_entries_is_accepted() {
    let pe = parse(&image_with_exceptions(MAX_EXCEPTION_ENTRIES).bytes)
        .expect("exception table at the limit parses");
    assert_eq!(pe.exceptions.len(), MAX_EXCEPTION_ENTRIES as usize);
}

#[test]
fn exactly_max_relocations_is_accepted() {
    let pe = parse(&image_with_relocations(MAX_RELOCATIONS).bytes)
        .expect("relocations at the limit parse");
    assert_eq!(pe.relocations.len(), 1);
    assert_eq!(pe.relocations[0].entries.len(), MAX_RELOCATIONS as usize);
}

#[test]
fn relocations_over_the_limit_are_too_many() {
    assert_eq!(
        parse(&image_with_relocations(MAX_RELOCATIONS + 1).bytes),
        Err(PeError::TooMany {
            what: "relocations",
            limit: MAX_RELOCATIONS,
        })
    );
}
