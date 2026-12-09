//! The per-thread plan, run on `pe()` with the TLS directory that each test sets. The image is
//! `SizeOfImage` bytes, with bytes 1 to 8 at RVA 0x2010 and zeros elsewhere. The directory's addresses are
//! VAs set from `BASE`.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the helpers below are not test functions, so clippy.toml's test allowances do not cover them; a bad offset or a failed setup in a helper is a test bug that should panic"
)]

mod common;

use common::pe;
use retax_loader::{LoadError, MAX_TLS_TEMPLATE, TlsPlan, tls_plan};
use retax_pe::{PeFile, Tls};

/// The `ImageBase` of `pe()`. The VAs in these tests are set from it.
const BASE: u64 = 0x1_4000_0000;
/// The length of `pe()`'s image, which is its `SizeOfImage`.
const IMAGE_LEN: usize = 0x3000;
/// The `Characteristics` of each directory in these tests. The plan must pass it through unchanged.
const CHARACTERISTICS: u32 = 0x0030_0000;

/// The image that `tls_plan` reads: bytes 1 to 8 at RVA 0x2010, and zeros everywhere else.
fn image() -> Vec<u8> {
    let mut image = vec![0u8; IMAGE_LEN];
    image[0x2010..0x2018].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    image
}

/// A TLS directory whose per-thread data is `start..end`, whose index is at `index`, whose zero fill is
/// `zero_fill` bytes, and whose thread routines are `callbacks`.
fn directory(start: u64, end: u64, index: u64, zero_fill: u32, callbacks: Vec<u64>) -> Tls {
    Tls {
        raw_data_start_va: start,
        raw_data_end_va: end,
        address_of_index_va: index,
        callbacks_va: if callbacks.is_empty() {
            0
        } else {
            BASE + 0x2800
        },
        size_of_zero_fill: zero_fill,
        characteristics: CHARACTERISTICS,
        callbacks,
    }
}

/// `tls_plan` on `pe()` with `tls` as its TLS directory, over `image()`.
fn plan_for(tls: Tls) -> Result<Option<TlsPlan>, LoadError> {
    let pe = PeFile {
        tls: Some(tls),
        ..pe()
    };
    tls_plan(&pe, &image())
}

#[test]
fn the_template_is_the_image_bytes_then_the_zero_fill() {
    let plan = plan_for(directory(
        BASE + 0x2010,
        BASE + 0x2018,
        BASE + 0x2020,
        8,
        vec![BASE + 0x1000],
    ))
    .expect("the directory lies in the image")
    .expect("a program with a TLS directory has a plan");
    assert_eq!(
        plan,
        TlsPlan {
            template: vec![1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0],
            index_rva: 0x2020,
            callback_rvas: vec![0x1000],
            characteristics: CHARACTERISTICS,
        }
    );
}

#[test]
fn a_directory_whose_start_equals_its_end_is_accepted() {
    // The end is exclusive, so an empty range is legal, even at the very end of the image.
    for start in [BASE + 0x2010, BASE + 0x3000] {
        let plan = plan_for(directory(start, start, BASE + 0x2020, 0, Vec::new()))
            .expect("an empty range lies in the image")
            .expect("a program with a TLS directory has a plan");
        assert_eq!(
            plan,
            TlsPlan {
                template: Vec::new(),
                index_rva: 0x2020,
                callback_rvas: Vec::new(),
                characteristics: CHARACTERISTICS,
            }
        );
    }

    // With zero fill and no data, the template is the fill alone.
    let fill_only = plan_for(directory(
        BASE + 0x2010,
        BASE + 0x2010,
        BASE + 0x2020,
        8,
        Vec::new(),
    ))
    .expect("an empty range lies in the image")
    .expect("a program with a TLS directory has a plan");
    assert_eq!(fill_only.template, vec![0; 8]);
}

#[test]
fn an_end_before_the_start_is_refused() {
    let tls = directory(BASE + 0x2018, BASE + 0x2010, BASE + 0x2020, 0, Vec::new());
    assert_eq!(
        plan_for(tls),
        Err(LoadError::OutOfBounds("per-thread data"))
    );
}

#[test]
fn a_start_below_the_image_base_is_refused() {
    let cases = [
        directory(BASE - 0x10, BASE + 0x2018, BASE + 0x2020, 0, Vec::new()),
        directory(BASE - 0x20, BASE - 0x10, BASE + 0x2020, 0, Vec::new()),
    ];
    for tls in cases {
        assert_eq!(
            plan_for(tls),
            Err(LoadError::OutOfBounds("per-thread data"))
        );
    }
}

#[test]
fn a_valid_start_with_an_end_below_the_image_base_is_refused() {
    for end in [BASE - 0x10, BASE - 1] {
        assert_eq!(
            plan_for(directory(BASE + 0x2010, end, BASE + 0x2020, 0, Vec::new())),
            Err(LoadError::OutOfBounds("per-thread data")),
            "end VA {end:#x}"
        );
    }
}

#[test]
fn a_va_whose_rva_does_not_fit_in_32_bits_is_refused_rather_than_truncated() {
    // Truncated to 32 bits, this start would be RVA 0x2010, which lies inside the image.
    let tls = directory(
        BASE + 0x1_0000_2010,
        BASE + 0x2018,
        BASE + 0x2020,
        0,
        Vec::new(),
    );
    assert_eq!(
        plan_for(tls),
        Err(LoadError::OutOfBounds("per-thread data"))
    );
}

