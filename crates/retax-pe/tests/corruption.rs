//! Corruption sweep over `full_image()`: every truncation must return an error, and no single-byte
//! corruption may panic or hang the parser.

mod common;

use std::any::Any;
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use common::full_image;
use retax_pe::parse;

/// The byte values written over each offset.
const CORRUPT_VALUES: [u8; 3] = [0x00, 0xFF, 0x80];

/// How long the parser may take on one input before the sweep reports it as a hang.
const HANG_TIMEOUT: Duration = Duration::from_secs(10);

/// One input to the parser, built from the full image.
#[derive(Clone, Copy)]
enum Case {
    /// The first `len` bytes of the image.
    Truncated { len: usize },
    /// The image with the byte at `offset` replaced by `value`.
    Corrupted { offset: usize, value: u8 },
}

impl Case {
    fn bytes(self, image: &[u8]) -> Vec<u8> {
        match self {
            Case::Truncated { len } => image[..len].to_vec(),
            Case::Corrupted { offset, value } => {
                let mut bytes = image.to_vec();
                bytes[offset] = value;
                bytes
            }
        }
    }
}

impl fmt::Display for Case {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Case::Truncated { len } => write!(f, "truncation to length {len} (0x{len:x})"),
            Case::Corrupted { offset, value } => {
                write!(f, "offset {offset} (0x{offset:x}) set to 0x{value:02x}")
            }
        }
    }
}

/// Whether `parse` returned `Ok`, or the message of the panic it raised.
type Outcome = Result<bool, String>;

/// Runs `parse` on every case in order, in a worker thread. Fails on the first case that panics,
/// hangs, or returns `Ok` for a truncation. The worker sends one outcome per case, in order, so
/// the case with no outcome when the timeout expires is the one that hangs.
fn sweep(image: Vec<u8>, cases: Vec<Case>) {
    let (tx, rx) = mpsc::channel::<Outcome>();
    let worker_cases = cases.clone();
    thread::spawn(move || {
        for case in worker_cases {
            let bytes = case.bytes(&image);
            let outcome = panic::catch_unwind(AssertUnwindSafe(|| parse(&bytes).is_ok()))
                .map_err(|payload| panic_message(payload.as_ref()));
            if tx.send(outcome).is_err() {
                return;
            }
        }
    });

    for &case in &cases {
        match rx.recv_timeout(HANG_TIMEOUT) {
            Ok(Err(message)) => panic!("parse panicked on {case}: {message}"),
            Ok(Ok(true)) if matches!(case, Case::Truncated { .. }) => {
                panic!("parse accepted {case}; a truncated image must be an error")
            }
            Ok(Ok(_)) => {}
            Err(RecvTimeoutError::Timeout) => {
                panic!("parse did not return for {case} within {HANG_TIMEOUT:?}")
            }
            Err(RecvTimeoutError::Disconnected) => {
                panic!("sweep worker stopped before {case}")
            }
        }
    }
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
    let cases = (0..image.len())
        .map(|len| Case::Truncated { len })
        .collect();
    sweep(image, cases);
}

#[test]
fn single_byte_corruptions_never_panic_or_hang() {
    let image = full_image().bytes;
    let cases = (0..image.len())
        .flat_map(|offset| CORRUPT_VALUES.map(|value| Case::Corrupted { offset, value }))
        .collect();
    sweep(image, cases);
}
