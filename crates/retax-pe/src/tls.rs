//! The TLS directory: the thread-local data template, and the callbacks run when threads start and exit.

use crate::error::PeError;
use crate::view::{View, add};
use crate::{MAX_TLS_CALLBACKS, PeFile};

/// Directory index of the TLS table.
const TLS_DIRECTORY: usize = 9;
const TLS_DIRECTORY_SIZE: u32 = 40;
const CALLBACK_SIZE: u32 = 8;

/// The TLS directory. The addresses are VAs, not RVAs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tls {
    pub raw_data_start_va: u64,
    pub raw_data_end_va: u64,
    pub address_of_index_va: u64,
    pub callbacks_va: u64,
    pub size_of_zero_fill: u32,
    pub characteristics: u32,
    pub callbacks: Vec<u64>,
}

/// Reads the TLS directory, if the image has one.
pub(crate) fn read_tls(pe: &PeFile, view: &View<'_>) -> Result<Option<Tls>, PeError> {
    let Some(dir) = pe.dir(TLS_DIRECTORY) else {
        return Ok(None);
    };
    if dir.size < TLS_DIRECTORY_SIZE {
        return Err(PeError::Malformed {
            what: "TLS directory",
        });
    }
    let at = view.rva_to_offset(dir.rva, TLS_DIRECTORY_SIZE, "TLS directory")?;
    let field = |delta: u64| add(at, delta, "TLS directory");
    let raw_data_start_va = view.u64_at(field(0)?, "TLS directory")?;
    let raw_data_end_va = view.u64_at(field(8)?, "TLS directory")?;
    let address_of_index_va = view.u64_at(field(16)?, "TLS directory")?;
    let callbacks_va = view.u64_at(field(24)?, "TLS directory")?;
    let size_of_zero_fill = view.u32_at(field(32)?, "TLS directory")?;
    let characteristics = view.u32_at(field(36)?, "TLS directory")?;
    let callbacks = if callbacks_va == 0 {
        Vec::new()
    } else {
        read_callbacks(view, callbacks_va)?
    };
    Ok(Some(Tls {
        raw_data_start_va,
        raw_data_end_va,
        address_of_index_va,
        callbacks_va,
        size_of_zero_fill,
        characteristics,
        callbacks,
    }))
}

/// The callback VAs from `first_va` up to the zero terminator. More than `MAX_TLS_CALLBACKS` is `TooMany`.
fn read_callbacks(view: &View<'_>, first_va: u64) -> Result<Vec<u64>, PeError> {
    let mut callbacks = Vec::new();
    let mut rva = view.va_to_rva(first_va, "TLS callbacks")?;
    loop {
        let at = view.rva_to_offset(rva, CALLBACK_SIZE, "TLS callback")?;
        let va = view.u64_at(at, "TLS callback")?;
        if va == 0 {
            return Ok(callbacks);
        }
        if callbacks.len() >= MAX_TLS_CALLBACKS as usize {
            return Err(PeError::TooMany {
                what: "TLS callbacks",
                limit: MAX_TLS_CALLBACKS,
            });
        }
        callbacks.push(va);
        rva = rva
            .checked_add(CALLBACK_SIZE)
            .ok_or(PeError::RvaOutOfBounds {
                what: "TLS callback",
                rva,
            })?;
    }
}