#[test]
fn a_valid_start_with_an_end_whose_rva_does_not_fit_in_32_bits_is_refused_rather_than_truncated() {
    // Truncated to 32 bits, this end would be RVA 0x2018, which lies inside the image.
    let tls = directory(
        BASE + 0x2010,
        BASE + 0x1_0000_2018,
        BASE + 0x2020,
        0,
        Vec::new(),
    );
    assert_eq!(
        plan_for(tls),
        Err(LoadError::OutOfBounds("per-thread data"))
    );
}

#[test]
fn the_data_must_end_inside_the_image() {
    // A range that ends exactly at the image's end is legal, because the end is exclusive.
    let at_end = plan_for(directory(
        BASE + 0x2FF8,
        BASE + 0x3000,
        BASE + 0x2020,
        0,
        Vec::new(),
    ))
    .expect("a range ending at the image's end lies in the image")
    .expect("a program with a TLS directory has a plan");
    assert_eq!(at_end.template, vec![0; 8]);

    assert_eq!(
        plan_for(directory(
            BASE + 0x2FF8,
            BASE + 0x3001,
            BASE + 0x2020,
            0,
            Vec::new()
        )),
        Err(LoadError::OutOfBounds("per-thread data"))
    );
}

#[test]
fn the_index_needs_its_four_bytes_inside_the_image() {
    // The index's four bytes end exactly at the image's end, 0x3000.
    let last = plan_for(directory(
        BASE + 0x2010,
        BASE + 0x2018,
        BASE + 0x2FFC,
        0,
        Vec::new(),
    ))
    .expect("the last four bytes lie in the image")
    .expect("a program with a TLS directory has a plan");
    assert_eq!(last.index_rva, 0x2FFC);

    // The last one is a 64-bit VA whose RVA does not fit in 32 bits. Truncated, it would be inside the image.
    for index in [BASE + 0x2FFD, BASE - 4, BASE + 0x1_0000_2020] {
        assert_eq!(
            plan_for(directory(
                BASE + 0x2010,
                BASE + 0x2018,
                index,
                0,
                Vec::new()
            )),
            Err(LoadError::OutOfBounds("per-thread index")),
            "index VA {index:#x}"
        );
    }
}

#[test]
fn each_thread_routine_must_start_inside_the_image() {
    // The last byte of the image is a legal routine address, and the routines keep their order.
    let plan = plan_for(directory(
        BASE + 0x2010,
        BASE + 0x2018,
        BASE + 0x2020,
        0,
        vec![BASE + 0x1000, BASE + 0x2FFF],
    ))
    .expect("the routines lie in the image")
    .expect("a program with a TLS directory has a plan");
    assert_eq!(plan.callback_rvas, vec![0x1000, 0x2FFF]);

    for routine in [BASE + 0x3000, BASE - 1, BASE + 0x1_0000_1000] {
        assert_eq!(
            plan_for(directory(
                BASE + 0x2010,
                BASE + 0x2018,
                BASE + 0x2020,
                0,
                vec![routine]
            )),
            Err(LoadError::OutOfBounds("thread routine")),
            "routine VA {routine:#x}"
        );
    }
}

#[test]
fn a_zero_fill_of_u32_max_is_refused_with_its_full_size() {
    // The total is 8 + u32::MAX, which does not fit in 32 bits. The refusal comes before any allocation.
    let tls = directory(
        BASE + 0x2010,
        BASE + 0x2018,
        BASE + 0x2020,
        u32::MAX,
        Vec::new(),
    );
    assert_eq!(
        plan_for(tls),
        Err(LoadError::Refused(
            "per-thread data of 4294967303 bytes is over the limit".to_string()
        ))
    );

    // With no data, the total is u32::MAX itself.
    let empty = directory(
        BASE + 0x2010,
        BASE + 0x2010,
        BASE + 0x2020,
        u32::MAX,
        Vec::new(),
    );
    assert_eq!(
        plan_for(empty),
        Err(LoadError::Refused(
            "per-thread data of 4294967295 bytes is over the limit".to_string()
        ))
    );
}

#[test]
fn the_template_limit_is_inclusive() {
    let limit = usize::try_from(MAX_TLS_TEMPLATE).expect("the limit fits in usize");
    // Eight bytes of data and this much zero fill make a template of exactly the limit.
    let fill = MAX_TLS_TEMPLATE - 8;
    let at_limit = plan_for(directory(
        BASE + 0x2010,
        BASE + 0x2018,
        BASE + 0x2020,
        fill,
        Vec::new(),
    ))
    .expect("a template of the limit is accepted")
    .expect("a program with a TLS directory has a plan");
    assert_eq!(at_limit.template.len(), limit);

    // One more byte of zero fill is over the limit.
    assert_eq!(
        plan_for(directory(
            BASE + 0x2010,
            BASE + 0x2018,
            BASE + 0x2020,
            fill + 1,
            Vec::new()
        )),
        Err(LoadError::Refused(
            "per-thread data of 1048577 bytes is over the limit".to_string()
        ))
    );
}

#[test]
fn a_program_without_a_tls_directory_has_no_plan() {
    assert_eq!(tls_plan(&pe(), &image()), Ok(None));
}
