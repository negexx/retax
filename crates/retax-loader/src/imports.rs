//! Resolves a program's imports to addresses and writes them into the program's import address tables.
//! A stand-in, which is retax's own function, answers the imports that name it. Any other import is passed
//! to a `system` resolver. `system_resolver` loads each library with `LoadLibraryExW` and answers from it with
//! `GetProcAddress`. `LOAD_LIBRARY_SEARCH_SYSTEM32` limits where Windows searches for a file, but it does not
//! stop Windows from returning a module of the same name that is already loaded from another folder. So a
//! loaded module is used only when its file lies in the system folder.

use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::mem::size_of;
use std::ptr::{null_mut, with_exposed_provenance_mut, without_provenance};

use retax_pe::{ImportEntry, ImportLibrary, PeFile};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

use crate::error::LoadError;

/// The bytes of one import address table entry, which holds a 64-bit address.
const SLOT_LEN: usize = size_of::<u64>();
/// The longest library name that is given to Windows, in UTF-16 code units. It is also the longest file
/// name component that Windows allows.
const MAX_LIBRARY_NAME_UNITS: usize = 255;
/// The most UTF-16 units of a path that is read from Windows. A longer path is refused.
const MAX_PATH_UNITS: usize = 32_768;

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
/// Windows. A module that Windows returns from outside the system folder counts as not found. A loaded library
/// is never freed, so its addresses stay valid until the process ends.
pub fn system_resolver() -> impl FnMut(&str, &ImportEntry) -> Option<u64> {
    let system = system_folder();
    let mut modules: HashMap<String, Option<usize>> = HashMap::new();
    move |library, entry| {
        let module = *modules
            .entry(library.to_ascii_lowercase())
            .or_insert_with(|| {
                system
                    .as_deref()
                    .and_then(|folder| load_system_library(library, folder))
            });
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

/// The line that names an import that nothing resolved: `"{library} {name}"`, or `"{library} ordinal {n}"`. The
/// names come from the file, so their control characters are escaped, and a name cannot start a new line.
fn missing_line(library: &str, entry: &ImportEntry) -> String {
    let library = escape_control(library);
    match entry {
        ImportEntry::Name { name, .. } => format!("{library} {}", escape_control(name)),
        ImportEntry::Ordinal(ordinal) => format!("{library} ordinal {ordinal}"),
    }
}

/// `text` with each control character written as an escape, such as `\n`, `\0` or `\u{1b}`. Other characters are
/// kept.
fn escape_control(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            escaped.extend(c.escape_debug());
        } else {
            escaped.push(c);
        }
    }
    escaped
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
/// not a plain library name, if Windows cannot load it, or if the module that Windows returns does not lie in
/// `folder`. The flag does not stop Windows from returning a module of the same name that is already loaded from
/// another folder. Such a module is released at once, because its reference was only taken for this check.
fn load_system_library(name: &str, folder: &str) -> Option<usize> {
    if !is_plain_library_name(name) {
        return None;
    }
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that lives until the call returns. `hFile` is reserved and
    // must be null. The flag limits the search for a name with no path to the System32 folder.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        None
    } else if module_is_in_folder(module, folder) {
        Some(module as usize)
    } else {
        // SAFETY: `module` is the handle that `LoadLibraryExW` returned above, and this call releases the reference
        // that call took. The handle is not used again.
        unsafe { FreeLibrary(module) };
        None
    }
}

/// Whether `file`, a full path, names a file that lies directly in `folder`. The folders are compared without
/// regard to ASCII case. A path with no `\`, or one that ends in `\` and so names no file, is in no folder.
fn in_folder(file: &str, folder: &str) -> bool {
    match file.rsplit_once('\\') {
        Some((dir, name)) => !name.is_empty() && dir.eq_ignore_ascii_case(folder),
        None => false,
    }
}

