//! Resolves a program's imports to addresses and writes them into the program's import address tables.
//! A stand-in, which is retax's own function, answers the imports that name it. Any other import is passed
//! to a `system` resolver. `system_resolver` answers from the System32 folder with `LoadLibraryExW` and
//! `GetProcAddress`.

use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::mem::size_of;
use std::ptr::{null_mut, without_provenance, without_provenance_mut};

use retax_pe::{ImportEntry, ImportLibrary, PeFile};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

use crate::error::LoadError;

/// The bytes of one import address table entry, which holds a 64-bit address.
const SLOT_LEN: usize = size_of::<u64>();
/// The longest library name that is given to Windows, in UTF-16 code units. It is also the longest file
/// name component that Windows allows.
const MAX_LIBRARY_NAME_UNITS: usize = 255;

/// What a stand-in provides: a function by name, or by ordinal.
#[derive(Debug, PartialEq, Eq)]
pub enum Symbol {
    /// The function with this name. The match is case-sensitive.
    Name(&'static str),
    /// The function with this ordinal.
    Ordinal(u16),
}

/// A function that retax provides in place of an import. It answers an import whose library name is
/// `library`, ignoring ASCII case, and whose symbol is `symbol`.
#[derive(Debug, PartialEq, Eq)]
pub struct StandIn {
    pub library: &'static str,
    pub symbol: Symbol,
    /// The address that the import's slot receives.
    pub address: usize,
}

/// An import address to write: the RVA of its slot in the program's image, and the address that it holds.
#[derive(Debug, PartialEq, Eq)]
pub struct Slot {
    pub rva: u32,
    pub address: u64,
}

/// Finds an address for each import in `pe`, and the slot that holds it. Entry `i` of a library goes to the
/// slot at `address_table_rva + 8 * i`. A stand-in answers an import first. Otherwise `system` is asked, but
/// only about a plain library name: one with no `\`, `/`, `:` or NUL, and at most 255 UTF-16 units. Writing
/// the slots is left to `write_slots`.
///
/// # Errors
///
/// Returns `OutOfBounds("import slot")` at the first import whose address table is at RVA 0, or whose slot
/// does not fit in `SizeOfImage`. Returns `MissingImports`, with one line for each import that nothing
/// resolved in file order, if any import is unresolved.
pub fn resolve_imports(
    pe: &PeFile,
    stand_ins: &[StandIn],
    mut system: impl FnMut(&str, &ImportEntry) -> Option<u64>,
) -> Result<Vec<Slot>, LoadError> {
    let mut slots = Vec::new();
    let mut missing = Vec::new();
    for library in &pe.imports {
        for (index, entry) in library.entries.iter().enumerate() {
            let rva = slot_rva(pe, library, index).ok_or(LoadError::OutOfBounds("import slot"))?;
            let address = match stand_in_address(stand_ins, &library.name, entry) {
                Some(address) => Some(address),
                None if is_plain_library_name(&library.name) => system(&library.name, entry),
                None => None,
            };
            match address {
                Some(address) => slots.push(Slot { rva, address }),
                None => missing.push(missing_line(&library.name, entry)),
            }
        }
    }
    if missing.is_empty() {
        Ok(slots)
    } else {
        Err(LoadError::MissingImports(missing))
    }
}

/// Writes each slot's address as a little-endian u64 at its RVA in `image`.
///
/// # Errors
///
/// Returns `OutOfBounds("import slot")` if a slot's 8 bytes do not all lie inside `image`. The slots before
/// the failing one stay written.
pub fn write_slots(image: &mut [u8], slots: &[Slot]) -> Result<(), LoadError> {
    for slot in slots {
        let target = slot_bytes(image, slot.rva).ok_or(LoadError::OutOfBounds("import slot"))?;
        // `slot_bytes` returns exactly SLOT_LEN bytes, so `copy_from_slice` cannot panic.
        target.copy_from_slice(&slot.address.to_le_bytes());
    }
    Ok(())
}

/// A resolver for `resolve_imports` that asks Windows for the System32 copy of each library, and for each
/// import from it with `GetProcAddress`. Each library name is looked up once, ignoring ASCII case, and a
/// failed lookup is remembered too. A name that is not a plain library name is refused without a call to
/// Windows. A loaded library is never freed, so its addresses stay valid until the process ends.
pub fn system_resolver() -> impl FnMut(&str, &ImportEntry) -> Option<u64> {
    let mut modules: HashMap<String, Option<usize>> = HashMap::new();
    move |library, entry| {
        let module = *modules
            .entry(library.to_ascii_lowercase())
            .or_insert_with(|| load_system_library(library));
        procedure_address(module?, entry)
    }
}

impl Symbol {
    /// Whether this symbol is the import `entry`: a name matches a name exactly, and an ordinal matches an
    /// ordinal.
    fn matches(&self, entry: &ImportEntry) -> bool {
        match (self, entry) {
            (Self::Name(wanted), ImportEntry::Name { name, .. }) => *wanted == name.as_str(),
            (Self::Ordinal(wanted), ImportEntry::Ordinal(ordinal)) => wanted == ordinal,
            _ => false,
        }
    }
}

/// The RVA of entry `index` in `library`'s address table, if the table is set and the slot's 8 bytes lie
/// inside the image. An address table at RVA 0 counts as not set.
fn slot_rva(pe: &PeFile, library: &ImportLibrary, index: usize) -> Option<u32> {
    if library.address_table_rva == 0 {
        return None;
    }
    let stride = u32::try_from(SLOT_LEN).ok()?;
    let offset = u32::try_from(index).ok()?.checked_mul(stride)?;
    let rva = library.address_table_rva.checked_add(offset)?;
    let end = rva.checked_add(stride)?;
    (end <= pe.size_of_image).then_some(rva)
}

/// The address of the stand-in that answers `entry`, imported from `library`, if there is one.
fn stand_in_address(stand_ins: &[StandIn], library: &str, entry: &ImportEntry) -> Option<u64> {
    stand_ins
        .iter()
        .find(|stand_in| {
            stand_in.library.eq_ignore_ascii_case(library) && stand_in.symbol.matches(entry)
        })
        .map(|stand_in| stand_in.address as u64)
}

/// The line that names an import that nothing resolved: `"{library} {name}"`, or `"{library} ordinal {n}"`.
fn missing_line(library: &str, entry: &ImportEntry) -> String {
    match entry {
        ImportEntry::Name { name, .. } => format!("{library} {name}"),
        ImportEntry::Ordinal(ordinal) => format!("{library} ordinal {ordinal}"),
    }
}

/// Whether `name` may be given to Windows as a library name. A path separator or a colon can name a file
/// anywhere, a NUL would end the name early, and a name over `MAX_LIBRARY_NAME_UNITS` is longer than a file
/// name may be.
fn is_plain_library_name(name: &str) -> bool {
    !name.contains(['\\', '/', ':', '\0']) && name.encode_utf16().count() <= MAX_LIBRARY_NAME_UNITS
}

/// The bytes of `image` that a slot at `rva` occupies, or `None` if they do not all lie inside `image`.
fn slot_bytes(image: &mut [u8], rva: u32) -> Option<&mut [u8]> {
    let start = usize::try_from(rva).ok()?;
    let end = start.checked_add(SLOT_LEN)?;
    image.get_mut(start..end)
}

/// Loads the System32 copy of `name` and returns its module handle as an address. Returns `None` if `name` is
/// not a plain library name, or if Windows cannot load it. The module is never freed.
fn load_system_library(name: &str) -> Option<usize> {
    if !is_plain_library_name(name) {
        return None;
    }
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that lives until the call returns. A null file handle makes
    // Windows open the file itself, and the flag limits the search for a name with no path to the System32 folder.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    (!module.is_null()).then_some(module as usize)
}

/// The address that `GetProcAddress` gives for `entry` in `module`, or `None` if the module does not export it.
/// Ordinal 0 is never an export.
fn procedure_address(module: usize, entry: &ImportEntry) -> Option<u64> {
    let module = without_provenance_mut::<c_void>(module);
    match entry {
        ImportEntry::Ordinal(0) => None,
        // An ordinal is passed as the pointer value itself. It is below 0x10000, so it is not a real address.
        ImportEntry::Ordinal(ordinal) => {
            proc_address(module, without_provenance(usize::from(*ordinal)))
        }
        ImportEntry::Name { name, .. } => {
            let name = CString::new(name.as_str()).ok()?;
            proc_address(module, name.as_ptr().cast())
        }
    }
}

/// Calls `GetProcAddress` on `module` for `name`. `name` is a NUL-terminated string, or an ordinal passed as the
/// pointer value. The address that comes back is turned into a number. It is never called or read.
fn proc_address(module: *mut c_void, name: *const u8) -> Option<u64> {
    // SAFETY: `module` comes only from `load_system_library`, so it is a handle that `LoadLibraryExW` returned, and
    // it is never freed. `name` is a string that lives until this call returns, or an ordinal below 0x10000. For an
    // ordinal, `GetProcAddress` reads the low word and never dereferences the pointer.
    let function = unsafe { GetProcAddress(module, name) };
    function.map(|address| address as usize as u64)
}
