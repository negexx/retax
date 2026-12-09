//! The page protections and the exception table, run on `pe()` and on small changes to it. `pe()` has `.text`
//! at RVA 0x1000, which is executable and readable, and `.data` at RVA 0x2000, which is readable and writable.
//! Its headers are 0x200 bytes long and its image is 0x3000 bytes.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the helpers below are not test functions, so clippy.toml's test allowances do not cover them; a bad index or a failed setup in a helper is a test bug that should panic"
)]

mod common;

use common::{file, pe};
use retax_loader::{LoadError, Protection, layout, protection_plan};
use retax_pe::{DataDirectory, PeFile, RuntimeFunction, Section};
use windows_sys::Win32::System::Memory::{
    PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, PAGE_READONLY,
    PAGE_READWRITE,
};

/// `pe()` with the section at `index` changed by `edit`. Index 0 is `.text` and index 1 is `.data`.
fn with_section(index: usize, edit: impl FnOnce(&mut Section)) -> PeFile {
    let mut pe = pe();
    edit(&mut pe.sections[index]);
    pe
}

/// A `Protection` for the range at `rva` with `size` bytes and `flags`.
fn protection(rva: u32, size: u32, flags: u32) -> Protection {
    Protection { rva, size, flags }
}

/// The plan for `pe()`: read-only headers, `.text` as execute and read, and `.data` as read and write.
fn fixture_plan() -> Vec<Protection> {
    vec![
        protection(0, 0x1000, PAGE_READONLY),
        protection(0x1000, 0x1000, PAGE_EXECUTE_READ),
        protection(0x2000, 0x1000, PAGE_READWRITE),
    ]
}

/// `retax_loader::exception_table` with `fixture_plan()`, for the tests whose unwind infos are all in readable memory.
fn exception_table(pe: &PeFile, image: &[u8]) -> Result<Option<(u32, u32)>, LoadError> {
    retax_loader::exception_table(pe, image, &fixture_plan())
}

/// `fixture_plan()` with `.text` protected by `flags` instead.
fn text_plan(flags: u32) -> Vec<Protection> {
    let mut plan = fixture_plan();
    plan[1].flags = flags;
    plan
}

/// The refusal for an unwind info that the loader counts as unreadable.
fn unreadable() -> LoadError {
    LoadError::Refused("an unwind info is in memory that cannot be read".to_string())
}

/// `pe()` with its exception directory at `rva`, `size` bytes long. Its list of parsed entries stays empty, so
/// `exception_table` has to read the table from the image.
fn with_directory(rva: u32, size: u32) -> PeFile {
    let mut pe = pe();
    pe.data_directories[3] = DataDirectory { rva, size };
    pe
}

/// A `RUNTIME_FUNCTION` for code at `begin..end` whose unwind info is at `unwind`.
fn entry(begin: u32, end: u32, unwind: u32) -> RuntimeFunction {
    RuntimeFunction {
        begin_rva: begin,
        end_rva: end,
        unwind_info_rva: unwind,
    }
}

/// `rva` as an index into an image.
fn index(rva: u32) -> usize {
    usize::try_from(rva).expect("an RVA fits in usize")
}

/// A zeroed image of `size` bytes with each `(rva, bytes)` written at its RVA. A part that runs past the end is
/// cut short, so a table or unwind info at the end of the image is only partly written.
fn image_of_size(size: u32, parts: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut image = vec![0; index(size)];
    for (rva, bytes) in parts {
        for (slot, &byte) in image.iter_mut().skip(index(*rva)).zip(bytes) {
            *slot = byte;
        }
    }
    image
}

/// The bytes of a table: 12 bytes for each `(begin, end, unwind)`, each a little-endian u32.
fn table_bytes(entries: &[(u32, u32, u32)]) -> Vec<u8> {
    entries
        .iter()
        .flat_map(|&(begin, end, unwind)| [begin, end, unwind])
        .flat_map(u32::to_le_bytes)
        .collect()
}

/// The four-byte header of an unwind info, with `flags` (the high five bits of its first byte) and `codes` as its
/// count of codes. Version 1 is in the low three bits. The codes themselves are left as zeros, so the check reads each
/// of them as `UWOP_PUSH_NONVOL`, which takes one slot.
fn unwind_header(flags: u8, codes: u8) -> Vec<u8> {
    vec![0x01 | (flags << 3), 0, codes, 0]
}

/// `pe()` with its exception directory at `rva` for `entries`, and the image that holds the table. Each entry's
/// unwind info is a plain header at its RVA.
fn table(rva: u32, entries: &[(u32, u32, u32)]) -> (PeFile, Vec<u8>) {
    let size = u32::try_from(12 * entries.len()).expect("a few entries");
    let mut parts = vec![(rva, table_bytes(entries))];
    parts.extend(
        entries
            .iter()
            .map(|&(_, _, unwind)| (unwind, unwind_header(0, 0))),
    );
    (with_directory(rva, size), image_of_size(0x3000, &parts))
}

/// `pe()` with its exception directory at 0x2100 for one entry of code at 0x1000..0x1100, whose unwind info is at
/// 0x2200 and is `unwind`, and the image that holds them.
fn single(unwind: Vec<u8>) -> (PeFile, Vec<u8>) {
    let parts = [
        (0x2100, table_bytes(&[(0x1000, 0x1100, 0x2200)])),
        (0x2200, unwind),
    ];
    (with_directory(0x2100, 12), image_of_size(0x3000, &parts))
}

