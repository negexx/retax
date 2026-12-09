#![allow(
    clippy::arithmetic_side_effects,
    reason = "the helper lays out test callbacks at constant offsets, and an overflow there is a test bug"
)]

mod common;

use common::{IMAGE_BASE, SECTION_TABLE, TLS_DIRECTORY, TestImage, write_tls};
use retax_pe::{MAX_TLS_CALLBACKS, PeError, Tls, parse};

fn written_tls() -> Tls {
    Tls {
        raw_data_start_va: IMAGE_BASE + 0x3000,
        raw_data_end_va: IMAGE_BASE + 0x3010,
        address_of_index_va: IMAGE_BASE + 0x3020,
        callbacks_va: IMAGE_BASE + 0x2900,
        size_of_zero_fill: 0x20,
        characteristics: 0x10,
        callbacks: vec![IMAGE_BASE + 0x1000, IMAGE_BASE + 0x1010],
    }
}

/// An image whose TLS callbacks start at 0x1000 and are all `IMAGE_BASE + 0x1000`: `count` of them,
/// then a zero terminator. `TestImage::new` zero-fills the image, so the word after the last callback
/// is that terminator. The directory is at 0x3E00, past the callbacks.
fn image_with_callbacks(count: u32) -> TestImage {
    let mut image = TestImage::new();
    for index in 0..count {
        image.put_u64(0x1000 + index * 8, IMAGE_BASE + 0x1000);
    }
    image.put_u64(0x3E00 + 24, IMAGE_BASE + 0x1000);
    image.set_dir(9, 0x3E00, 40);
    image
}

#[test]
fn reads_tls_directory_and_callbacks() {
    let mut image = TestImage::new();
    write_tls(&mut image);
    let pe = parse(&image.bytes).expect("image with TLS parses");
    assert_eq!(pe.tls, Some(written_tls()));
}

#[test]
fn image_without_tls_directory_has_no_tls() {
    let pe = parse(&TestImage::new().bytes).expect("image parses");
    assert_eq!(pe.tls, None);
}

#[test]
fn callbacks_va_below_image_base_is_out_of_bounds() {
    let mut image = TestImage::new();
    write_tls(&mut image);
    image.put_u64(TLS_DIRECTORY + 24, IMAGE_BASE - 1);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::VaOutOfBounds {
            what: "TLS callbacks",
            va: IMAGE_BASE - 1,
        })
    );
}

#[test]
fn tls_directory_under_40_bytes_is_malformed() {
    let mut image = TestImage::new();
    write_tls(&mut image);
    // The directory is 40 bytes. A declared size of 39 cannot hold it.
    image.set_dir(9, TLS_DIRECTORY, 39);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::Malformed {
            what: "TLS directory",
        })
    );
}

#[test]
fn zero_callbacks_va_gives_an_empty_callback_list() {
    let mut image = TestImage::new();
    write_tls(&mut image);
    image.put_u64(TLS_DIRECTORY + 24, 0);
    let pe = parse(&image.bytes).expect("image parses");
    assert_eq!(
        pe.tls,
        Some(Tls {
            callbacks_va: 0,
            callbacks: Vec::new(),
            ..written_tls()
        })
    );
}

#[test]
fn callback_array_without_terminator_is_out_of_bounds() {
    let mut image = TestImage::new();
    write_tls(&mut image);
    // The one callback fills the last 8 bytes of the image, so the array runs past the section.
    image.put_u64(0x3FF8, IMAGE_BASE + 0x1000);
    image.put_u64(TLS_DIRECTORY + 24, IMAGE_BASE + 0x3FF8);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::RvaOutOfBounds {
            what: "TLS callback",
            rva: 0x4000,
        })
    );
}

