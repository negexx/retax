//! Resolves a program's imports to addresses and writes them into the program's import address tables.
//! A stand-in, which is retax's own function, answers the imports that name it. Any other import is passed
//! to a `system` resolver. `system_resolver` loads each library with `LoadLibraryExW` and answers from it with
//! `GetProcAddress`. `LOAD_LIBRARY_SEARCH_SYSTEM32` limits where Windows searches for a file, but it does not
//! stop Windows from returning a module of the same name that is already loaded from another folder. So a
//! loaded module is used only when its file lies in the system folder, and an address is answered only when the
//! module that holds it does too: a forwarded export's address lies in the module that it forwards to.

use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::mem::size_of;
use std::ops::Range;
use std::ptr::{
    null_mut, with_exposed_provenance, with_exposed_provenance_mut, without_provenance,
};
use std::sync::Arc;

use retax_pe::{ImportEntry, ImportLibrary, PeFile, parse};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32,
    LoadLibraryExW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

use crate::checks::{check_supported, is_forwarder};
use crate::error::{LoadError, combine};
use crate::missing::MissingName;
use crate::modules::{FindLibrary, Library, ModuleSet, find_modules};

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
/// only about a plain library name (see `is_plain_library_name`). Writing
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
    // No DLL is beside the program, so every import goes to a stand-in or to `system`, and every target is an address.
    let none = ModuleSet {
        modules: Vec::new(),
        libraries: HashMap::new(),
        problems: Vec::new(),
        discovery: Vec::new(),
    };
    resolve_module(pe, &none, &[], stand_ins, &mut system, None, "")?
        .into_iter()
        .map(|slot| match slot.target {
            Target::Address(address) => Some(Slot {
                rva: slot.rva,
                address,
            }),
            Target::Export { .. } | Target::Missing(_) => None,
        })
        .collect::<Option<Vec<Slot>>>()
        .ok_or_else(missing_module)
}

/// What an import is answered with, before any module has a base address: a fixed address, or an export of a module in
/// the set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A stand-in's or a Windows library's function, at this address.
    Address(u64),
    /// The export at `rva` of the module at index `module` of `ModuleSet::modules`, whose address is its base plus `rva`.
    Export { module: usize, rva: u32 },
    /// The stand-in of the import at this index of the list of missing functions that `resolve_module` was given.
    Missing(u32),
}

/// An import address to write, once the modules have bases: the RVA of its slot in the importing module's image, and
/// what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingSlot {
    pub(crate) rva: u32,
    pub(crate) target: Target,
}

/// Whether, and where, a module exports what an import asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportTarget {
    /// The export's code lies at this RVA.
    Found(u32),
    /// The export is a forwarder: its RVA lies inside the export directory, and it names a function of another library.
    Forwarded,
    /// The module has no such export.
    Absent,
}

/// The exports of one module, by name and by ordinal, so that each import is looked up once instead of scanning the table.
/// A name matches a name of an export exactly, and an ordinal matches the export's ordinal, which is the table's ordinal
/// base plus its index. Ordinal 0 is never an export. If two exports share a name or an ordinal, the first one counts.
pub(crate) struct ExportMap<'a> {
    by_name: HashMap<&'a str, ExportTarget>,
    by_ordinal: HashMap<u32, ExportTarget>,
}

impl<'a> ExportMap<'a> {
    /// The map of the exports of `pe`, which is empty if `pe` has no export directory.
    pub(crate) fn new(pe: &'a PeFile) -> Self {
        let mut by_name = HashMap::new();
        let mut by_ordinal = HashMap::new();
        for function in pe.exports.iter().flat_map(|table| &table.functions) {
            let target = if is_forwarder(pe, function.rva) {
                ExportTarget::Forwarded
            } else {
                ExportTarget::Found(function.rva)
            };
            by_ordinal.entry(function.ordinal).or_insert(target);
            for name in &function.names {
                by_name.entry(name.as_str()).or_insert(target);
            }
        }
        Self {
            by_name,
            by_ordinal,
        }
    }