/// The bytes of an unwind info with the chain flag and no codes, followed by the chained entry `chained`.
fn chain_info(chained: (u32, u32, u32)) -> Vec<u8> {
    let mut bytes = unwind_header(0x4, 0);
    bytes.extend(table_bytes(&[chained]));
    bytes
}

/// `pe()` with its exception directory at 0x2100 for one entry of code at 0x1000..0x1100, whose unwind info at 0x2200
/// is `chain_info(chained)`, and the image that holds them, with `others` written on top.
fn chained_table(chained: (u32, u32, u32), others: &[(u32, Vec<u8>)]) -> (PeFile, Vec<u8>) {
    let mut parts = vec![
        (0x2100, table_bytes(&[(0x1000, 0x1100, 0x2200)])),
        (0x2200, chain_info(chained)),
    ];
    parts.extend_from_slice(others);
    (with_directory(0x2100, 12), image_of_size(0x3000, &parts))
}

/// `pe()` with its exception directory at 0x2100 for one entry of code at 0x1000..0x1100, and the image of a chain with
/// `links` chained entries. The entry's unwind info is at 0x2200. Each unwind info in the chain is 16 bytes: its header
/// and the chained entry after it, which reaches the next unwind info, 16 bytes on. The last one is a plain header.
fn chain_of(links: u32) -> (PeFile, Vec<u8>) {
    let mut parts = vec![(0x2100, table_bytes(&[(0x1000, 0x1100, 0x2200)]))];
    for link in 0..links {
        let unwind = 0x2200 + 16 * link;
        parts.push((unwind, chain_info((0x1000, 0x1100, unwind + 16))));
    }
    parts.push((0x2200 + 16 * links, unwind_header(0, 0)));
    (with_directory(0x2100, 12), image_of_size(0x3000, &parts))
}

/// The refusal for entries that are out of order or overlap.
fn not_sorted() -> LoadError {
    LoadError::Refused("the exception table is not sorted or its entries overlap".to_string())
}

/// The refusal for a chain that has more than 32 chained entries, or that comes back to an unwind info it reached.
fn too_long_or_loops() -> LoadError {
    LoadError::Refused("the unwind info chain is too long or loops".to_string())
}

#[test]
fn the_fixture_gets_read_only_headers_then_each_section_its_protection() {
    assert_eq!(protection_plan(&pe()), Ok(fixture_plan()));
}

#[test]
fn each_combination_of_execute_write_and_read_gets_one_protection() {
    // Execute and write choose the protection first. Read alone separates read-only from no access.
    let cases = [
        (0xE000_0000, PAGE_EXECUTE_READWRITE),
        (0xA000_0000, PAGE_EXECUTE_READWRITE),
        (0x6000_0000, PAGE_EXECUTE_READ),
        (0x2000_0000, PAGE_EXECUTE),
        (0xC000_0000, PAGE_READWRITE),
        (0x8000_0000, PAGE_READWRITE),
        (0x4000_0000, PAGE_READONLY),
        (0x0000_0000, PAGE_NOACCESS),
    ];
    for (characteristics, flags) in cases {
        let pe = with_section(1, |s| s.characteristics = characteristics);
        let plan = protection_plan(&pe).expect("the section is accepted");
        assert_eq!(plan[2].flags, flags, "characteristics {characteristics:#x}");
    }
}

#[test]
fn a_section_that_is_not_page_aligned_is_refused() {
    let pe = with_section(0, |s| s.virtual_address = 0x1100);
    assert_eq!(
        protection_plan(&pe),
        Err(LoadError::Refused(
            "section \".text\" is not page-aligned after the headers".to_string()
        ))
    );
}

#[test]
fn a_section_that_starts_inside_the_headers_is_refused_and_named() {
    // The headers now end at 0x1800, past the page at 0x1000 where `.text` starts.
    let pe = PeFile {
        size_of_headers: 0x1800,
        ..pe()
    };
    assert_eq!(
        protection_plan(&pe),
        Err(LoadError::Refused(
            "section \".text\" is not page-aligned after the headers".to_string()
        ))
    );
}

#[test]
fn a_section_that_starts_where_the_headers_end_is_accepted() {
    let pe = PeFile {
        size_of_headers: 0x1000,
        ..pe()
    };
    assert_eq!(protection_plan(&pe), Ok(fixture_plan()));
}

#[test]
fn a_section_that_runs_past_the_image_is_refused() {
    // `.data` now ends at 0x3001, one byte past the end of the image.
    let pe = with_section(1, |s| s.virtual_size = 0x1001);
    assert_eq!(protection_plan(&pe), Err(LoadError::OutOfBounds("section")));
}

#[test]
fn overlapping_sections_are_refused_and_the_later_one_is_named() {
    // `.text` now runs to 0x2800, into `.data`.
    let pe = with_section(0, |s| s.virtual_size = 0x1800);
    assert_eq!(
        protection_plan(&pe),
        Err(LoadError::Refused(
            "section \".data\" overlaps another section".to_string()
        ))
    );
}

#[test]
fn sections_that_touch_but_do_not_overlap_are_accepted() {
    // `.text` now ends at 0x2000, exactly where `.data` starts.
    let pe = with_section(0, |s| s.virtual_size = 0x1000);
    assert_eq!(protection_plan(&pe), Ok(fixture_plan()));
}

