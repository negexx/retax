//! The exception directory: the runtime function table that unwinding uses to find each function's frame.

use crate::error::PeError;
use crate::view::{View, add, element};
use crate::{MAX_EXCEPTION_ENTRIES, PeFile};

/// Directory index of the exception table.
const EXCEPTION_DIRECTORY: usize = 3;
const RUNTIME_FUNCTION_SIZE: u32 = 12;
/// Some .NET `ReadyToRun` images end the table with this word, and the directory size counts it.
const TABLE_TERMINATOR: u32 = 0xFFFF_FFFF;
const TERMINATOR_SIZE: u32 = 4;

/// One x64 `RUNTIME_FUNCTION`: a function's RVA range, and the RVA of its unwind info.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeFunction {
    pub begin_rva: u32,
    pub end_rva: u32,
    pub unwind_info_rva: u32,
}

/// Reads the exception directory, if the image has one. The entry count comes from the directory
/// size, so it is checked before the table is read. A size of 12n+4 is n entries and a terminator,
/// which is accepted only when its four bytes are 0xFFFFFFFF.
pub(crate) fn read_exceptions(
    pe: &PeFile,
    view: &View<'_>,
) -> Result<Vec<RuntimeFunction>, PeError> {
    let Some(dir) = pe.dir(EXCEPTION_DIRECTORY) else {
        return Ok(Vec::new());
    };
    let remainder = dir.size % RUNTIME_FUNCTION_SIZE;
    if remainder != 0 && remainder != TERMINATOR_SIZE {
        return Err(PeError::Malformed {
            what: "exception directory",
        });
    }
    // Division rounds down, so a 12n+4 size gives n entries and leaves the terminator out of the count.
    let count = dir.size / RUNTIME_FUNCTION_SIZE;
    if count > MAX_EXCEPTION_ENTRIES {
        return Err(PeError::TooMany {
            what: "exception entries",
            limit: MAX_EXCEPTION_ENTRIES,
        });
    }
    let start = view.rva_to_offset(dir.rva, dir.size, "exception directory")?;
    if remainder == TERMINATOR_SIZE {
        // The terminator comes right after the last entry, at 12 bytes per entry from the start.
        let at = element(
            start,
            u64::from(count),
            u64::from(RUNTIME_FUNCTION_SIZE),
            "exception directory",
        )?;
        if view.u32_at(at, "exception directory")? != TABLE_TERMINATOR {
            return Err(PeError::Malformed {
                what: "exception directory",
            });
        }
    }
    let what = "runtime function";
    let mut functions = Vec::new();
    for index in 0..count {
        let at = element(
            start,
            u64::from(index),
            u64::from(RUNTIME_FUNCTION_SIZE),
            what,
        )?;
        functions.push(RuntimeFunction {
            begin_rva: view.u32_at(at, what)?,
            end_rva: view.u32_at(add(at, 4, what)?, what)?,
            unwind_info_rva: view.u32_at(add(at, 8, what)?, what)?,
        });
    }
    Ok(functions)
}