    /// What the module gives for the import `entry`.
    pub(crate) fn target(&self, entry: &ImportEntry) -> ExportTarget {
        let found = match entry {
            ImportEntry::Name { name, .. } => self.by_name.get(name.as_str()),
            ImportEntry::Ordinal(0) => None,
            ImportEntry::Ordinal(ordinal) => self.by_ordinal.get(&u32::from(*ordinal)),
        };
        found.copied().unwrap_or(ExportTarget::Absent)
    }
}

/// The error for a target that names a module that the set does not have, which the code cannot make.
fn missing_module() -> LoadError {
    LoadError::Refused("an import resolved to a module that is not there".to_string())
}

/// How `resolve_module` answers one import.
enum Answer {
    /// The import has this target.
    Found(Target),
    /// Nothing answers the import. The text goes after its line: it is empty, or says why.
    Missing(&'static str),
    /// The import is from a broken library, whose own problem is already reported, so this adds nothing.
    Skipped,
}

/// Finds a target for each import of the module with the parse `pe`, and the slot that holds it. Entry `i` of a library
/// goes to the slot at `address_table_rva + 8 * i`. A library that is beside the program (`Beside` in `set`) answers
/// every import from it, and nothing else does: an import that it does not export, or that is a forwarder, is missing,
/// and goes to no stand-in and not to `system`. An import from a broken library is skipped without a line. Any other
/// import goes to a stand-in first, then to `system`, which is asked only about a plain library name.
///
/// # Errors
///
/// Returns `OutOfBounds("import slot")` at the first import whose address table is at RVA 0, or whose slot does not fit
/// in `SizeOfImage`. Returns `MissingImports`, with one line for each import that nothing answered in file order, if
/// any import is unanswered. A line is `{library} {name}` or `{library} ordinal {n}`, with ` (forwarded export)` after
/// it for a forwarder. The lines carry no module name: the caller adds it. Returns `Refused` if an import names a module
/// that `exports` does not have.
///
/// `exports` holds the `ExportMap` of each module of `set`, in the same order. `importer` is the escaped name of the
/// module with the parse `pe`, or empty for the program. With `missing` as `None`, an import that a stand-in and `system`
/// both leave unanswered is missing, as above. With `Some(list)`, it is not: it gets `Target::Missing`, with the index
/// that its `MissingName` has in `list`, which is pushed with its library, its symbol and `importer`. A beside
/// library's missing import is missing either way.
pub(crate) fn resolve_module(
    pe: &PeFile,
    set: &ModuleSet<'_>,
    exports: &[ExportMap<'_>],
    stand_ins: &[StandIn],
    system: &mut impl FnMut(&str, &ImportEntry) -> Option<u64>,
    mut missing: Option<&mut Vec<MissingName>>,
    importer: &str,
) -> Result<Vec<PendingSlot>, LoadError> {
    // The stand-ins of this module all name it, so they share one copy of its name.
    let importer: Arc<str> = Arc::from(importer);
    let mut slots = Vec::new();
    let mut unanswered = Vec::new();
    for library in &pe.imports {
        let plain = is_plain_library_name(&library.name);
        // A name that is not plain is not in `set.libraries`, and is answered by a stand-in only.
        let known = if plain {
            set.libraries
                .get(&library.name.to_ascii_lowercase())
                .copied()
        } else {
            None
        };
        // The library's name is escaped once, and the stand-ins of its imports share the copy.
        let library_name: Arc<str> = Arc::from(escape_control(&library.name));
        for (index, entry) in library.entries.iter().enumerate() {
            let rva = slot_rva(pe, library, index).ok_or(LoadError::OutOfBounds("import slot"))?;
            let answer = match known {
                Some(Library::Beside(module)) => {
                    let beside = exports.get(module).ok_or_else(missing_module)?;
                    match beside.target(entry) {
                        ExportTarget::Found(export) => Answer::Found(Target::Export {
                            module,
                            rva: export,
                        }),
                        ExportTarget::Forwarded => Answer::Missing(" (forwarded export)"),
                        ExportTarget::Absent => Answer::Missing(""),
                    }
                }
                Some(Library::Broken) => Answer::Skipped,
                Some(Library::Elsewhere) | None => {
                    let address = match stand_in_address(stand_ins, &library.name, entry) {
                        Some(address) => Some(address),
                        None if plain => system(&library.name, entry),
                        None => None,
                    };
                    match (address, missing.as_deref_mut()) {
                        (Some(address), _) => Answer::Found(Target::Address(address)),
                        (None, Some(stubs)) => {
                            let number = u32::try_from(stubs.len()).map_err(|_| {
                                LoadError::Refused(
                                    "internal: too many missing imports to number".to_string(),
                                )
                            })?;
                            stubs.push(MissingName {
                                importer: Arc::clone(&importer),
                                library: Arc::clone(&library_name),
                                symbol: symbol_text(entry),
                            });
                            Answer::Found(Target::Missing(number))
                        }
                        (None, None) => Answer::Missing(""),
                    }
                }
            };
            match answer {
                Answer::Found(target) => slots.push(PendingSlot { rva, target }),
                Answer::Missing(suffix) => {
                    unanswered.push(format!("{}{suffix}", missing_line(&library.name, entry)));
                }
                Answer::Skipped => {}
            }
        }
    }
    if unanswered.is_empty() {
        Ok(slots)
    } else {
        Err(LoadError::MissingImports(unanswered))
    }
}

/// Resolves the imports of every module of `set`, in start order. Gives each module's slots, in the same order, and one
/// problem for each module that has any: the module's own error, with the name of a DLL put in front of each line, and
/// with no name for the program. A module with a problem has no slots. The problems found while finding the modules are
/// in `set.problems`, not here. `missing` is passed to the `resolve_module` of each module, in start order.
pub(crate) fn resolve_set(
    set: &ModuleSet<'_>,
    stand_ins: &[StandIn],
    mut missing: Option<&mut Vec<MissingName>>,
    system: &mut impl FnMut(&str, &ImportEntry) -> Option<u64>,
) -> (Vec<Vec<PendingSlot>>, Vec<LoadError>) {
    let mut all = Vec::with_capacity(set.modules.len());
    let mut problems = Vec::new();
    // Built once for the whole set, so that an import is looked up in a map and does not scan the export table.
    let exports: Vec<ExportMap<'_>> = set
        .modules
        .iter()
        .map(|module| ExportMap::new(&module.pe))
        .collect();
    for module in &set.modules {
        match resolve_module(
            &module.pe,
            set,
            &exports,
            stand_ins,
            system,
            missing.as_deref_mut(),
            &module.name,
        ) {
            Ok(slots) => all.push(slots),
            Err(error) => {
                all.push(Vec::new());
                problems.push(if module.name.is_empty() {
                    error
                } else {
                    LoadError::InModule {
                        module: module.name.clone(),
                        error: Box::new(error),
                    }
                });
            }
        }
    }
    (all, problems)
}

/// Finds the DLLs that `program` imports beside it with `find`, checks them, puts them in start order and resolves the
/// imports of every module, as a load would, but maps nothing and runs nothing. A library that is beside the program
/// answers every import from that library, and nothing else does. `stand_ins` and `system` answer the other imports.
/// This is public so that tests can see how the modules answer one another's imports.
///
/// # Errors
///
/// Returns the refusal of `check_supported` for `program` before `find` is called. Then returns every other problem
/// together, as `combine` gives them: first the problems of finding the DLLs, as `module_names` gives them, then each
/// module's missing imports, in start order, with the module's name in front of each line. The program's own lines have
/// no name. A broken library's imports add no line.
pub fn resolve_libraries(
    program: &[u8],
    stand_ins: &[StandIn],
    find: &mut FindLibrary<'_>,
    mut system: impl FnMut(&str, &ImportEntry) -> Option<u64>,
) -> Result<(), LoadError> {
    let pe = parse(program).map_err(LoadError::Parse)?;
    check_supported(&pe)?;
    let mut set = find_modules(program, pe, find);
    let mut problems = std::mem::take(&mut set.problems);
    let (_slots, missing) = resolve_set(&set, stand_ins, None, &mut system);
    problems.extend(missing);
    combine(problems)
}

/// Finds the DLLs that `program` imports, as `resolve_libraries` does, and gives the message of the stand-in for each import
/// that nothing answers: an import of the program or of a DLL that is not beside it, which no stand-in and no `system`
/// library answers. The messages are in stub order: the modules in start order, and each module's imports in file order.
/// Nothing is mapped or run.
///
/// # Errors
///
/// Returns `Parse` if `program` is not a PE file that the parser accepts, and the refusal of `check_supported` for it, both
/// before `find` is called. Then returns the other problems, as `resolve_libraries` gives them, except the imports that get
/// a stand-in: the problems of finding the DLLs, and the imports of a DLL beside the program that nothing answers, which
/// stay refused.
pub fn missing_stand_ins(
    program: &[u8],
    stand_ins: &[StandIn],
    find: &mut FindLibrary<'_>,
    mut system: impl FnMut(&str, &ImportEntry) -> Option<u64>,
) -> Result<Vec<String>, LoadError> {
    let pe = parse(program).map_err(LoadError::Parse)?;
    check_supported(&pe)?;
    let mut set = find_modules(program, pe, find);
    let mut problems = std::mem::take(&mut set.problems);
    let mut stubs = Vec::new();
    let (_slots, missing) = resolve_set(&set, stand_ins, Some(&mut stubs), &mut system);
    problems.extend(missing);
    combine(problems)?;
    Ok(stubs.iter().map(MissingName::message).collect())
}

/// Writes each slot's address as a little-endian u64 at its RVA in `image`. Slots that share a byte are refused
/// before any is written, so one import's address cannot overwrite another's.
///
/// # Errors
///
/// Returns `Refused` if two slots share a byte, which is when they are equal or their 8 bytes overlap. Returns
/// `OutOfBounds("import slot")` if a slot's 8 bytes do not all lie inside `image`. The slots before the failing
/// one stay written.
pub fn write_slots(image: &mut [u8], slots: &[Slot]) -> Result<(), LoadError> {
    check_disjoint(slots)?;
    for slot in slots {
        let target = slot_bytes(image, slot.rva).ok_or(LoadError::OutOfBounds("import slot"))?;
        // `slot_bytes` returns exactly SLOT_LEN bytes, so `copy_from_slice` cannot panic.
        target.copy_from_slice(&slot.address.to_le_bytes());
    }
    Ok(())
}

/// Whether the `len` bytes at `rva` share a byte with one of `slots`. A range that does not fit in a `usize` is taken
/// to share one, so the caller refuses it.
pub(crate) fn shares_a_slot(slots: &[Slot], rva: u32, len: usize) -> bool {
    span(rva, len).is_none_or(|bytes| {
        slots.iter().any(|slot| {
            span(slot.rva, SLOT_LEN).is_none_or(|slot_bytes| {
                bytes.start < slot_bytes.end && slot_bytes.start < bytes.end
            })
        })
    })
}

/// Refuses two slots that share a byte. Once the slots are sorted by their RVAs, any two that share a byte are
/// neighbours, so each slot is compared only with the one before it. Slots that touch, such as RVAs 0x2000 and
/// 0x2008, share no byte.
///
/// # Errors
///
/// Returns `Refused` with "two imports share an import slot" if two slots share a byte. Returns `OutOfBounds` if a
/// slot's range does not fit in a `usize`.
fn check_disjoint(slots: &[Slot]) -> Result<(), LoadError> {
    let mut spans = slots
        .iter()
        .map(|slot| span(slot.rva, SLOT_LEN))
        .collect::<Option<Vec<Range<usize>>>>()
        .ok_or(LoadError::OutOfBounds("import slot"))?;
    spans.sort_unstable_by_key(|bytes| bytes.start);
    let shared = spans
        .windows(2)
        .any(|pair| matches!(pair, [first, second] if second.start < first.end));
    if shared {
        return Err(LoadError::Refused(
            "two imports share an import slot".to_string(),
        ));
    }
    Ok(())
}

/// A resolver for `resolve_imports` that asks Windows for the System32 copy of each library, and for each
/// import from it with `GetProcAddress`. Each library name is looked up once, ignoring ASCII case, and a
/// failed lookup is remembered too. A name that is not a plain library name is refused without a call to
/// Windows. A module that Windows returns from outside the system folder counts as not found. So does an
/// address that lies in a module outside the system folder, which a forwarded export can have. A loaded library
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
        let address = procedure_address(module?, entry)?;
        // A forwarded export answers with an address in the module that it forwards to, which may lie outside the
        // system folder. `module` is found only when `system` is known, so this `?` does not refuse a found address.
        let folder = system.as_deref()?;
        address_is_in_folder(address, folder).then_some(address)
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

/// The symbol of an import, as a missing line names it: its name, escaped, or `ordinal {n}`.
fn symbol_text(entry: &ImportEntry) -> String {
    match entry {
        ImportEntry::Name { name, .. } => escape_control(name),
        ImportEntry::Ordinal(ordinal) => format!("ordinal {ordinal}"),
    }
}

/// The line that names an import that nothing resolved: `"{library} {name}"`, or `"{library} ordinal {n}"`. The
/// names come from the file, so `escape_control` writes each character that could split or hide the line as an
/// escape, and no name can start a new line.
fn missing_line(library: &str, entry: &ImportEntry) -> String {
    format!("{} {}", escape_control(library), symbol_text(entry))
}

/// `text` with each character that `char::escape_debug` changes written as its escape, such as `\n`, `\0`, `\\`
/// or `\u{1b}`. The backslash is one of them, so a backslash and an n do not print like a newline. The line and
/// paragraph separators and the bidirectional controls, U+2028, U+2029, U+202A to U+202E and U+2066 to U+2069, are
/// written as `\u{..}`. Other characters are kept.
pub(crate) fn escape_control(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => {
                escaped.extend(c.escape_unicode());
            }
            _ => escaped.extend(c.escape_debug()),
        }
    }
    escaped
}