#[test]
fn a_section_name_is_quoted_in_the_refusal() {
    // `.data` now starts at 0x1000, on top of `.text`, and its name holds a newline and a quote.
    let mut pe = pe();
    pe.sections[1].name = "x\ny\"".to_string();
    pe.sections[1].virtual_address = 0x1000;
    assert_eq!(
        protection_plan(&pe),
        Err(LoadError::Refused(
            "section \"x\\ny\\\"\" overlaps another section".to_string()
        ))
    );
}

#[test]
fn a_section_with_no_span_is_skipped() {
    // This section is not page-aligned, but it has no memory to protect, so it gets no range and no refusal.
    let mut pe = pe();
    pe.sections.push(Section {
        name: ".empty".to_string(),
        virtual_address: 0x1100,
        virtual_size: 0,
        raw_offset: 0,
        raw_size: 0,
        characteristics: 0x6000_0020,
    });
    assert_eq!(protection_plan(&pe), Ok(fixture_plan()));
}

#[test]
fn a_section_at_the_end_of_an_image_is_cut_short_to_the_image() {
    // The image now ends at 0x2800, so `.data`'s page is cut short after 0x800 bytes.
    let pe = PeFile {
        size_of_image: 0x2800,
        ..with_section(1, |s| s.virtual_size = 0x800)
    };
    assert_eq!(
        protection_plan(&pe),
        Ok(vec![
            protection(0, 0x1000, PAGE_READONLY),
            protection(0x1000, 0x1000, PAGE_EXECUTE_READ),
            protection(0x2000, 0x800, PAGE_READWRITE),
        ])
    );
}

#[test]
fn a_small_image_gets_a_read_only_range_no_larger_than_itself() {
    // With no sections, the headers' page is cut short at the end of the image.
    let pe = PeFile {
        size_of_image: 0x800,
        sections: Vec::new(),
        ..pe()
    };
    assert_eq!(
        protection_plan(&pe),
        Ok(vec![protection(0, 0x800, PAGE_READONLY)])
    );
}

#[test]
fn a_program_without_entries_has_no_exception_table() {
    let zeroed = image_of_size(0x3000, &[]);

    // No directory at all.
    let absent = PeFile {
        data_directories: Vec::new(),
        ..pe()
    };
    assert_eq!(exception_table(&absent, &zeroed), Ok(None));

    // A directory with neither an RVA nor a size is absent too.
    assert_eq!(exception_table(&with_directory(0, 0), &zeroed), Ok(None));

    // A directory with an RVA and no size lists no entries.
    assert_eq!(
        exception_table(&with_directory(0x2100, 0), &zeroed),
        Ok(None)
    );
}

#[test]
fn a_size_that_is_not_a_multiple_of_12_is_refused() {
    // The image holds the four-byte terminator that .NET ReadyToRun images end with. A size of 12n + 4 counts that
    // word, and the loader refuses such a size as well.
    let image = image_of_size(0x3000, &[(0x2100, u32::MAX.to_le_bytes().to_vec())]);
    for size in [4, 16, 23] {
        assert_eq!(
            exception_table(&with_directory(0x2100, size), &image),
            Err(LoadError::Refused(
                "the exception table size is not a multiple of 12".to_string()
            )),
            "size {size}"
        );
    }
}

#[test]
fn a_sorted_table_of_disjoint_entries_is_accepted() {
    // The second entry begins where the first one ends. That touches, and does not overlap.
    let (pe, image) = table(
        0x2100,
        &[(0x1000, 0x1100, 0x2200), (0x1100, 0x1200, 0x2210)],
    );
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x2100, 2))));
}

#[test]
fn an_unaligned_exception_table_is_refused() {
    let (pe, image) = table(0x2102, &[(0x1000, 0x1100, 0x2200)]);
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::Refused(
            "the exception table is not aligned".to_string()
        ))
    );
}

#[test]
fn an_exception_table_that_runs_past_the_image_is_refused() {
    // Two entries of 12 bytes from 0x2FF0 end at 0x3008.
    let (pe, image) = table(
        0x2FF0,
        &[(0x1000, 0x1100, 0x2200), (0x1100, 0x1200, 0x2210)],
    );
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::OutOfBounds("exception table"))
    );
}

#[test]
fn an_entry_that_ends_past_the_image_is_refused() {
    let (pe, image) = table(0x2100, &[(0x1000, 0x3001, 0x2200)]);
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::OutOfBounds("exception table"))
    );
}

#[test]
fn an_entry_whose_code_range_is_empty_or_reversed_is_refused() {
    for (begin, end) in [(0x1100, 0x1100), (0x1200, 0x1100)] {
        let (pe, image) = table(0x2100, &[(begin, end, 0x2200)]);
        assert_eq!(
            exception_table(&pe, &image),
            Err(LoadError::OutOfBounds("exception table")),
            "code range {begin:#x}..{end:#x}"
        );
    }
}

#[test]
fn an_unaligned_unwind_info_near_the_end_is_refused() {
    // 0x2FFE is not a multiple of 4, so it is refused as unaligned before its header is read. The header would end at
    // 0x3002, past the image. A header that starts at an aligned RVA and runs past the image is a separate test.
    let (pe, image) = table(0x2100, &[(0x1000, 0x1100, 0x2FFE)]);
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::Refused(
            "the unwind info is not aligned".to_string()
        ))
    );
}

