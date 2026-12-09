//! Import and delay-import directories: each DLL, and the functions named or numbered from it.

use crate::error::PeError;
use crate::view::{View, add};
use crate::{
    DataDirectory, MAX_IMPORT_LIBRARIES, MAX_IMPORTS_PER_LIBRARY, MAX_TOTAL_IMPORTS, PeFile,
};

/// Directory index of the import table.
const IMPORT_DIRECTORY: usize = 1;
/// Directory index of the delay-import table.
const DELAY_DIRECTORY: usize = 13;
const IMPORT_DESCRIPTOR_SIZE: u32 = 20;
const DELAY_DESCRIPTOR_SIZE: u32 = 32;
const THUNK_SIZE: u32 = 8;
/// Bit 63 of a thunk: the import is by ordinal, not by name.
const ORDINAL_FLAG: u64 = 1 << 63;
/// Bit 0 of a delay descriptor's attributes: its addresses are RVAs, not VAs.
const DELAY_RVA_BASED: u32 = 1;

/// A DLL and the functions imported from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportLibrary {
    pub name: String,
    /// The RVA the loader writes each import's address to. Stored as read, so it may be 0.
    pub address_table_rva: u32,
    pub entries: Vec<ImportEntry>,
}

/// One imported function: by name, with the loader's hint, or by ordinal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportEntry {
    Name { hint: u16, name: String },
    Ordinal(u16),
}

/// Reads the import and delay-import tables. Imports from both count against one `MAX_TOTAL_IMPORTS`.
pub(crate) fn read_directories(
    pe: &PeFile,
    view: &mut View<'_>,
) -> Result<(Vec<ImportLibrary>, Vec<ImportLibrary>), PeError> {
    let mut total = 0;
    let imports = match pe.dir(IMPORT_DIRECTORY) {
        Some(dir) => read_imports(view, dir, &mut total)?,
        None => Vec::new(),
    };
    let delay_imports = match pe.dir(DELAY_DIRECTORY) {
        Some(dir) => read_delay_imports(view, dir, &mut total)?,
        None => Vec::new(),
    };
    Ok((imports, delay_imports))
}

/// The import descriptors from `dir` up to the all-zero terminator.
fn read_imports(
    view: &mut View<'_>,
    dir: DataDirectory,
    total: &mut usize,
) -> Result<Vec<ImportLibrary>, PeError> {
    let mut libraries = Vec::new();
    let mut rva = dir.rva;
    loop {
        let at = view.rva_to_offset(rva, IMPORT_DESCRIPTOR_SIZE, "import descriptor")?;
        if is_zero(view, at, IMPORT_DESCRIPTOR_SIZE, "import descriptor")? {
            return Ok(libraries);
        }
        check_room(libraries.len(), MAX_IMPORT_LIBRARIES, "import libraries")?;
        let original_first_thunk = u32_field(view, at, 0, "import descriptor")?;
        let name_rva = u32_field(view, at, 12, "import descriptor")?;
        let first_thunk = u32_field(view, at, 16, "import descriptor")?;
        // The import name table is used when present; otherwise the first thunk table is.
        let thunk_rva = if original_first_thunk != 0 {
            original_first_thunk
        } else {
            first_thunk
        };
        if thunk_rva == 0 || name_rva == 0 {
            return Err(PeError::Malformed {
                what: "import descriptor",
            });
        }
        let name = view.name_at(name_rva, "import library name")?;
        let entries = read_thunks(view, thunk_rva, total)?;
        libraries.push(ImportLibrary {
            name,
            address_table_rva: first_thunk,
            entries,
        });
        rva = next_rva(rva, IMPORT_DESCRIPTOR_SIZE, "import descriptor")?;
    }
}