/// Whether `name` may be given to Windows, or to a library finder, as a library name. A path separator or a colon can
/// name a file anywhere, a NUL would end the name early, `.` and `..` name folders, and the empty name names nothing.
/// Windows drops a dot or a space at the end of a name, so such a name would open another file. A name over
/// `MAX_LIBRARY_NAME_UNITS` is longer than a file name may be.
pub(crate) fn is_plain_library_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.ends_with(['.', ' '])
        && !name.contains(['\\', '/', ':', '\0'])
        && name.encode_utf16().count() <= MAX_LIBRARY_NAME_UNITS
}

/// The bytes of `image` that a slot at `rva` occupies, or `None` if they do not all lie inside `image`.
fn slot_bytes(image: &mut [u8], rva: u32) -> Option<&mut [u8]> {
    image.get_mut(span(rva, SLOT_LEN)?)
}

/// The `len` bytes that start at `rva`, as a range, or `None` if the end does not fit in a `usize`.
fn span(rva: u32, len: usize) -> Option<Range<usize>> {
    let start = usize::try_from(rva).ok()?;
    let end = start.checked_add(len)?;
    Some(start..end)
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
        // SAFETY: `module` is a handle that `LoadLibraryExW` returned above and that nothing has freed, which is what
        // `FreeLibrary` requires. The handle is not used again.
        // The result is discarded. If `FreeLibrary` fails, the module stays loaded, and the answer is still None.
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

/// Whether the module that holds `address` lies in `folder`. `GetModuleHandleExW` names that module from an address
/// inside it, and with `UNCHANGED_REFCOUNT` it takes no reference, so there is no handle to free. An address that no
/// module holds lies in no folder.
fn address_is_in_folder(address: u64, folder: &str) -> bool {
    let Ok(address) = usize::try_from(address) else {
        return false;
    };
    let flags =
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let mut module: HMODULE = null_mut();
    // SAFETY: with `FROM_ADDRESS`, the name is an address, which Windows only compares with the ranges of the loaded
    // modules. `UNCHANGED_REFCOUNT` takes no reference, so `module` needs no `FreeLibrary`. `module` is a place for the
    // handle, and it is read only when the call succeeds.
    let found =
        unsafe { GetModuleHandleExW(flags, with_exposed_provenance(address), &raw mut module) };
    found != 0 && module_is_in_folder(module, folder)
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
    use super::{
        Slot, address_is_in_folder, escape_control, in_folder, is_plain_library_name,
        shares_a_slot, system_folder,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    #[test]
    fn a_library_name_is_plain_only_when_it_cannot_name_a_path_or_end_early() {
        let long = "a".repeat(255);
        let too_long = "a".repeat(256);
        // 255 units, of which one is a surrogate pair, is 256 units long.
        let pair_too_long = format!("{}\u{1F600}", "a".repeat(254));
        let pair_fits = format!("{}\u{1F600}", "a".repeat(253));
        for (name, plain) in [
            ("a.dll", true),
            ("A.DLL", true),
            ("foo", true),
            ("x.y.z", true),
            ("a.dll.", false),
            ("a.dll ", false),
            ("...", false),
            (long.as_str(), true),
            (pair_fits.as_str(), true),
            ("", false),
            (".", false),
            ("..", false),
            ("a\\b.dll", false),
            ("..\\x.dll", false),
            ("a/b.dll", false),
            ("c:x.dll", false),
            ("x\0.dll", false),
            (too_long.as_str(), false),
            (pair_too_long.as_str(), false),
        ] {
            assert_eq!(is_plain_library_name(name), plain, "the name {name:?}");
        }
    }

    #[test]
    fn an_address_is_in_the_system_folder_only_when_the_module_that_holds_it_is() {
        let system = system_folder().expect("Windows names the system folder");
        let kernel32: Vec<u16> = "kernel32.dll".encode_utf16().chain(Some(0)).collect();
        // SAFETY: `kernel32` is NUL-terminated and lives until the call returns. `GetModuleHandleW` loads nothing.
        let module = unsafe { GetModuleHandleW(kernel32.as_ptr()) };
        // SAFETY: `module` is the handle of kernel32.dll, which is loaded, and the name is NUL-terminated.
        let export = unsafe { GetProcAddress(module, c"GetCurrentProcessId".as_ptr().cast()) };
        let Some(export) = export else {
            panic!("kernel32.dll exports GetCurrentProcessId");
        };
        assert!(
            address_is_in_folder(export as usize as u64, &system),
            "an export of kernel32.dll lies in the system folder"
        );
        // The code of this test program lies in a module outside the system folder.
        let code = address_is_in_folder as fn(u64, &str) -> bool;
        assert!(
            !address_is_in_folder(code as usize as u64, &system),
            "the code of this program lies outside the system folder"
        );
        // A stack address lies in no module.
        let local = 0u8;
        assert!(
            !address_is_in_folder((&raw const local).addr() as u64, &system),
            "a stack address lies in no module"
        );
    }

    #[test]
    fn escape_control_writes_each_character_that_could_split_or_hide_a_line_as_an_escape() {
        for (text, escaped) in [
            ("a", "a"),
            ("\u{e9}", "\u{e9}"),
            ("\\", "\\\\"),
            ("\n", "\\n"),
            ("\u{1b}", "\\u{1b}"),
            ("\"", "\\\""),
            ("'", "\\'"),
            ("\u{301}", "\\u{301}"),
            ("\u{2028}", "\\u{2028}"),
            ("\u{2029}", "\\u{2029}"),
            ("\u{202A}", "\\u{202a}"),
            ("\u{202E}", "\\u{202e}"),
            ("\u{2066}", "\\u{2066}"),
            ("\u{2069}", "\\u{2069}"),
        ] {
            assert_eq!(escape_control(text), escaped, "the escape of {text:?}");
        }
    }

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

    #[test]
    fn a_range_shares_a_byte_with_a_slot_only_when_the_two_overlap() {
        // The slot covers RVAs 0x2000 to 0x2007. Four bytes from 0x1FFC end just before it, and four
        // from 0x2008 begin just after it.
        let slots = [Slot {
            rva: 0x2000,
            address: 0,
        }];
        for (rva, shares) in [
            (0x1FFC, false),
            (0x1FFD, true),
            (0x2000, true),
            (0x2004, true),
            (0x2007, true),
            (0x2008, false),
        ] {
            assert_eq!(
                shares_a_slot(&slots, rva, 4),
                shares,
                "four bytes at RVA {rva:#x}"
            );
        }
    }
}