#[test]
fn an_unwind_info_rva_that_is_not_a_multiple_of_4_is_refused() {
    for unwind in [0x2201, 0x2202, 0x2203] {
        let (pe, image) = table(0x2100, &[(0x1000, 0x1100, unwind)]);
        assert_eq!(
            exception_table(&pe, &image),
            Err(LoadError::Refused(
                "the unwind info is not aligned".to_string()
            )),
            "unwind info at {unwind:#x}"
        );
    }
}

#[test]
fn an_unsorted_exception_table_is_refused() {
    // The second entry lies wholly before the first, so the entries are out of order. They do not overlap.
    let (pe, image) = table(
        0x2100,
        &[(0x1100, 0x1200, 0x2200), (0x1000, 0x1100, 0x2210)],
    );
    assert_eq!(exception_table(&pe, &image), Err(not_sorted()));
}

#[test]
fn an_overlapping_exception_table_is_refused() {
    // In the first table the second entry begins inside the first. In the second, both begin at 0x1000.
    let tables = [
        vec![(0x1000, 0x1200, 0x2200), (0x1100, 0x1300, 0x2210)],
        vec![(0x1000, 0x1100, 0x2200), (0x1000, 0x1200, 0x2210)],
    ];
    for entries in tables {
        let (pe, image) = table(0x2100, &entries);
        assert_eq!(exception_table(&pe, &image), Err(not_sorted()));
    }
}

#[test]
fn a_table_that_only_the_file_holds_is_refused() {
    // The parser maps RVA 0x1100 to file offset 0x300, inside the raw data of `.text`, so this entry is valid in
    // the file. `layout` copies only the 0x100 bytes of `.text`'s VirtualSize, so the image is zero at 0x1100.
    // Windows reads the image, so the table is refused.
    let entry_bytes = table_bytes(&[(0x1000, 0x1100, 0x2200)]);
    let mut file_bytes = file();
    file_bytes[0x300..0x30C].copy_from_slice(&entry_bytes);
    let pe = PeFile {
        exceptions: vec![entry(0x1000, 0x1100, 0x2200)],
        ..with_directory(0x1100, 12)
    };
    let mut image = image_of_size(0x3000, &[]);
    layout(&pe, &file_bytes, &mut image).expect("the fixture lays out");
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::OutOfBounds("exception table"))
    );

    // The same bytes in the image, with a plain unwind info, are accepted: the image is what counts.
    let image = image_of_size(
        0x3000,
        &[(0x1100, entry_bytes), (0x2200, unwind_header(0, 0))],
    );
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x1100, 1))));
}

#[test]
fn unwind_codes_are_counted_and_must_fit_in_the_image() {
    // Byte 2 of the header counts the codes. 255 codes take 256 two-byte slots, so the unwind info is 4 + 512 bytes
    // long. At 0x2A00 it ends at 0x2C04, inside the image. At 0x2F80 it would end at 0x3184.
    let pe = with_directory(0x2100, 12);
    let fits = image_of_size(
        0x3000,
        &[
            (0x2100, table_bytes(&[(0x1000, 0x1100, 0x2A00)])),
            (0x2A00, unwind_header(0, 255)),
        ],
    );
    assert_eq!(exception_table(&pe, &fits), Ok(Some((0x2100, 1))));

    let overruns = image_of_size(
        0x3000,
        &[
            (0x2100, table_bytes(&[(0x1000, 0x1100, 0x2F80)])),
            (0x2F80, unwind_header(0, 255)),
        ],
    );
    assert_eq!(
        exception_table(&pe, &overruns),
        Err(LoadError::OutOfBounds("exception table"))
    );
}

#[test]
fn a_handler_or_chained_entry_adds_its_bytes_to_the_extent() {
    // Flag 0x1 or 0x2 puts a four-byte handler address after the codes, and flag 0x4 puts a 12-byte chained entry
    // there. The codes are padded to an even count, and every extent is a multiple of four, so a one-byte overrun
    // needs an image one byte shorter than 0x3000 or 0x2FFE.
    // Each case is (image size, unwind RVA, flags, codes, accepted).
    let cases = [
        (0x3000, 0x2FF8, 0x1, 0, true),  // 4 + 4 bytes end exactly at 0x3000
        (0x2FFF, 0x2FF8, 0x1, 0, false), // the same extent ends one byte past 0x2FFF
        (0x2FFF, 0x2FF8, 0x0, 0, true),  // without the handler, 4 bytes end at 0x2FFC
        (0x2FFF, 0x2FF8, 0x2, 0, false), // a termination handler adds the same four bytes
        (0x3000, 0x2FF0, 0x4, 0, true),  // 4 + 12 bytes end exactly at 0x3000
        (0x2FFF, 0x2FF0, 0x4, 0, false), // the same extent ends one byte past 0x2FFF
        (0x2FFE, 0x2FF8, 0x0, 0, true),  // no codes: 4 bytes end at 0x2FFC
        (0x2FFE, 0x2FF8, 0x0, 1, false), // one code takes two slots: 4 + 4 bytes end at 0x3000, past 0x2FFE
    ];
    for (size, unwind, flags, codes, accepted) in cases {
        let pe = PeFile {
            size_of_image: size,
            ..with_directory(0x2100, 12)
        };
        // A chained entry follows the codes. The chain rows have no codes, so it starts 4 bytes after the unwind RVA,
        // and it reaches a plain unwind info at 0x2200, so that only the extent decides these rows.
        let mut info = unwind_header(flags, codes);
        if flags & 0x4 != 0 {
            info.extend(table_bytes(&[(0x1000, 0x1100, 0x2200)]));
        }
        let image = image_of_size(
            size,
            &[
                (0x2100, table_bytes(&[(0x1000, 0x1100, unwind)])),
                (unwind, info),
                (0x2200, unwind_header(0, 0)),
            ],
        );
        let expected = if accepted {
            Ok(Some((0x2100, 1)))
        } else {
            Err(LoadError::OutOfBounds("exception table"))
        };
        assert_eq!(
            exception_table(&pe, &image),
            expected,
            "image of {size:#x} bytes, unwind info at {unwind:#x} with flags {flags:#x} and {codes} codes"
        );
    }
}

