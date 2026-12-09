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

use common::pe;
use retax_loader::{LoadError, Protection, exception_table, protection_plan};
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

/// `pe()` with its exception directory at `rva` and `entries` as the parsed table. The directory's size is
/// 12 bytes for each entry, which is how the parser counts them.
fn with_table(rva: u32, entries: Vec<RuntimeFunction>) -> PeFile {
    let size = u32::try_from(12 * entries.len()).expect("a few entries");
    let mut pe = pe();
    pe.data_directories[3] = DataDirectory { rva, size };
    pe.exceptions = entries;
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
    // No directory at all: the parser leaves `exceptions` empty.
    let absent = PeFile {
        data_directories: Vec::new(),
        ..pe()
    };
    assert_eq!(exception_table(&absent), Ok(None));

    // An empty directory.
    assert_eq!(exception_table(&with_table(0x2100, Vec::new())), Ok(None));

    // A directory of only the terminator word: the parser reads no entries from it.
    let mut terminator_only = pe();
    terminator_only.data_directories[3] = DataDirectory {
        rva: 0x2100,
        size: 4,
    };
    assert_eq!(exception_table(&terminator_only), Ok(None));
}

#[test]
fn a_sorted_table_of_disjoint_entries_is_accepted() {
    // The second entry begins where the first one ends. That touches, and does not overlap.
    let pe = with_table(
        0x2100,
        vec![entry(0x1000, 0x1100, 0x2200), entry(0x1100, 0x1200, 0x2210)],
    );
    assert_eq!(exception_table(&pe), Ok(Some((0x2100, 2))));
}

#[test]
fn an_unaligned_exception_table_is_refused() {
    let pe = with_table(0x2102, vec![entry(0x1000, 0x1100, 0x2200)]);
    assert_eq!(
        exception_table(&pe),
        Err(LoadError::Refused(
            "the exception table is not aligned".to_string()
        ))
    );
}

#[test]
fn an_exception_table_that_runs_past_the_image_is_refused() {
    // Two entries of 12 bytes from 0x2FF0 end at 0x3008.
    let pe = with_table(
        0x2FF0,
        vec![entry(0x1000, 0x1100, 0x2200), entry(0x1100, 0x1200, 0x2210)],
    );
    assert_eq!(
        exception_table(&pe),
        Err(LoadError::OutOfBounds("exception table"))
    );
}

#[test]
fn an_entry_that_ends_past_the_image_is_refused() {
    let pe = with_table(0x2100, vec![entry(0x1000, 0x3001, 0x2200)]);
    assert_eq!(
        exception_table(&pe),
        Err(LoadError::OutOfBounds("exception table"))
    );
}

#[test]
fn an_entry_whose_code_range_is_empty_or_reversed_is_refused() {
    for (begin, end) in [(0x1100, 0x1100), (0x1200, 0x1100)] {
        let pe = with_table(0x2100, vec![entry(begin, end, 0x2200)]);
        assert_eq!(
            exception_table(&pe),
            Err(LoadError::OutOfBounds("exception table")),
            "code range {begin:#x}..{end:#x}"
        );
    }
}

#[test]
fn unwind_info_that_runs_past_the_image_is_refused() {
    // The unwind info's four-byte header would end at 0x3002.
    let pe = with_table(0x2100, vec![entry(0x1000, 0x1100, 0x2FFE)]);
    assert_eq!(
        exception_table(&pe),
        Err(LoadError::OutOfBounds("exception table"))
    );
}

#[test]
fn an_unsorted_exception_table_is_refused() {
    // The second entry lies wholly before the first, so the entries are out of order. They do not overlap.
    let pe = with_table(
        0x2100,
        vec![entry(0x1100, 0x1200, 0x2200), entry(0x1000, 0x1100, 0x2210)],
    );
    assert_eq!(
        exception_table(&pe),
        Err(LoadError::OutOfBounds("exception table"))
    );
}

#[test]
fn an_overlapping_exception_table_is_refused() {
    // In the first table the second entry begins inside the first. In the second, both begin at 0x1000.
    let tables = [
        vec![entry(0x1000, 0x1200, 0x2200), entry(0x1100, 0x1300, 0x2210)],
        vec![entry(0x1000, 0x1100, 0x2200), entry(0x1000, 0x1200, 0x2210)],
    ];
    for entries in tables {
        let pe = with_table(0x2100, entries);
        assert_eq!(
            exception_table(&pe),
            Err(LoadError::OutOfBounds("exception table"))
        );
    }
}