/// Whether the file of `module` lies in `folder`. A module whose file Windows does not name is in no folder.
fn module_is_in_folder(module: HMODULE, folder: &str) -> bool {
    module_file_name(module).is_some_and(|file| in_folder(&file, folder))
}

/// The Windows system folder, such as `C:\Windows\System32`, with no trailing backslash. `None` if Windows does
/// not say.
fn system_folder() -> Option<String> {
    windows_text(|buffer, size| {
        // SAFETY: `buffer` points to `size` writable UTF-16 units, which live until the call returns.
        unsafe { GetSystemDirectoryW(buffer, size) }
    })
}

/// The full path of `module`, from `GetModuleFileNameW`. `None` if Windows does not give one.
fn module_file_name(module: HMODULE) -> Option<String> {
    windows_text(|buffer, size| {
        // SAFETY: `module` is a handle that `LoadLibraryExW` returned and that has not been freed, and `buffer`
        // points to `size` writable UTF-16 units, which live until the call returns.
        unsafe { GetModuleFileNameW(module, buffer, size) }
    })
}

/// Calls `fill` with a buffer of `MAX_PATH_UNITS` units and returns the text that it wrote. `fill` returns the
/// number of units that it wrote, which is 0 on failure and at least the buffer's length when the text does not
/// fit. Both give `None`.
fn windows_text(fill: impl FnOnce(*mut u16, u32) -> u32) -> Option<String> {
    let mut buffer = vec![0u16; MAX_PATH_UNITS];
    let size = u32::try_from(MAX_PATH_UNITS).ok()?;
    let written = usize::try_from(fill(buffer.as_mut_ptr(), size)).ok()?;
    if written == 0 || written >= MAX_PATH_UNITS {
        return None;
    }
    buffer.truncate(written);
    String::from_utf16(&buffer).ok()
}

/// The address that `GetProcAddress` gives for `entry` in `module`, or `None` if the module does not export it.
/// Ordinal 0 is never an export.
fn procedure_address(module: usize, entry: &ImportEntry) -> Option<u64> {
    // `load_system_library` got this number from a handle with `as usize`, which exposes the handle's provenance,
    // so the pointer that is made here may be given to `GetProcAddress`.
    let module = with_exposed_provenance_mut::<c_void>(module);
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
    // SAFETY: `module` is a handle that `LoadLibraryExW` returned for a module that lies in the system folder. A
    // handle that fails that check is freed at once and never reaches here, so this one is never freed. `name` is a
    // string that lives until this call returns, or an ordinal below 0x10000. For an ordinal, `GetProcAddress`
    // reads the low word and never dereferences the pointer.
    let function = unsafe { GetProcAddress(module, name) };
    function.map(|address| address as usize as u64)
}

#[cfg(test)]
mod tests {
    use super::in_folder;

    #[test]
    fn a_file_is_in_a_folder_only_when_its_folder_is_that_folder_ignoring_ascii_case() {
        let system = "C:\\Windows\\System32";
        assert!(
            in_folder("C:\\Windows\\System32\\kernel32.dll", system),
            "the same folder"
        );
        assert!(
            in_folder("c:\\WINDOWS\\system32\\KERNEL32.DLL", system),
            "a different case"
        );
        assert!(
            !in_folder("D:\\Other\\kernel32.dll", system),
            "another folder"
        );
        assert!(
            !in_folder("C:\\Windows\\System32\\drivers\\x.sys", system),
            "a subfolder"
        );
        assert!(
            !in_folder("C:\\Windows\\System32x\\kernel32.dll", system),
            "a folder whose name begins with this one"
        );
        assert!(
            !in_folder("C:\\Windows\\System32\\", system),
            "a trailing backslash, which names no file"
        );
        assert!(!in_folder("kernel32.dll", system), "a path with no folder");
        assert!(
            !in_folder(
                "C:\\Windows\\System32\\kernel32.dll",
                "C:\\Windows\\System32\\"
            ),
            "a folder given with a trailing backslash"
        );
    }
}