#[test]
fn an_unwind_header_that_runs_past_the_image_is_refused() {
    // The header starts at 0x2FFC, which is aligned and inside a 0x2FFE-byte image, but its four bytes end at 0x3000.
    let pe = PeFile {
        size_of_image: 0x2FFE,
        ..with_directory(0x2100, 12)
    };
    let image = image_of_size(
        0x2FFE,
        &[
            (0x2100, table_bytes(&[(0x1000, 0x1100, 0x2FFC)])),
            (0x2FFC, unwind_header(0, 0)),
        ],
    );
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::OutOfBounds("exception table"))
    );
}

#[test]
fn a_handler_address_must_be_below_the_end_of_the_image() {
    // The header at 0x2FF0 has a handler flag and no codes, so its handler address is the four bytes at 0x2FF4. Only
    // that value is checked. The handler's own exception data after it is not read.
    for (handler, accepted) in [(0x2FFF_u32, true), (0x3000_u32, false)] {
        let mut unwind = unwind_header(0x1, 0);
        unwind.extend(handler.to_le_bytes());
        let parts = [
            (0x2100, table_bytes(&[(0x1000, 0x1100, 0x2FF0)])),
            (0x2FF0, unwind),
        ];
        let image = image_of_size(0x3000, &parts);
        let expected = if accepted {
            Ok(Some((0x2100, 1)))
        } else {
            Err(LoadError::OutOfBounds("exception table"))
        };
        assert_eq!(
            exception_table(&with_directory(0x2100, 12), &image),
            expected,
            "handler address {handler:#x}"
        );
    }
}

#[test]
fn a_handler_and_a_chained_entry_together_are_refused() {
    // Flags 0x5, 0x6 and 0x7 set a handler flag and the chain flag together. The header is refused before its extent
    // is read, whatever the image holds after it.
    for flags in [0x5, 0x6, 0x7] {
        let (pe, image) = single(unwind_header(flags, 0));
        assert_eq!(
            exception_table(&pe, &image),
            Err(LoadError::Refused(
                "the unwind info has both a handler and a chained entry".to_string()
            )),
            "flags {flags:#x}"
        );
    }
}

#[test]
fn a_chained_entry_outside_the_image_is_refused() {
    // The chained code range ends one byte past the image, or the chained unwind info starts at the image's end.
    for chained in [(0x1000, 0x3001, 0x2300), (0x1000, 0x1100, 0x3000)] {
        let (pe, image) = chained_table(chained, &[(0x2300, unwind_header(0, 0))]);
        assert_eq!(
            exception_table(&pe, &image),
            Err(LoadError::OutOfBounds("exception table")),
            "chained entry {chained:x?}"
        );
    }
}

#[test]
fn a_chained_entry_with_an_empty_or_reversed_code_range_is_refused() {
    for (begin, end) in [(0x1100, 0x1100), (0x1200, 0x1100)] {
        let (pe, image) = chained_table((begin, end, 0x2300), &[(0x2300, unwind_header(0, 0))]);
        assert_eq!(
            exception_table(&pe, &image),
            Err(LoadError::OutOfBounds("exception table")),
            "chained code range {begin:#x}..{end:#x}"
        );
    }
}

#[test]
fn a_chained_entry_whose_unwind_info_is_not_aligned_is_refused() {
    let (pe, image) = chained_table((0x1000, 0x1100, 0x2302), &[]);
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::Refused(
            "the unwind info is not aligned".to_string()
        ))
    );
}

#[test]
fn a_chain_of_three_is_accepted() {
    let (pe, image) = chain_of(3);
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x2100, 1))));
}

#[test]
fn a_chain_of_32_is_accepted() {
    let (pe, image) = chain_of(32);
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x2100, 1))));
}

#[test]
fn a_chain_of_33_is_refused() {
    let (pe, image) = chain_of(33);
    assert_eq!(exception_table(&pe, &image), Err(too_long_or_loops()));
}

#[test]
fn a_chain_that_comes_back_to_an_unwind_info_it_reached_is_refused() {
    // The entry's unwind info is A at 0x2200 and B is at 0x2300. A chains to B, which chains back to A. The second case
    // chains A to itself.
    let (pe, image) = chained_table(
        (0x1000, 0x1100, 0x2300),
        &[(0x2300, chain_info((0x1000, 0x1100, 0x2200)))],
    );
    assert_eq!(
        exception_table(&pe, &image),
        Err(too_long_or_loops()),
        "A chains to B, which chains to A"
    );
    let (pe, image) = chained_table((0x1000, 0x1100, 0x2200), &[]);
    assert_eq!(
        exception_table(&pe, &image),
        Err(too_long_or_loops()),
        "A chains to itself"
    );
}

#[test]
fn a_chained_entry_that_runs_past_the_image_is_refused() {
    // The chained unwind info at 0x2FF8 chains, but the chained entry after its header would end at 0x3008.
    let (pe, image) = chained_table((0x1000, 0x1100, 0x2FF8), &[(0x2FF8, unwind_header(0x4, 0))]);
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::OutOfBounds("exception table"))
    );
}

