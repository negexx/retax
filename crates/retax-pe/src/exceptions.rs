//! The exception directory: the runtime function table that unwinding uses to find each function's frame.

use crate::error::PeError;
use crate::view::{View, add, element};
use crate::{MAX_EXCEPTION_ENTRIES, PeFile};

/// Directory index of the exception table.
const EXCEPTION_DIRECTORY: usize = 3;
const RUNTIME_FUNCTION_SIZE: u32 = 12;

/// One x64 `RUNTIME_FUNCTION`: a function's RVA range, and the RVA of its unwind info.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeFunction {
    pub begin_rva: u32,
    pub end_rva: u32,
    pub unwind_info_rva: u32,
}

/// Reads the exception directory, if the image has one. The entry count comes from the directory
/// size, so it is checked before the table is read.
pub(crate) fn read_exceptions(
    pe: &PeFile,
    view: &View<'_>,
) -> Result<Vec<RuntimeFunction>, PeError> {
    let Some(dir) = pe.dir(EXCEPTION_DIRECTORY) else {
        return Ok(Vec::new());
    };
    if dir.size % RUNTIME_FUNCTION_SIZE != 0 {
        return Err(PeError::Malformed {
            what: "exception directory",
        });
    }
    let count = dir.size / RUNTIME_FUNCTION_SIZE;
    if count > MAX_EXCEPTION_ENTRIES {
        return Err(PeError::TooMany {
            what: "exception entries",
            limit: MAX_EXCEPTION_ENTRIES,
        });
    }
    let start = view.rva_to_offset(dir.rva, dir.size, "exception directory")?;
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
