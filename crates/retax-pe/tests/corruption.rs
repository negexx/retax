//! Corruption sweeps over `full_image()`. Each sweep runs `parse` on every case in order, in a worker
//! thread. It fails on a panic, on a hang, and on a result that `Case::must_succeed` forbids:
//!
//! - Every truncation must be an error.
//! - A `SectionCut` is a truncation that also sets the section's `SizeOfRawData` to the bytes left, so the
//!   readers see the cut. It must be an error exactly when it removes a byte a reader needs. The last such
//!   byte is at file offset 0x3417: the exception table is 24 bytes at RVA 0x3400, and the section maps
//!   RVA to file offset, so it ends at 0x3418. The other readers need bytes only up to 0x300E (relocation
//!   block), 0x2918 (TLS callbacks), 0x2119 (export names) and 0x1386 (delay import name). Cuts at or past
//!   0x3418 remove nothing a reader needs, so they are accepted.
//! - Single-byte and 32-bit overwrites may be accepted or rejected. They must only return.
//!
//! When a sweep aborts (a stack overflow or an allocation failure ends the test binary), look in
//! `target/tmp/`, which is `CARGO_TARGET_TMPDIR`. Each sweep writes `<test name>.case` there before every
//! parse, so that file names the input that was running. It holds the case's description, and
//! `full_image()` rebuilds the input from it.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "the sweep helpers fail by panicking, and they index the image they build; a bad index is a test bug that should panic"
)]

mod common;

use std::any::Any;
use std::fmt;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use common::{RUNTIME_FUNCTIONS, SECTION_TABLE, full_image};
use retax_pe::parse;

/// The byte values written over each offset.
const CORRUPT_VALUES: [u8; 3] = [0x00, 0xFF, 0x80];

/// The 32-bit values written at each 4-byte-aligned offset.
const WORD_VALUES: [u32; 3] = [0xFFFF_FFFF, 0x8000_0000, 0x7FFF_FFFF];

/// File offset where the section's raw data starts in `full_image()`, which is also its RVA.
const SECTION_START: usize = 0x1000;

/// File offset of the section's `SizeOfRawData` field.
const SIZE_OF_RAW_DATA: usize = SECTION_TABLE as usize + 16;

/// The exception directory's size, as `common::write_exceptions` sets it.
const EXCEPTION_DIRECTORY_SIZE: usize = 24;

/// The first byte after the last one any reader needs: the exception table ends here.
const LAST_NEEDED_END: usize = RUNTIME_FUNCTIONS as usize + EXCEPTION_DIRECTORY_SIZE;

/// How long the parser may take on one input before the sweep reports it as a hang.
const HANG_TIMEOUT: Duration = Duration::from_secs(10);

/// One input to the parser, built from the full image.
#[derive(Clone, Copy)]
enum Case {
    /// The first `len` bytes of the image. The section still claims its full raw size, so the
    /// section data check rejects every such cut before any reader runs.
    Truncated { len: usize },
    /// The first `len` bytes of the image, with `SizeOfRawData` set to the raw data that remains.
    SectionCut { len: usize },
    /// The image with the byte at `offset` replaced by `value`.
    Corrupted { offset: usize, value: u8 },
    /// The image with the little-endian u32 at `offset` replaced by `value`.
    Word { offset: usize, value: u32 },
}

impl Case {
    fn bytes(self, image: &[u8]) -> Vec<u8> {
        match self {
            Case::Truncated { len } => image[..len].to_vec(),
            Case::SectionCut { len } => {
                let mut bytes = image[..len].to_vec();
                let raw_size =
                    u32::try_from(len - SECTION_START).expect("the image is under 4 GiB");
                bytes[SIZE_OF_RAW_DATA..SIZE_OF_RAW_DATA + 4]
                    .copy_from_slice(&raw_size.to_le_bytes());
                bytes
            }
            Case::Corrupted { offset, value } => {
                let mut bytes = image.to_vec();
                bytes[offset] = value;
                bytes
            }
            Case::Word { offset, value } => {
                let mut bytes = image.to_vec();
                bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                bytes
            }
        }
    }

    /// Whether `parse` must succeed (`Some(true)`), must fail (`Some(false)`), or either (`None`).
    fn must_succeed(self) -> Option<bool> {
        match self {
            Case::Truncated { .. } => Some(false),
            Case::SectionCut { len } => Some(len >= LAST_NEEDED_END),
            Case::Corrupted { .. } | Case::Word { .. } => None,
        }
    }
}