#[test]
fn a_valid_chain_is_accepted() {
    let (pe, image) = chained_table((0x1000, 0x1100, 0x2300), &[(0x2300, unwind_header(0, 0))]);
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x2100, 1))));
}

#[test]
fn a_directory_at_rva_0_is_out_of_bounds_unless_it_is_empty() {
    // The table would start at the DOS header, so a size with RVA 0 is refused. The bytes at 0 hold a valid entry
    // here, to show that the refusal does not depend on them.
    let parts = [
        (0, table_bytes(&[(0x1000, 0x1100, 0x2200)])),
        (0x2200, unwind_header(0, 0)),
    ];
    let image = image_of_size(0x3000, &parts);
    assert_eq!(exception_table(&with_directory(0, 0), &image), Ok(None));
    for size in [4, 12] {
        assert_eq!(
            exception_table(&with_directory(0, size), &image),
            Err(LoadError::OutOfBounds("exception table")),
            "size {size}"
        );
    }
}

#[test]
fn an_image_that_is_not_size_of_image_bytes_is_refused_first() {
    // The table is valid in a 0x3000-byte image, but this image is one byte shorter or longer than `SizeOfImage`.
    let directory = with_directory(0x2100, 12);
    for len in [0x2FFF, 0x3001] {
        let parts = [
            (0x2100, table_bytes(&[(0x1000, 0x1100, 0x2200)])),
            (0x2200, unwind_header(0, 0)),
        ];
        let image = image_of_size(len, &parts);
        assert_eq!(
            exception_table(&directory, &image),
            Err(LoadError::OutOfBounds("image")),
            "image of {len:#x} bytes"
        );
    }
    // A program with no table is refused too, because the length is checked before the directory is read.
    let image = image_of_size(0x2FFF, &[]);
    assert_eq!(
        exception_table(&pe(), &image),
        Err(LoadError::OutOfBounds("image"))
    );
}

/// An unwind info with `version` in the low three bits of its first byte and no flags. Its header counts `declared`
/// slots, and `slots` follow the header as they are, two bytes for each slot.
fn unwind_with(version: u8, declared: u8, slots: &[u8]) -> Vec<u8> {
    let mut bytes = vec![version, 0, declared, 0];
    bytes.extend_from_slice(slots);
    bytes
}

/// The refusal for an unwind code whose opcode the loader does not know.
fn unknown_opcode() -> LoadError {
    LoadError::Refused("an unwind code has an unknown opcode".to_string())
}

#[test]
fn each_unwind_opcode_takes_its_slots_and_its_operands_must_fit_under_the_count() {
    // Each case is one unwind code with its operand slots, and the number of slots that its opcode takes. A code's
    // first byte is its offset in the prolog, and its second is the opcode in the low nibble with the operation info in
    // the high nibble. The operands are not read.
    let cases: [(&str, &[u8], u8); 10] = [
        ("UWOP_PUSH_NONVOL", &[0x08, 0x00], 1),
        ("UWOP_ALLOC_LARGE with info 0", &[0x08, 0x01, 0x10, 0x00], 2),
        (
            "UWOP_ALLOC_LARGE with info 1",
            &[0x08, 0x11, 0x10, 0x00, 0x00, 0x00],
            3,
        ),
        ("UWOP_ALLOC_SMALL", &[0x08, 0x32], 1),
        ("UWOP_SET_FPREG", &[0x08, 0x03], 1),
        ("UWOP_SAVE_NONVOL", &[0x08, 0x04, 0x10, 0x00], 2),
        (
            "UWOP_SAVE_NONVOL_FAR",
            &[0x08, 0x05, 0x10, 0x00, 0x00, 0x00],
            3,
        ),
        ("UWOP_SAVE_XMM128", &[0x08, 0x08, 0x10, 0x00], 2),
        (
            "UWOP_SAVE_XMM128_FAR",
            &[0x08, 0x09, 0x10, 0x00, 0x00, 0x00],
            3,
        ),
        ("UWOP_PUSH_MACHFRAME", &[0x08, 0x1A], 1),
    ];
    for (name, code, slots) in cases {
        let (pe, image) = single(unwind_with(1, slots, code));
        assert_eq!(
            exception_table(&pe, &image),
            Ok(Some((0x2100, 1))),
            "{name} with its {slots} slots"
        );
        if slots > 1 {
            let (pe, image) = single(unwind_with(1, slots - 1, code));
            assert_eq!(
                exception_table(&pe, &image),
                Err(LoadError::OutOfBounds("exception table")),
                "{name} with one slot too few"
            );
        }
    }
}

#[test]
fn an_alloc_large_that_is_the_last_code_must_fit_under_the_count() {
    // PUSH_NONVOL takes one slot and ALLOC_LARGE with info 0 takes two, so three slots are exact. Counting two leaves
    // the operand of ALLOC_LARGE past the count.
    let codes = [0x08, 0x00, 0x08, 0x01, 0x10, 0x00];
    let (pe, image) = single(unwind_with(1, 3, &codes));
    assert_eq!(
        exception_table(&pe, &image),
        Ok(Some((0x2100, 1))),
        "three slots are exact"
    );
    let (pe, image) = single(unwind_with(1, 2, &codes));
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::OutOfBounds("exception table")),
        "two slots are one too few"
    );
}