/// The delay descriptors from `dir` up to the all-zero terminator.
fn read_delay_imports(
    view: &mut View<'_>,
    dir: DataDirectory,
    total: &mut usize,
) -> Result<Vec<ImportLibrary>, PeError> {
    let mut libraries = Vec::new();
    let mut rva = dir.rva;
    loop {
        let at = view.rva_to_offset(rva, DELAY_DESCRIPTOR_SIZE, "delay import descriptor")?;
        if is_zero(view, at, DELAY_DESCRIPTOR_SIZE, "delay import descriptor")? {
            return Ok(libraries);
        }
        check_room(
            libraries.len(),
            MAX_IMPORT_LIBRARIES,
            "delay import libraries",
        )?;
        let attributes = u32_field(view, at, 0, "delay import descriptor")?;
        if (attributes & DELAY_RVA_BASED) == 0 {
            return Err(PeError::Unsupported {
                what: "VA-based delay import descriptor",
            });
        }
        let name_rva = u32_field(view, at, 4, "delay import descriptor")?;
        let address_table_rva = u32_field(view, at, 12, "delay import descriptor")?;
        let thunk_rva = u32_field(view, at, 16, "delay import descriptor")?;
        if thunk_rva == 0 || name_rva == 0 {
            return Err(PeError::Malformed {
                what: "delay import descriptor",
            });
        }
        let name = view.name_at(name_rva, "delay import library name")?;
        let entries = read_thunks(view, thunk_rva, total)?;
        libraries.push(ImportLibrary {
            name,
            address_table_rva,
            entries,
        });
        rva = next_rva(rva, DELAY_DESCRIPTOR_SIZE, "delay import descriptor")?;
    }
}

/// The thunks from `first` up to the zero terminator. Each import counts against
/// `MAX_IMPORTS_PER_LIBRARY` for its list, and against `total` before it is added.
fn read_thunks(
    view: &mut View<'_>,
    first: u32,
    total: &mut usize,
) -> Result<Vec<ImportEntry>, PeError> {
    let mut entries = Vec::new();
    let mut rva = first;
    loop {
        let at = view.rva_to_offset(rva, THUNK_SIZE, "import thunk")?;
        let thunk = view.u64_at(at, "import thunk")?;
        if thunk == 0 {
            return Ok(entries);
        }
        check_room(
            entries.len(),
            MAX_IMPORTS_PER_LIBRARY,
            "imports per library",
        )?;
        check_room(*total, MAX_TOTAL_IMPORTS, "imports")?;
        let entry = if (thunk & ORDINAL_FLAG) != 0 {
            ImportEntry::Ordinal((thunk & 0xFFFF) as u16)
        } else {
            read_hint_name(view, thunk)?
        };
        entries.push(entry);
        // check_room above keeps the total below MAX_TOTAL_IMPORTS, so this never reaches usize::MAX.
        *total = total.saturating_add(1);
        rva = next_rva(rva, THUNK_SIZE, "import thunk")?;
    }
}

/// The hint and name of a thunk that imports by name. Bits 31 to 62 must be zero, so the name's
/// RVA fits in 31 bits.
fn read_hint_name(view: &mut View<'_>, thunk: u64) -> Result<ImportEntry, PeError> {
    let rva = u32::try_from(thunk)
        .ok()
        .filter(|&rva| rva < 0x8000_0000)
        .ok_or(PeError::Malformed {
            what: "import thunk",
        })?;
    let hint_at = view.rva_to_offset(rva, 2, "import hint")?;
    let hint = view.u16_at(hint_at, "import hint")?;
    let name_rva = rva.checked_add(2).ok_or(PeError::RvaOutOfBounds {
        what: "import name",
        rva,
    })?;
    let name = view.name_at(name_rva, "import name")?;
    Ok(ImportEntry::Name { hint, name })
}

/// Whether the `len` bytes at file offset `at` are all zero.
fn is_zero(view: &View<'_>, at: u64, len: u32, what: &'static str) -> Result<bool, PeError> {
    Ok(view
        .bytes_at(at, u64::from(len), what)?
        .iter()
        .all(|&byte| byte == 0))
}

/// The u32 `delta` bytes into the record at file offset `at`.
fn u32_field(view: &View<'_>, at: u64, delta: u64, what: &'static str) -> Result<u32, PeError> {
    view.u32_at(add(at, delta, what)?, what)
}

/// `TooMany` unless one more item fits under `limit`.
fn check_room(count: usize, limit: u32, what: &'static str) -> Result<(), PeError> {
    if count < limit as usize {
        Ok(())
    } else {
        Err(PeError::TooMany { what, limit })
    }
}

/// The RVA `by` bytes past `rva`, or `RvaOutOfBounds` if that wraps past 32 bits.
fn next_rva(rva: u32, by: u32, what: &'static str) -> Result<u32, PeError> {
    rva.checked_add(by)
        .ok_or(PeError::RvaOutOfBounds { what, rva })
}
