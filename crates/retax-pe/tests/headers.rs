mod common;

use common::{COFF, IMAGE_BASE, OPTIONAL, SECTION_TABLE, TestImage};
use retax_pe::{DataDirectory, MAX_SECTIONS, PeError, Section, parse};

#[test]
fn valid_image_fields_are_read() {
    let pe = parse(&TestImage::new().bytes).expect("valid image parses");
    assert_eq!(pe.machine, 0x8664);
    assert_eq!(pe.characteristics, 0x0022);
    assert_eq!(pe.image_base, IMAGE_BASE);
    assert_eq!(pe.entry_point_rva, 0x1000);
    assert_eq!(pe.section_alignment, 0x1000);
    assert_eq!(pe.file_alignment, 0x200);
    assert_eq!(pe.size_of_image, 0x4000);
    assert_eq!(pe.size_of_headers, 0x200);
    assert_eq!(pe.subsystem, 3);
    assert_eq!(pe.dll_characteristics, 0x8140);
    assert_eq!(
        pe.data_directories,
        vec![DataDirectory { rva: 0, size: 0 }; 16]
    );
    assert_eq!(
        pe.sections,
        vec![Section {
            name: ".rdata".to_string(),
            virtual_address: 0x1000,
            virtual_size: 0x3000,
            raw_offset: 0x1000,
            raw_size: 0x3000,
            characteristics: 0x4000_0040,
        }]
    );
}

#[test]
fn wrong_dos_signature_is_rejected() {
    let mut image = TestImage::new();
    image.put_bytes(0, b"NZ");
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::BadSignature { what: "DOS" })
    );
}

#[test]
fn wrong_nt_signature_is_rejected() {
    let mut image = TestImage::new();
    image.put_bytes(0x80, b"PE\0\x01");
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::BadSignature { what: "NT" })
    );
}

#[test]
fn non_x64_machine_is_unsupported() {
    let mut image = TestImage::new();
    image.put_u16(COFF, 0x014C);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::UnsupportedMachine(0x014C))
    );
}

#[test]
fn non_pe32_plus_magic_is_rejected() {
    let mut image = TestImage::new();
    image.put_u16(OPTIONAL, 0x010B);
    assert_eq!(parse(&image.bytes), Err(PeError::NotPe32Plus(0x010B)));
}

#[test]
fn optional_header_below_112_bytes_is_malformed() {
    let mut image = TestImage::new();
    image.put_u16(COFF + 16, 111);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "optional header"
        })
    );
}

#[test]
fn directory_count_is_clamped_to_16() {
    let mut image = TestImage::new();
    image.put_u32(OPTIONAL + 108, 17);
    let pe = parse(&image.bytes).expect("17 declared directories parse");
    assert_eq!(pe.data_directories.len(), 16);
}

#[test]
fn directories_past_optional_header_are_malformed() {
    let mut image = TestImage::new();
    image.put_u16(COFF + 16, 200);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "data directories"
        })
    );
}

#[test]
fn optional_header_cut_inside_its_declared_size_is_truncated() {
    let mut image = TestImage::new();
    image.put_u16(COFF + 2, 0);
    image.put_u32(OPTIONAL + 108, 0);
    // SizeOfOptionalHeader is 240, but the input stops after the fixed 112 bytes.
    assert_eq!(
        parse(&image.bytes[..(OPTIONAL + 112) as usize]),
        Err(PeError::Truncated {
            what: "optional header",
            offset: u64::from(OPTIONAL),
        })
    );
    parse(&image.bytes).expect("the same image, not cut, parses");
}

#[test]
fn more_than_96_sections_is_too_many() {
    let mut image = TestImage::new();
    image.put_u16(COFF + 2, 97);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::TooMany {
            what: "sections",
            limit: MAX_SECTIONS
        })
    );
}

#[test]
fn ninety_six_sections_are_accepted() {
    let mut image = TestImage::new();
    image.put_u16(COFF + 2, 96);
    let pe = parse(&image.bytes).expect("96 sections parse");
    assert_eq!(pe.sections.len(), 96);
}

#[test]
fn section_name_stops_at_nul() {
    let mut image = TestImage::new();
    image.put_bytes(SECTION_TABLE, b"ab\0cdefg");
    let pe = parse(&image.bytes).expect("image parses");
    assert_eq!(pe.sections[0].name, "ab");
}

#[test]
fn section_data_past_end_is_truncated() {
    let mut image = TestImage::new();
    image.put_u32(SECTION_TABLE + 16, 0x4000);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Truncated {
            what: "section data",
            offset: 0x1000
        })
    );
}

#[test]
fn section_without_raw_data_is_not_range_checked() {
    let mut image = TestImage::new();
    image.put_u32(SECTION_TABLE + 16, 0);
    image.put_u32(SECTION_TABLE + 20, 0xFFFF_FFF0);
    let pe = parse(&image.bytes).expect("zero raw size needs no file data");
    assert_eq!(pe.sections[0].raw_size, 0);
}

#[test]
fn huge_nt_offset_is_truncated() {
    let mut image = TestImage::new();
    image.put_u32(0x3C, u32::MAX);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Truncated {
            what: "NT headers",
            offset: 0xFFFF_FFFF
        })
    );
}

#[test]
fn input_ending_inside_dos_header_is_truncated() {
    let image = TestImage::new();
    assert_eq!(
        parse(&image.bytes[..0x10]),
        Err(PeError::Truncated {
            what: "DOS header",
            offset: 0x3C
        })
    );
}

#[test]
fn input_ending_inside_coff_header_is_truncated() {
    let image = TestImage::new();
    assert_eq!(
        parse(&image.bytes[..0x96]),
        Err(PeError::Truncated {
            what: "COFF header",
            offset: 0x96
        })
    );
}