#[test]
fn an_unwind_code_with_an_opcode_that_is_not_defined_is_refused() {
    // Opcode 7, which is UWOP_SPARE_CODE, and 11 to 15 are refused in both versions.
    for version in [1, 2] {
        for opcode in [7, 11, 12, 13, 14, 15] {
            let (pe, image) = single(unwind_with(version, 1, &[0x08, opcode]));
            assert_eq!(
                exception_table(&pe, &image),
                Err(unknown_opcode()),
                "opcode {opcode} in version {version}"
            );
        }
    }
    // Opcode 6, which is UWOP_EPILOG, is not defined in version 1.
    let (pe, image) = single(unwind_with(1, 1, &[0x08, 0x06]));
    assert_eq!(
        exception_table(&pe, &image),
        Err(unknown_opcode()),
        "opcode 6 in version 1"
    );
}

#[test]
fn an_epilog_code_takes_one_slot_in_version_2() {
    // UWOP_EPILOG is one slot in version 2. An epilog record's padding is also slots, each with opcode 6.
    let (pe, image) = single(unwind_with(2, 1, &[0x08, 0x06]));
    assert_eq!(
        exception_table(&pe, &image),
        Ok(Some((0x2100, 1))),
        "one epilog slot"
    );
    let (pe, image) = single(unwind_with(2, 2, &[0x08, 0x06, 0x08, 0x06]));
    assert_eq!(
        exception_table(&pe, &image),
        Ok(Some((0x2100, 1))),
        "an epilog slot and one padding slot"
    );
}

#[test]
fn an_alloc_large_with_operation_info_other_than_0_or_1_is_refused() {
    for info in [2u8, 15] {
        let op = 0x01 | (info << 4);
        let (pe, image) = single(unwind_with(1, 3, &[0x08, op, 0x10, 0x00, 0x00, 0x00]));
        assert_eq!(
            exception_table(&pe, &image),
            Err(LoadError::Refused(
                "an unwind code has operation info that its opcode does not allow".to_string()
            )),
            "operation info {info}"
        );
    }
}

#[test]
fn an_unwind_info_must_be_version_1_or_2() {
    for version in [0, 3, 4, 7] {
        let (pe, image) = single(unwind_with(version, 1, &[0x08, 0x00]));
        assert_eq!(
            exception_table(&pe, &image),
            Err(LoadError::Refused(
                "an unwind info has an unsupported version".to_string()
            )),
            "version {version}"
        );
    }
    for version in [1, 2] {
        let (pe, image) = single(unwind_with(version, 1, &[0x08, 0x00]));
        assert_eq!(
            exception_table(&pe, &image),
            Ok(Some((0x2100, 1))),
            "version {version}"
        );
    }
}

#[test]
fn the_unwind_info_that_a_chained_entry_reaches_has_its_codes_checked_too() {
    // The chained entry's unwind info, at 0x2300, holds an ALLOC_LARGE that takes two slots.
    let alloc_large = [0x08, 0x01, 0x10, 0x00];
    let (pe, image) = chained_table(
        (0x1000, 0x1100, 0x2300),
        &[(0x2300, unwind_with(1, 1, &alloc_large))],
    );
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::OutOfBounds("exception table")),
        "one slot is too few in the chained unwind info"
    );
    let (pe, image) = chained_table(
        (0x1000, 0x1100, 0x2300),
        &[(0x2300, unwind_with(1, 2, &alloc_large))],
    );
    assert_eq!(
        exception_table(&pe, &image),
        Ok(Some((0x2100, 1))),
        "two slots are exact in the chained unwind info"
    );
    let (pe, image) = chained_table(
        (0x1000, 0x1100, 0x2300),
        &[(0x2300, unwind_with(1, 1, &[0x08, 0x06]))],
    );
    assert_eq!(
        exception_table(&pe, &image),
        Err(unknown_opcode()),
        "an unknown opcode in the chained unwind info"
    );
    let (pe, image) = chained_table(
        (0x1000, 0x1100, 0x2300),
        &[(0x2300, unwind_with(0, 0, &[]))],
    );
    assert_eq!(
        exception_table(&pe, &image),
        Err(LoadError::Refused(
            "an unwind info has an unsupported version".to_string()
        )),
        "an unsupported version in the chained unwind info"
    );
}

#[test]
fn an_unwind_header_in_memory_that_cannot_be_read_is_refused() {
    // The unwind info at 0x1100 is in the page of `.text`. It has no codes, handler or chained entry.
    let pe = with_directory(0x2100, 12);
    let parts = [
        (0x2100, table_bytes(&[(0x1000, 0x1100, 0x1100)])),
        (0x1100, unwind_header(0, 0)),
    ];
    let image = image_of_size(0x3000, &parts);
    // The loader treats a byte that no range of the plan covers as unreadable. The uncovered case drops the range over
    // `.text`.
    let mut uncovered = fixture_plan();
    uncovered.remove(1);
    for (name, plan) in [
        ("execute-only", text_plan(PAGE_EXECUTE)),
        ("no-access", text_plan(PAGE_NOACCESS)),
        ("uncovered", uncovered),
    ] {
        assert_eq!(
            retax_loader::exception_table(&pe, &image, &plan),
            Err(unreadable()),
            "{name} memory"
        );
    }
    assert_eq!(
        exception_table(&pe, &image),
        Ok(Some((0x2100, 1))),
        "readable memory"
    );
}