#[test]
fn callback_rva_past_32_bits_is_out_of_bounds() {
    // One section at RVA 0xFFFF_F000 whose 0x1000 raw bytes are file 0x1000 to 0x1FFF. The directory
    // is at its start. The one callback is its last 8 bytes, at RVA 0xFFFF_FFF8, so the next callback
    // would be at RVA 0x1_0000_0000.
    let mut image = TestImage::new();
    image.put_u32(SECTION_TABLE + 8, 0x1000);
    image.put_u32(SECTION_TABLE + 12, 0xFFFF_F000);
    image.put_u32(SECTION_TABLE + 16, 0x1000);
    image.put_u64(0x1000 + 24, IMAGE_BASE + 0xFFFF_FFF8);
    image.put_u64(0x1FF8, IMAGE_BASE + 0x1000);
    image.set_dir(9, 0xFFFF_F000, 40);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::RvaOutOfBounds {
            what: "TLS callback",
            rva: 0xFFFF_FFF8,
        })
    );
}

#[test]
fn exactly_max_tls_callbacks_is_accepted() {
    let pe = parse(&image_with_callbacks(MAX_TLS_CALLBACKS).bytes).expect("image parses");
    let callbacks = pe.tls.expect("TLS present").callbacks;
    assert_eq!(callbacks.len(), MAX_TLS_CALLBACKS as usize);
}

#[test]
fn callbacks_over_the_limit_are_too_many() {
    assert_eq!(
        parse(&image_with_callbacks(MAX_TLS_CALLBACKS + 1).bytes),
        Err(PeError::TooMany {
            what: "TLS callbacks",
            limit: MAX_TLS_CALLBACKS,
        })
    );
}

/// The TLS directory of `image_with_callbacks_at`, inside the first 0x1000 bytes of `.rdata`.
const SMALL_DIRECTORY: u32 = 0x1800;

/// An image whose `.rdata` has 0x1000 bytes of virtual size. Its TLS directory is at RVA 0x1800, and its one callback
/// is at `callbacks_rva`, with the zero terminator after it.
fn image_with_callbacks_at(callbacks_rva: u32) -> TestImage {
    let mut image = TestImage::new();
    image.put_u32(SECTION_TABLE + 8, 0x1000);
    image.put_u64(SMALL_DIRECTORY + 24, IMAGE_BASE + u64::from(callbacks_rva));
    image.put_u64(callbacks_rva, IMAGE_BASE + 0x1000);
    image.set_dir(9, SMALL_DIRECTORY, 40);
    image
}

#[test]
fn callbacks_in_raw_data_past_virtual_size_are_not_read() {
    // RVA 0x2900 is past the 0x1000 bytes of virtual size. `layout` leaves that memory zero, so the parser refuses it.
    assert_eq!(
        parse(&image_with_callbacks_at(0x2900).bytes),
        Err(PeError::RvaOutOfBounds {
            what: "TLS callback",
            rva: 0x2900,
        })
    );
}

#[test]
fn callbacks_inside_virtual_size_are_read_when_raw_data_is_larger() {
    let pe = parse(&image_with_callbacks_at(0x1900).bytes).expect("image parses");
    assert_eq!(
        pe.tls.expect("TLS present").callbacks,
        vec![IMAGE_BASE + 0x1000]
    );
}

#[test]
fn zero_virtual_size_spans_the_raw_size() {
    // With VirtualSize 0, the span is the section's 0x3000 bytes of raw data, so RVA 0x2900 is inside it.
    let mut image = image_with_callbacks_at(0x2900);
    image.put_u32(SECTION_TABLE + 8, 0);
    let pe = parse(&image.bytes).expect("image parses");
    assert_eq!(
        pe.tls.expect("TLS present").callbacks,
        vec![IMAGE_BASE + 0x1000]
    );
}

#[test]
fn zero_virtual_size_ends_the_span_at_the_raw_size() {
    // With VirtualSize 0 and SizeOfRawData 0x1000, the span ends at RVA 0x2000. The callback at 0x2900 is outside it.
    let mut image = image_with_callbacks_at(0x2900);
    image.put_u32(SECTION_TABLE + 8, 0);
    image.put_u32(SECTION_TABLE + 16, 0x1000);
    assert_eq!(
        parse(&image.bytes),
        Err(PeError::RvaOutOfBounds {
            what: "TLS callback",
            rva: 0x2900,
        })
    );
}