impl fmt::Display for Case {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Case::Truncated { len } => write!(f, "truncation to length {len} (0x{len:x})"),
            Case::SectionCut { len } => write!(
                f,
                "truncation to length {len} (0x{len:x}) with SizeOfRawData {}",
                len.saturating_sub(SECTION_START)
            ),
            Case::Corrupted { offset, value } => {
                write!(f, "offset {offset} (0x{offset:x}) set to 0x{value:02x}")
            }
            Case::Word { offset, value } => {
                write!(f, "offset {offset} (0x{offset:x}) set to u32 0x{value:08x}")
            }
        }
    }
}

/// Whether `parse` returned `Ok`, or the message of the panic it raised.
type Outcome = Result<bool, String>;

/// Runs `parse` on every case in order, in a worker thread. Fails on the first case that panics, hangs,
/// or returns a result that `Case::must_succeed` forbids. The worker sends one outcome per case, in
/// order, so the case with no outcome when the timeout expires is the one that hangs. Before each
/// parse, the worker writes the case to `<test>.case` in `CARGO_TARGET_TMPDIR`.
fn sweep(test: &str, image: Vec<u8>, cases: &[Case]) {
    let record_path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{test}.case"));
    let (tx, rx) = mpsc::channel::<Outcome>();
    let worker_cases = cases.to_vec();
    thread::spawn(move || {
        let mut record = File::create(&record_path).expect("the case file can be created");
        for case in worker_cases {
            record_case(&mut record, &case.to_string()).expect("the case file can be written");
            let bytes = case.bytes(&image);
            let outcome = panic::catch_unwind(AssertUnwindSafe(|| parse(&bytes).is_ok()))
                .map_err(|payload| panic_message(payload.as_ref()));
            if tx.send(outcome).is_err() {
                return;
            }
        }
    });

    for &case in cases {
        match rx.recv_timeout(HANG_TIMEOUT) {
            Ok(Err(message)) => panic!("parse panicked on {case}: {message}"),
            Ok(Ok(accepted)) => match case.must_succeed() {
                Some(true) if !accepted => {
                    panic!("parse rejected {case}, which removes no byte a reader needs")
                }
                Some(false) if accepted => {
                    panic!("parse accepted {case}, which removes a byte a reader needs")
                }
                _ => {}
            },
            Err(RecvTimeoutError::Timeout) => {
                panic!("parse did not return for {case} within {HANG_TIMEOUT:?}")
            }
            Err(RecvTimeoutError::Disconnected) => {
                panic!("sweep worker stopped before {case}")
            }
        }
    }
}

/// Replaces the contents of `record` with `text`. The file stays open across cases, so each case costs
/// two writes and no open or close.
fn record_case(record: &mut File, text: &str) -> io::Result<()> {
    record.set_len(0)?;
    record.seek(SeekFrom::Start(0))?;
    record.write_all(text.as_bytes())
}

/// The text of a panic payload. `panic!` with a literal gives `&str`, with format arguments `String`.
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        text.to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "a panic with a non-text payload".to_string()
    }
}

#[test]
fn every_truncation_is_an_error() {
    let image = full_image().bytes;
    let cases: Vec<Case> = (0..image.len())
        .map(|len| Case::Truncated { len })
        .collect();
    sweep("every_truncation_is_an_error", image, &cases);
}

#[test]
fn section_cut_is_an_error_only_below_the_last_needed_byte() {
    let image = full_image().bytes;
    let cases: Vec<Case> = (SECTION_START..=image.len())
        .map(|len| Case::SectionCut { len })
        .collect();
    sweep(
        "section_cut_is_an_error_only_below_the_last_needed_byte",
        image,
        &cases,
    );
}

#[test]
fn single_byte_corruptions_never_panic_or_hang() {
    let image = full_image().bytes;
    let cases: Vec<Case> = (0..image.len())
        .flat_map(|offset| CORRUPT_VALUES.map(|value| Case::Corrupted { offset, value }))
        .collect();
    sweep("single_byte_corruptions_never_panic_or_hang", image, &cases);
}

#[test]
fn word_overwrites_never_panic_or_hang() {
    let image = full_image().bytes;
    let cases: Vec<Case> = (0..image.len())
        .step_by(4)
        .flat_map(|offset| WORD_VALUES.map(|value| Case::Word { offset, value }))
        .collect();
    sweep("word_overwrites_never_panic_or_hang", image, &cases);
}