#[test]
fn unwind_codes_that_run_into_memory_that_cannot_be_read_are_refused() {
    // The headers' page is readable and `.text` after it is execute-only. Each code is two zero bytes, which is
    // PUSH_NONVOL in one slot. In the first case all the codes are in `.text`, and in the second they start in the
    // headers' page and end in `.text`.
    let pe = with_directory(0x2100, 12);
    for (unwind, codes) in [(0x0FFC, 2), (0x0FF8, 4)] {
        let parts = [
            (0x2100, table_bytes(&[(0x1000, 0x1100, unwind)])),
            (unwind, unwind_header(0, codes)),
        ];
        let image = image_of_size(0x3000, &parts);
        assert_eq!(
            retax_loader::exception_table(&pe, &image, &text_plan(PAGE_EXECUTE)),
            Err(unreadable()),
            "{codes} codes after {unwind:#x}"
        );
        assert_eq!(
            exception_table(&pe, &image),
            Ok(Some((0x2100, 1))),
            "{codes} codes after {unwind:#x}, in readable memory"
        );
    }
}

#[test]
fn the_padding_slot_after_an_odd_count_of_codes_must_be_readable() {
    // One code lies at 0x0FFC..0x0FFE and its padding slot at 0x0FFE..0x1000. The headers' range of this plan stops
    // between them. `protection_plan` makes no such range, since it ends each one on a page or at the end of the image.
    let pe = with_directory(0x2100, 12);
    let parts = [
        (0x2100, table_bytes(&[(0x1000, 0x1100, 0x0FF8)])),
        (0x0FF8, unwind_header(0, 1)),
    ];
    let image = image_of_size(0x3000, &parts);
    let mut plan = fixture_plan();
    plan[0].size = 0x0FFE;
    assert_eq!(
        retax_loader::exception_table(&pe, &image, &plan),
        Err(unreadable())
    );
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x2100, 1))));
}

#[test]
fn a_handler_address_in_memory_that_cannot_be_read_is_refused() {
    // The header ends at 0x1000 and has a handler flag and no codes, so its handler address is in `.text`. The address
    // is zero, which is inside the image.
    let pe = with_directory(0x2100, 12);
    let parts = [
        (0x2100, table_bytes(&[(0x1000, 0x1100, 0x0FFC)])),
        (0x0FFC, unwind_header(0x1, 0)),
    ];
    let image = image_of_size(0x3000, &parts);
    assert_eq!(
        retax_loader::exception_table(&pe, &image, &text_plan(PAGE_EXECUTE)),
        Err(unreadable())
    );
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x2100, 1))));
}

#[test]
fn a_chained_record_in_memory_that_cannot_be_read_is_refused() {
    // The entry's own unwind info, at 0x2200, is readable. The one that it chains to, at 0x1100, is not.
    let (pe, image) = chained_table((0x1000, 0x1100, 0x1100), &[(0x1100, unwind_header(0, 0))]);
    assert_eq!(
        retax_loader::exception_table(&pe, &image, &text_plan(PAGE_EXECUTE)),
        Err(unreadable())
    );
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x2100, 1))));
}

#[test]
fn a_chained_entry_in_memory_that_cannot_be_read_is_refused() {
    // The header ends at 0x1000 and has the chain flag and no codes, so its chained entry is in `.text`.
    let pe = with_directory(0x2100, 12);
    let parts = [
        (0x2100, table_bytes(&[(0x1000, 0x1100, 0x0FFC)])),
        (0x0FFC, chain_info((0x1000, 0x1100, 0x2300))),
        (0x2300, unwind_header(0, 0)),
    ];
    let image = image_of_size(0x3000, &parts);
    assert_eq!(
        retax_loader::exception_table(&pe, &image, &text_plan(PAGE_EXECUTE)),
        Err(unreadable())
    );
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x2100, 1))));
}

#[test]
fn a_chained_entry_that_runs_into_memory_that_cannot_be_read_is_refused() {
    // The header at 0x0FF4 has the chain flag and no codes, so its chained entry lies at 0x0FF8..0x1004. It starts in
    // the headers' page, which is readable, and ends in `.text`.
    let pe = with_directory(0x2100, 12);
    let parts = [
        (0x2100, table_bytes(&[(0x1000, 0x1100, 0x0FF4)])),
        (0x0FF4, chain_info((0x1000, 0x1100, 0x2300))),
        (0x2300, unwind_header(0, 0)),
    ];
    let image = image_of_size(0x3000, &parts);
    assert_eq!(
        retax_loader::exception_table(&pe, &image, &text_plan(PAGE_EXECUTE)),
        Err(unreadable())
    );
    assert_eq!(exception_table(&pe, &image), Ok(Some((0x2100, 1))));
}

#[test]
fn an_unwind_info_across_two_readable_ranges_is_accepted() {
    // `.text` ends at 0x2000, where `.data` starts. In the first case the header is in `.text` and the codes are in
    // `.data`. In the second, the codes themselves are in both.
    let pe = with_directory(0x2100, 12);
    for (unwind, codes) in [(0x1FFC, 2), (0x1FF8, 4)] {
        let parts = [
            (0x2100, table_bytes(&[(0x1000, 0x1100, unwind)])),
            (unwind, unwind_header(0, codes)),
        ];
        let image = image_of_size(0x3000, &parts);
        assert_eq!(
            exception_table(&pe, &image),
            Ok(Some((0x2100, 1))),
            "{codes} codes after {unwind:#x}"
        );
    }
}
