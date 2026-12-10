//! The export directory: the DLL's name, and its functions by ordinal, with the names that select them.

use std::collections::BTreeMap;

use crate::error::PeError;
use crate::view::{View, add};
use crate::{MAX_EXPORTS, PeFile};

/// Directory index of the export table.
const EXPORT_DIRECTORY: usize = 0;
const EXPORT_DIRECTORY_SIZE: u32 = 40;
const FUNCTION_RVA_SIZE: u32 = 4;
const NAME_RVA_SIZE: u32 = 4;
const NAME_ORDINAL_SIZE: u32 = 2;

/// The export directory: the DLL's name, and the functions it exports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exports {
    pub name: String,
    pub ordinal_base: u32,
    pub functions: Vec<Export>,
    /// The names that select a function slot whose RVA is 0. Such a slot points nowhere, so it is not in `functions`.
    pub empty_names: Vec<String>,
}

/// One exported function. `names` lists every name that selects it, in name-table order. It is empty
/// when only its ordinal exports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub ordinal: u32,
    pub rva: u32,
    pub names: Vec<String>,
}

/// Reads the export directory, if the image has one.
pub(crate) fn read_exports(pe: &PeFile, view: &mut View<'_>) -> Result<Option<Exports>, PeError> {
    let Some(dir) = pe.dir(EXPORT_DIRECTORY) else {
        return Ok(None);
    };
    if dir.size < EXPORT_DIRECTORY_SIZE {
        return Err(PeError::Malformed {
            what: "export directory",
        });
    }
    let at = view.rva_to_offset(dir.rva, EXPORT_DIRECTORY_SIZE, "export directory")?;
    let name_rva = field(view, at, 12)?;
    let ordinal_base = field(view, at, 16)?;
    let function_count = field(view, at, 20)?;
    let name_count = field(view, at, 24)?;
    let functions_rva = field(view, at, 28)?;
    let names_rva = field(view, at, 32)?;
    let name_ordinals_rva = field(view, at, 36)?;

    // Both counts are checked before any table is read.
    if function_count > MAX_EXPORTS {
        return Err(PeError::TooMany {
            what: "export functions",
            limit: MAX_EXPORTS,
        });
    }
    if name_count > MAX_EXPORTS {
        return Err(PeError::TooMany {
            what: "export names",
            limit: MAX_EXPORTS,
        });
    }
    if name_rva == 0 {
        return Err(PeError::Malformed {
            what: "export directory",
        });
    }
    let name = view.name_at(name_rva, "export directory name")?;

    let mut names = read_names(
        view,
        name_count,
        names_rva,
        name_ordinals_rva,
        function_count,
    )?;
    let mut functions = Vec::new();
    for index in 0..function_count {
        let at = entry_offset(
            view,
            functions_rva,
            index,
            FUNCTION_RVA_SIZE,
            "export function",
        )?;
        let rva = view.u32_at(at, "export function")?;
        // A slot at RVA 0 is not a function. Its names stay in `names`, and are kept below.
        if rva == 0 {
            continue;
        }
        let ordinal = ordinal_base.checked_add(index).ok_or(PeError::Malformed {
            what: "export ordinal",
        })?;
        functions.push(Export {
            ordinal,
            rva,
            names: names.remove(&index).unwrap_or_default(),
        });
    }
    let empty_names = names.into_values().flatten().collect();
    Ok(Some(Exports {
        name,
        ordinal_base,
        functions,
        empty_names,
    }))
}

/// The names keyed by the function index their name ordinal selects. Each name table entry is read
/// once, and every name is kept, in name-table order.
fn read_names(
    view: &mut View<'_>,
    count: u32,
    names_rva: u32,
    name_ordinals_rva: u32,
    function_count: u32,
) -> Result<BTreeMap<u32, Vec<String>>, PeError> {
    let mut names: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for index in 0..count {
        let ordinal_at = entry_offset(
            view,
            name_ordinals_rva,
            index,
            NAME_ORDINAL_SIZE,
            "export name ordinal",
        )?;
        // Name ordinals are indices into the function table, so `ordinal_base` does not apply.
        let function_index = u32::from(view.u16_at(ordinal_at, "export name ordinal")?);
        if function_index >= function_count {
            return Err(PeError::Malformed {
                what: "export name ordinal",
            });
        }
        let name_at = entry_offset(view, names_rva, index, NAME_RVA_SIZE, "export name")?;
        let name_rva = view.u32_at(name_at, "export name")?;
        if name_rva == 0 {
            return Err(PeError::Malformed {
                what: "export name",
            });
        }
        let name = view.name_at(name_rva, "export name")?;
        names.entry(function_index).or_default().push(name);
    }
    Ok(names)
}

/// File offset of entry `index` in the table of `stride`-byte entries at RVA `table`.
fn entry_offset(
    view: &View<'_>,
    table: u32,
    index: u32,
    stride: u32,
    what: &'static str,
) -> Result<u64, PeError> {
    if table == 0 {
        return Err(PeError::Malformed { what });
    }
    let rva = index
        .checked_mul(stride)
        .and_then(|delta| table.checked_add(delta))
        .ok_or(PeError::RvaOutOfBounds { what, rva: table })?;
    view.rva_to_offset(rva, stride, what)
}

/// The u32 field `delta` bytes into the export directory at file offset `at`.
fn field(view: &View<'_>, at: u64, delta: u64) -> Result<u32, PeError> {
    view.u32_at(add(at, delta, "export directory")?, "export directory")
}
