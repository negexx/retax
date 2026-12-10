//! Import resolution, run on the fixture from `common` with the imports that each test sets. The system
//! resolver is run against the real kernel32.dll, which every Windows process has, and against a copy of a
//! System32 DLL that is loaded from a temporary folder.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the helpers below are not test functions, so clippy.toml's test allowances do not cover them; a failed setup or a bad index in a helper is a test bug that should panic"
)]

mod common;

use std::ffi::{CString, OsStr};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process;
use std::ptr::{null_mut, with_exposed_provenance};

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, library, offsets};
use common::pe;
use common::program::put;
use retax_loader::{
    LoadError, Slot, StandIn, Symbol, missing_stand_ins, resolve_imports, resolve_libraries,
    system_resolver, write_slots,
};
use retax_pe::{ImportEntry, ImportLibrary, PeFile};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GetProcAddress, LoadLibraryExW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

/// `pe()` with one import library, `library`, whose address table is at `address_table_rva` and whose
/// imports are `entries`.
fn with_imports(library: &str, address_table_rva: u32, entries: Vec<ImportEntry>) -> PeFile {
    PeFile {
        imports: vec![ImportLibrary {
            name: library.to_string(),
            address_table_rva,
            entries,
        }],
        ..pe()
    }
}

/// An import by name, with a zero hint.
fn by_name(name: &str) -> ImportEntry {
    ImportEntry::Name {
        hint: 0,
        name: name.to_string(),
    }
}

/// A system resolver that resolves nothing.
fn no_system(_library: &str, _entry: &ImportEntry) -> Option<u64> {
    None
}

/// Whether `resolve_imports` asks the system resolver about an import from `library`.
fn is_asked(library: &str) -> bool {
    let mut asked = false;
    let pe = with_imports(library, 0x2000, vec![by_name("Answer")]);
    let _ = resolve_imports(&pe, &[], |_, _| {
        asked = true;
        None
    });
    asked
}

/// `text` as UTF-16 with a NUL at the end, as a Windows call takes it.
fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

/// The Windows system folder, from `GetSystemDirectoryW`, with no trailing backslash.
fn system_folder() -> String {
    let mut buffer = vec![0u16; 1024];
    let size = u32::try_from(buffer.len()).expect("the buffer size fits in 32 bits");
    // SAFETY: `buffer` holds `size` writable UTF-16 units, and the call writes no more than that.
    let written = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), size) };
    let written = usize::try_from(written).expect("a length fits in usize");
    assert!(
        written > 0 && written < buffer.len(),
        "GetSystemDirectoryW gave a path that fits"
    );
    String::from_utf16(&buffer[..written]).expect("the system folder is UTF-16")
}

/// The full path of `module`, from `GetModuleFileNameW`, or `None` if Windows does not give one.
fn file_of_module(module: HMODULE) -> Option<String> {
    let mut buffer = vec![0u16; 32_768];
    let size = u32::try_from(buffer.len()).ok()?;
    // SAFETY: `module` is a module handle, and `buffer` holds `size` writable UTF-16 units that live until the
    // call returns.
    let written = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), size) };
    let written = usize::try_from(written).ok()?;
    if written == 0 || written >= buffer.len() {
        return None;
    }
    String::from_utf16(&buffer[..written]).ok()
}

/// The full path of the module that holds `address`, found with `GetModuleHandleExW` and `FROM_ADDRESS`.
fn file_of_module_at(address: u64) -> Option<String> {
    let address = usize::try_from(address).ok()?;
    let flags =
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let mut module: HMODULE = null_mut();
    // SAFETY: with `FROM_ADDRESS`, the name is an address inside the wanted module, and Windows only compares it.
    // `UNCHANGED_REFCOUNT` leaves the reference count as it is, so there is no handle to free. `module` is a place
    // for the handle.
    let found =
        unsafe { GetModuleHandleExW(flags, with_exposed_provenance(address), &raw mut module) };
    if found == 0 {
        return None;
    }
    file_of_module(module)
}

/// Whether `file` names a file that lies directly in `system`, ignoring ASCII case.
fn in_system_folder(file: &str, system: &str) -> bool {
    file.rsplit_once('\\')
        .is_some_and(|(folder, name)| !name.is_empty() && folder.eq_ignore_ascii_case(system))
}

#[test]
fn a_stand_in_by_name_and_by_ordinal_fills_its_slots_without_asking_the_system() {
    let pe = with_imports(
        "standin.dll",
        0x2000,
        vec![by_name("Answer"), ImportEntry::Ordinal(7)],
    );
    let stand_ins = [
        StandIn {
            library: "standin.dll",
            symbol: Symbol::Name("Answer"),
            address: 0x1111,
        },
        StandIn {
            library: "standin.dll",
            symbol: Symbol::Ordinal(7),
            address: 0x2222,
        },
    ];
    // Both imports have stand-ins, so the system resolver must not be asked about either.
    let slots = resolve_imports(&pe, &stand_ins, |library, _| {
        panic!("the system resolver was asked about {library}")
    })
    .expect("both imports have stand-ins");
    assert_eq!(
        slots,
        vec![
            Slot {
                rva: 0x2000,
                address: 0x1111
            },
            Slot {
                rva: 0x2008,
                address: 0x2222
            },
        ]
    );
}

#[test]
fn library_names_match_without_regard_to_ascii_case_and_symbol_names_do_not() {
    let stand_ins = [StandIn {
        library: "a.dll",
        symbol: Symbol::Name("Answer"),
        address: 0x1111,
    }];

    let pe = with_imports("A.DLL", 0x2000, vec![by_name("Answer")]);
    assert_eq!(
        resolve_imports(&pe, &stand_ins, no_system),
        Ok(vec![Slot {
            rva: 0x2000,
            address: 0x1111
        }])
    );

    let pe = with_imports("a.dll", 0x2000, vec![by_name("answer")]);
    assert_eq!(
        resolve_imports(&pe, &stand_ins, no_system),
        Err(LoadError::MissingImports(vec!["a.dll answer".to_string()]))
    );
}

#[test]
fn every_missing_import_is_listed_in_file_order() {
    let pe = PeFile {
        imports: vec![
            ImportLibrary {
                name: "b.dll".to_string(),
                address_table_rva: 0x2000,
                entries: vec![by_name("X"), ImportEntry::Ordinal(3)],
            },
            ImportLibrary {
                name: "c.dll".to_string(),
                address_table_rva: 0x2010,
                entries: vec![by_name("Y")],
            },
        ],
        ..pe()
    };
    assert_eq!(
        resolve_imports(&pe, &[], no_system),
        Err(LoadError::MissingImports(vec![
            "b.dll X".to_string(),
            "b.dll ordinal 3".to_string(),
            "c.dll Y".to_string(),
        ]))
    );
}

#[test]
fn control_characters_in_a_missing_import_line_are_escaped() {
    // A newline would start a new line in the message, and an escape byte could start a terminal sequence.
    let pe = with_imports("a\nb.dll", 0x2000, vec![by_name("Line\nBreak\u{1b}[0m")]);
    assert_eq!(
        resolve_imports(&pe, &[], no_system),
        Err(LoadError::MissingImports(vec![
            "a\\nb.dll Line\\nBreak\\u{1b}[0m".to_string()
        ]))
    );
    let pe = with_imports("c\u{7f}.dll", 0x2000, vec![ImportEntry::Ordinal(4)]);
    assert_eq!(
        resolve_imports(&pe, &[], no_system),
        Err(LoadError::MissingImports(vec![
            "c\\u{7f}.dll ordinal 4".to_string()
        ]))
    );
}

#[test]
fn a_line_separator_and_a_bidirectional_control_in_a_missing_import_line_are_escaped() {
    // U+2028 and U+202E are not control characters, but they would split the line or reorder its text.
    let pe = with_imports("a\u{2028}b.dll", 0x2000, vec![by_name("X\u{202E}Y")]);
    assert_eq!(
        resolve_imports(&pe, &[], no_system),
        Err(LoadError::MissingImports(vec![
            "a\\u{2028}b.dll X\\u{202e}Y".to_string()
        ]))
    );
}

#[test]
fn a_backslash_in_a_missing_import_line_is_escaped_so_that_it_differs_from_a_newline() {
    // The name written with a backslash and an n must not print like a name with a newline in its place.
    let backslash = with_imports("a\\nb.dll", 0x2000, vec![by_name("X")]);
    assert_eq!(
        resolve_imports(&backslash, &[], no_system),
        Err(LoadError::MissingImports(vec!["a\\\\nb.dll X".to_string()]))
    );
    let newline = with_imports("a\nb.dll", 0x2000, vec![by_name("X")]);
    assert_eq!(
        resolve_imports(&newline, &[], no_system),
        Err(LoadError::MissingImports(vec!["a\\nb.dll X".to_string()]))
    );
}

#[test]
fn a_slot_past_the_end_of_the_image_is_refused_at_once() {
    // Two 8-byte slots from 0x2FF8 end at 0x3008, past SizeOfImage 0x3000. The first import is missing,
    // but the refusal for the slot comes first and is the only error returned.
    let pe = with_imports("b.dll", 0x2FF8, vec![by_name("Missing"), by_name("Also")]);
    assert_eq!(
        resolve_imports(&pe, &[], no_system),
        Err(LoadError::OutOfBounds("import slot"))
    );
}

#[test]
fn an_address_table_whose_slot_would_wrap_past_32_bits_is_refused() {
    // The slot would end at 0x1_0000_0000. Wrapped to 32 bits, that end is 0, which is below SizeOfImage, so the
    // slot would be accepted.
    let pe = with_imports("b.dll", 0xFFFF_FFF8, vec![by_name("Answer")]);
    assert_eq!(
        resolve_imports(&pe, &[], no_system),
        Err(LoadError::OutOfBounds("import slot"))
    );
}

#[test]
fn an_address_table_at_rva_zero_is_refused() {
    let stand_ins = [StandIn {
        library: "standin.dll",
        symbol: Symbol::Name("Answer"),
        address: 0x1111,
    }];
    let pe = with_imports("standin.dll", 0, vec![by_name("Answer")]);
    assert_eq!(
        resolve_imports(&pe, &stand_ins, no_system),
        Err(LoadError::OutOfBounds("import slot"))
    );
}

#[test]
fn a_library_name_that_is_not_plain_is_missing_and_the_system_is_never_asked() {
    // Each name would reach a file outside System32, or would end early at a NUL, or is too long for Windows.
    let too_long = "a".repeat(256);
    let too_long_line = format!("{too_long} Answer");
    for (name, line) in [
        ("..\\x.dll", "..\\\\x.dll Answer"),
        ("C:x.dll", "C:x.dll Answer"),
        ("..//x.dll", "..//x.dll Answer"),
        // The NUL is a control character, so the line shows it escaped.
        ("x.dll\0", "x.dll\\0 Answer"),
        (too_long.as_str(), too_long_line.as_str()),
    ] {
        let pe = with_imports(name, 0x2000, vec![by_name("Answer")]);
        let result = resolve_imports(&pe, &[], |library, _| {
            panic!("the system resolver was asked about {library:?}")
        });
        assert_eq!(
            result,
            Err(LoadError::MissingImports(vec![line.to_string()])),
            "library {name:?}"
        );
    }
}

#[test]
fn only_library_names_of_up_to_255_utf16_units_are_asked() {
    assert!(is_asked(&"a".repeat(255)));
    assert!(!is_asked(&"a".repeat(256)));
    // A character outside the Basic Multilingual Plane takes two UTF-16 units, so 128 of them are 256 units.
    assert!(!is_asked(&"\u{1D538}".repeat(128)));
}

#[test]
fn a_system_answer_fills_the_slot_and_the_resolver_gets_the_library_and_the_entry() {
    let pe = with_imports("other.dll", 0x2000, vec![by_name("Thing")]);
    let mut asked = Vec::new();
    let slots = resolve_imports(&pe, &[], |library, entry| {
        asked.push((library.to_string(), entry.clone()));
        Some(0x3333)
    })
    .expect("the system resolver answers");
    assert_eq!(
        slots,
        vec![Slot {
            rva: 0x2000,
            address: 0x3333
        }]
    );
    assert_eq!(asked, vec![("other.dll".to_string(), by_name("Thing"))]);
}

#[test]
fn write_slots_stores_each_address_little_endian_and_refuses_a_slot_that_does_not_fit() {
    let mut image = vec![0u8; 16];
    write_slots(
        &mut image,
        &[Slot {
            rva: 8,
            address: 0x1122_3344_5566_7788,
        }],
    )
    .expect("a slot that ends at the end of the image fits");
    assert_eq!(&image[..8], &[0u8; 8]);
    assert_eq!(&image[8..], &0x1122_3344_5566_7788u64.to_le_bytes());

    assert_eq!(
        write_slots(&mut image, &[Slot { rva: 9, address: 1 }]),
        Err(LoadError::OutOfBounds("import slot"))
    );
    assert_eq!(
        write_slots(
            &mut image,
            &[Slot {
                rva: u32::MAX,
                address: 1
            }]
        ),
        Err(LoadError::OutOfBounds("import slot"))
    );
}

#[test]
fn write_slots_refuses_slots_that_share_a_byte_and_writes_none_of_them() {
    // Equal slots, and slots whose 8 bytes overlap by part of one, share a byte. Each list is refused before the
    // first slot is written, whichever slot comes first in the list.
    let cases = [
        vec![
            Slot {
                rva: 8,
                address: 0x11,
            },
            Slot {
                rva: 8,
                address: 0x22,
            },
        ],
        vec![
            Slot {
                rva: 8,
                address: 0x11,
            },
            Slot {
                rva: 12,
                address: 0x22,
            },
        ],
        vec![
            Slot {
                rva: 12,
                address: 0x22,
            },
            Slot {
                rva: 8,
                address: 0x11,
            },
        ],
    ];
    for slots in cases {
        let mut image = vec![0u8; 32];
        assert_eq!(
            write_slots(&mut image, &slots),
            Err(LoadError::Refused(
                "two imports share an import slot".to_string()
            )),
            "slots at RVAs {:?}",
            slots.iter().map(|slot| slot.rva).collect::<Vec<_>>()
        );
        assert!(image.iter().all(|&byte| byte == 0), "no slot is written");
    }
}

#[test]
fn write_slots_accepts_slots_that_touch_without_sharing_a_byte() {
    // The slot at 16 begins where the slot at 8 ends. The list is out of order, which the check does not mind.
    let mut image = vec![0u8; 32];
    write_slots(
        &mut image,
        &[
            Slot {
                rva: 16,
                address: 0x22,
            },
            Slot {
                rva: 8,
                address: 0x11,
            },
        ],
    )
    .expect("adjacent slots do not share a byte");
    assert_eq!(&image[8..16], &0x11u64.to_le_bytes());
    assert_eq!(&image[16..24], &0x22u64.to_le_bytes());
}

#[test]
fn two_import_descriptors_that_share_an_address_table_are_refused_when_written() {
    // Both libraries name the address table at 0x2000, so their first imports have the same slot.
    let pe = PeFile {
        imports: vec![
            ImportLibrary {
                name: "a.dll".to_string(),
                address_table_rva: 0x2000,
                entries: vec![by_name("X")],
            },
            ImportLibrary {
                name: "b.dll".to_string(),
                address_table_rva: 0x2000,
                entries: vec![by_name("Y")],
            },
        ],
        ..pe()
    };
    let stand_ins = [
        StandIn {
            library: "a.dll",
            symbol: Symbol::Name("X"),
            address: 0x1111,
        },
        StandIn {
            library: "b.dll",
            symbol: Symbol::Name("Y"),
            address: 0x2222,
        },
    ];
    let slots = resolve_imports(&pe, &stand_ins, no_system).expect("both imports have stand-ins");
    let mut image = vec![0u8; 0x3000];
    assert_eq!(
        write_slots(&mut image, &slots),
        Err(LoadError::Refused(
            "two imports share an import slot".to_string()
        ))
    );
    assert!(image.iter().all(|&byte| byte == 0), "no slot is written");
}

#[test]
fn the_system_resolver_finds_a_kernel32_export_and_refuses_the_rest() {
    let mut resolve = system_resolver();
    let get_current_process_id = by_name("GetCurrentProcessId");
    assert!(resolve("kernel32.dll", &get_current_process_id).is_some());
    // The same name in other case gives the same answer.
    assert!(resolve("KERNEL32.DLL", &get_current_process_id).is_some());
    assert_eq!(resolve("KERNEL32.DLL", &ImportEntry::Ordinal(0)), None);
    assert_eq!(resolve("kernel32.dll", &by_name("RetaxNoSuchExport")), None);
    assert_eq!(
        resolve("retax_no_such_library.dll", &get_current_process_id),
        None
    );
}

#[test]
fn the_system_resolver_finds_a_kernel32_export_by_ordinal_and_refuses_ordinal_ffff() {
    let system = system_folder();
    let bytes = fs::read(Path::new(&system).join("kernel32.dll")).expect("kernel32.dll is read");
    let image = retax_pe::parse(&bytes).expect("kernel32.dll parses");
    let exports = image.exports.as_ref().expect("kernel32.dll has exports");
    // An export whose RVA lies inside the export directory is a forwarder, a name for a function in another DLL.
    let directory = &image.data_directories[0];
    let directory_end = directory.rva.saturating_add(directory.size);
    let export = exports
        .functions
        .iter()
        .find(|export| {
            !(directory.rva..directory_end).contains(&export.rva)
                && u16::try_from(export.ordinal).is_ok()
        })
        .expect("kernel32.dll has an export that is not a forwarder");
    let ordinal = u16::try_from(export.ordinal).expect("the search kept only ordinals that fit");

    // Every Windows process has kernel32.dll loaded, so the resolver gets this same module. The export's address is
    // the module's base address plus the export's RVA.
    let wanted = wide("kernel32.dll");
    // SAFETY: `wanted` is NUL-terminated and lives until the call returns. `GetModuleHandleW` only looks up a module
    // that is already loaded, and loads none.
    let base = unsafe { GetModuleHandleW(wanted.as_ptr()) }.addr();
    let rva = usize::try_from(export.rva).expect("a 32-bit RVA fits in usize");
    let expected = base.checked_add(rva).expect("the address is in range");

    let mut resolve = system_resolver();
    assert_eq!(
        resolve("kernel32.dll", &ImportEntry::Ordinal(ordinal)),
        Some(u64::try_from(expected).expect("an address fits in 64 bits")),
        "ordinal {ordinal} of kernel32.dll"
    );
    assert_eq!(resolve("kernel32.dll", &ImportEntry::Ordinal(0xFFFF)), None);
}

#[test]
fn a_forwarded_export_is_answered_from_its_target_in_the_system_folder() {
    // An export whose RVA lies inside the export directory is a forwarder: the RVA gives text such as "NTDLL.name",
    // which Windows resolves to an export of another module. kernel32.dll forwards some of its names.
    let system = system_folder();
    let bytes = fs::read(Path::new(&system).join("kernel32.dll")).expect("kernel32.dll is read");
    let image = retax_pe::parse(&bytes).expect("kernel32.dll parses");
    let exports = image.exports.as_ref().expect("kernel32.dll has exports");
    let directory = &image.data_directories[0];
    let directory_end = directory.rva.saturating_add(directory.size);
    let forwarder = exports
        .functions
        .iter()
        .find(|export| {
            (directory.rva..directory_end).contains(&export.rva) && !export.names.is_empty()
        })
        .expect("kernel32.dll has a forwarder with a name");
    let name = &forwarder.names[0];

    let mut resolve = system_resolver();
    let address =
        resolve("kernel32.dll", &by_name(name)).expect("the forwarded export is answered");
    let owner = file_of_module_at(address).expect("the module that holds the address has a file");
    assert!(
        in_system_folder(&owner, &system),
        "{name} is answered from {owner}, which is not in {system}"
    );
}

#[test]
fn the_system_resolver_never_passes_a_path_or_a_nul_to_windows() {
    // Each name would load kernel32.dll if Windows were given it as written, so a None is the refusal. There is no
    // colon case here: a drive-relative name such as "C:kernel32.dll" depends on the current folder, so it would not
    // show the colon rule. `a_library_name_that_is_not_plain_is_missing_and_the_system_is_never_asked` covers colons,
    // because the resolver must never be asked about them.
    let mut resolve = system_resolver();
    let get_current_process_id = by_name("GetCurrentProcessId");
    for name in [
        "C:\\Windows\\System32\\kernel32.dll",
        "\\\\?\\C:\\Windows\\System32\\kernel32.dll",
        "kernel32.dll\0.exe",
    ] {
        assert_eq!(
            resolve(name, &get_current_process_id),
            None,
            "{name:?} is refused"
        );
    }
}

/// System32 DLLs that are small, are not `KnownDLLs`, and have an export that is a real function rather than a
/// forwarder. Windows returns a module that is already loaded under its file name, so a copy of one of these,
/// loaded from a temporary folder, is what the resolver would be handed for that name.
const GUARD_CANDIDATES: [(&str, &str); 2] = [
    ("version.dll", "GetFileVersionInfoSizeW"),
    ("msimg32.dll", "AlphaBlend"),
];

/// Frees a copy of a DLL that a test loaded, and removes the folder that holds the copy, when the test ends. Both
/// happen even if an assertion fails. Neither step panics: a failure to remove the folder is ignored, because the
/// test does not check it.
struct LoadedCopy {
    /// The handle that `LoadLibraryExW` returned for the copy, or null if the copy did not load.
    module: HMODULE,
    folder: PathBuf,
}

impl Drop for LoadedCopy {
    fn drop(&mut self) {
        if !self.module.is_null() {
            // SAFETY: `module` is the handle that `LoadLibraryExW` returned for this copy, and nothing else frees it.
            // The result is ignored, because a failure leaves the copy loaded and the test has no way to act on it.
            unsafe { FreeLibrary(self.module) };
        }
        // Windows does not remove a file that a loaded module holds, so the copy is freed before its folder goes.
        let _ = fs::remove_dir_all(&self.folder);
    }
}

#[test]
fn a_module_of_the_same_name_from_another_folder_is_not_answered_from() {
    let system = system_folder();
    let Some(&(name, export)) = GUARD_CANDIDATES.iter().find(|(name, _)| {
        let wanted = wide(name);
        // SAFETY: `wanted` is NUL-terminated and lives until the call returns. `GetModuleHandleW` only looks up a
        // module that is already loaded, and loads none.
        let loaded = unsafe { GetModuleHandleW(wanted.as_ptr()) };
        loaded.is_null() && Path::new(&system).join(name).is_file()
    }) else {
        panic!(
            "no guard candidate is in {system} and unloaded in this process: {GUARD_CANDIDATES:?}"
        );
    };

    let folder = std::env::temp_dir().join(format!("retax-loader-guard-{}", process::id()));
    // A folder that an earlier run with the same process id left behind is removed first.
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the test folder is created");
    // The guard is made before the copy, so the folder is removed even if copying or loading fails.
    let mut loaded = LoadedCopy {
        module: null_mut(),
        folder: folder.clone(),
    };
    let copy = folder.join(name);
    fs::copy(Path::new(&system).join(name), &copy).expect("the System32 DLL is copied");

    let wanted = wide(&copy);
    // SAFETY: `wanted` is a NUL-terminated path that lives until the call returns. `hFile` is reserved and must be
    // null, and no flags are given, so Windows loads the copy from this full path.
    let module = unsafe { LoadLibraryExW(wanted.as_ptr(), null_mut(), 0) };
    assert!(!module.is_null(), "the copy loads from {}", copy.display());
    loaded.module = module;
    let loaded_from = file_of_module(module).unwrap_or_default();
    assert!(
        loaded_from.rsplit_once('\\').is_some_and(|(dir, file)| {
            file.eq_ignore_ascii_case(name) && !dir.eq_ignore_ascii_case(&system)
        }),
        "LoadLibraryExW did not load the copy from the temporary folder; it gave {loaded_from:?}"
    );

    // GetProcAddress answers from the copy itself, so the export is a real function and not a forwarder.
    let export_name = CString::new(export).expect("an export name has no NUL");
    // SAFETY: `module` is the handle that `LoadLibraryExW` returned above, and it is still loaded. `export_name` is
    // NUL-terminated and lives until the call returns.
    let function = unsafe { GetProcAddress(module, export_name.as_ptr().cast()) };
    let Some(function) = function else {
        panic!("the copy does not export {export}");
    };
    let address = function as usize;
    // The copy's image is SizeOfImage bytes long, from the base address, which is the module handle.
    let bytes = fs::read(&copy).expect("the copy is read");
    let image = retax_pe::parse(&bytes).expect("the copy parses");
    let size = usize::try_from(image.size_of_image).expect("a 32-bit size fits in usize");
    let base = module.addr();
    let end = base
        .checked_add(size)
        .expect("the copy's image ends in range");
    assert!(
        (base..end).contains(&address),
        "{export} of the copy answers at {address:#x}, outside the copy's image at {base:#x}..{end:#x}"
    );

    let mut resolve = system_resolver();
    let answer = resolve(name, &by_name(export));

    let answered_from_system = match answer {
        None => true,
        Some(address) => {
            file_of_module_at(address).is_some_and(|file| in_system_folder(&file, &system))
        }
    };
    assert!(
        answered_from_system,
        "the resolver answered {export} from a module outside {system}"
    );
}

/// An export by name and ordinal that returns 1.
fn returns(name: Option<&str>, ordinal: u16) -> ExportSpec {
    ExportSpec::Returns {
        name: name.map(str::to_string),
        ordinal,
        value: 1,
    }
}

/// The imports of a built module: libraries, each with its imports by name (`Ok`) or by ordinal (`Err`).
fn imports_of(imports: &[(&str, &[Result<&str, u16>])]) -> Vec<(String, Vec<ImportSpec>)> {
    imports
        .iter()
        .map(|(library, entries)| {
            let entries = entries
                .iter()
                .map(|entry| match entry {
                    Ok(name) => ImportSpec::Name((*name).to_string()),
                    Err(ordinal) => ImportSpec::Ordinal(*ordinal),
                })
                .collect();
            ((*library).to_string(), entries)
        })
        .collect()
}

fn spec_of(exports: Vec<ExportSpec>, imports: &[(&str, &[Result<&str, u16>])]) -> LibrarySpec {
    LibrarySpec {
        exports,
        imports: imports_of(imports),
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    }
}

/// The bytes of a DLL with these exports and imports.
fn dll(exports: Vec<ExportSpec>, imports: &[(&str, &[Result<&str, u16>])]) -> Vec<u8> {
    library(&spec_of(exports, imports))
}

/// The bytes of a program with these imports: the same file with the DLL flag cleared.
fn program(imports: &[(&str, &[Result<&str, u16>])]) -> Vec<u8> {
    let spec = spec_of(vec![returns(Some("F"), 1)], imports);
    let mut bytes = library(&spec);
    put(
        &mut bytes,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    bytes
}

/// The result of `resolve_libraries` over a folder of `files`, by name, ignoring case. `answers` is what the system
/// resolver gives, by `library` and `symbol`, and the second value is the imports that it was asked about, as
/// `library symbol` text.
fn resolve(
    program: &[u8],
    stand_ins: &[StandIn],
    files: &[(&str, Vec<u8>)],
    answers: &[(&str, &str)],
) -> (Result<(), LoadError>, Vec<String>) {
    let mut asked = Vec::new();
    let result = resolve_libraries(
        program,
        stand_ins,
        &mut |name| {
            Ok(files
                .iter()
                .find(|(file, _)| file.eq_ignore_ascii_case(name))
                .map(|(_, bytes)| bytes.clone()))
        },
        |library, entry| {
            let symbol = match entry {
                ImportEntry::Name { name, .. } => name.clone(),
                ImportEntry::Ordinal(ordinal) => format!("ordinal {ordinal}"),
            };
            asked.push(format!("{library} {symbol}"));
            answers
                .iter()
                .any(|(l, s)| l.eq_ignore_ascii_case(library) && *s == symbol)
                .then_some(0x7000)
        },
    );
    (result, asked)
}

/// A stand-in for `library` and `name`, and one for `library` and `ordinal`.
fn stand_ins(library: &'static str, name: &'static str, ordinal: u16) -> Vec<StandIn> {
    vec![
        StandIn {
            library,
            symbol: Symbol::Name(name),
            address: 0x1000,
        },
        StandIn {
            library,
            symbol: Symbol::Ordinal(ordinal),
            address: 0x2000,
        },
    ]
}

#[test]
fn a_dll_beside_the_program_answers_its_imports_before_a_stand_in_and_the_system() {
    let k = dll(vec![returns(Some("Answer"), 1), returns(None, 2)], &[]);
    // The program writes the library name in another case, and the stand-in and the system have answers too.
    let p = program(&[("K.dll", &[Ok("Answer"), Err(2)])]);
    let (result, asked) = resolve(
        &p,
        &stand_ins("k.dll", "Answer", 2),
        &[("k.dll", k)],
        &[("k.dll", "Answer"), ("k.dll", "ordinal 2")],
    );
    assert_eq!(result, Ok(()));
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn a_name_or_ordinal_that_a_dll_beside_the_program_lacks_is_missing_and_nothing_else_answers_it() {
    let k = dll(vec![returns(Some("Here"), 1)], &[]);
    let p = program(&[("k.dll", &[Ok("Here"), Ok("Gone"), Err(9)])]);
    let (result, asked) = resolve(
        &p,
        &stand_ins("k.dll", "Gone", 9),
        &[("k.dll", k)],
        &[("k.dll", "Gone"), ("k.dll", "ordinal 9")],
    );
    assert_eq!(
        result,
        Err(LoadError::MissingImports(vec![
            "k.dll Gone".to_string(),
            "k.dll ordinal 9".to_string(),
        ]))
    );
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn a_forwarded_export_is_a_missing_import_with_a_suffix() {
    let forwarder = ExportSpec::Forwarder {
        name: "Fwd".to_string(),
        ordinal: 1,
        target: "other.Func".to_string(),
    };
    let k = dll(vec![forwarder, returns(Some("Real"), 2)], &[]);
    let p = program(&[("k.dll", &[Ok("Fwd"), Err(1), Ok("Real")])]);
    let (result, asked) = resolve(
        &p,
        &stand_ins("k.dll", "Fwd", 1),
        &[("k.dll", k)],
        &[("k.dll", "Fwd"), ("k.dll", "ordinal 1")],
    );
    assert_eq!(
        result,
        Err(LoadError::MissingImports(vec![
            "k.dll Fwd (forwarded export)".to_string(),
            "k.dll ordinal 1 (forwarded export)".to_string(),
        ]))
    );
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn an_import_from_a_broken_library_adds_no_line() {
    // The file is a program, not a DLL, so it is refused. There is no stand-in and the system answers nothing, so an
    // import that fell through to either would show as a missing line, and the system would be asked.
    let broken = program(&[]);
    let p = program(&[("bad.dll", &[Ok("F"), Err(3)])]);
    let (result, asked) = resolve(&p, &[], &[("bad.dll", broken)], &[]);
    assert_eq!(
        result,
        Err(LoadError::InModule {
            module: "bad.dll".to_string(),
            error: Box::new(LoadError::Refused("the file is not a DLL".to_string())),
        })
    );
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn an_import_of_a_dll_from_a_broken_library_adds_no_line_either() {
    let broken = program(&[]);
    let a = dll(
        vec![returns(Some("A"), 1)],
        &[("bad.dll", &[Ok("F")]), ("z.dll", &[Ok("Z")])],
    );
    let p = program(&[("a.dll", &[Ok("A")])]);
    let (result, _) = resolve(&p, &[], &[("a.dll", a), ("bad.dll", broken)], &[]);
    assert_eq!(
        result,
        Err(LoadError::Several(vec![
            LoadError::InModule {
                module: "bad.dll".to_string(),
                error: Box::new(LoadError::Refused("the file is not a DLL".to_string())),
            },
            LoadError::InModule {
                module: "a.dll".to_string(),
                error: Box::new(LoadError::MissingImports(vec!["z.dll Z".to_string()])),
            },
        ]))
    );
}

#[test]
fn every_missing_import_of_every_module_is_listed_in_one_error_with_its_module() {
    let k = dll(vec![returns(Some("K"), 1)], &[]);
    let a = dll(
        vec![returns(Some("F"), 1)],
        &[("k.dll", &[Ok("Gone2")]), ("z.dll", &[Ok("Zed"), Err(4)])],
    );
    let p = program(&[("a.dll", &[Ok("F")]), ("k.dll", &[Ok("Gone")])]);
    let (result, _) = resolve(&p, &[], &[("a.dll", a), ("k.dll", k)], &[]);
    let Err(error) = result else {
        panic!("the imports are missing");
    };
    assert_eq!(
        error.to_string(),
        "a.dll: missing import k.dll Gone2\n\
         a.dll: missing import z.dll Zed\n\
         a.dll: missing import z.dll ordinal 4\n\
         missing import k.dll Gone"
    );
}

#[test]
fn the_program_can_import_by_ordinal_from_a_dll_beside_it() {
    let k = dll(vec![returns(None, 2)], &[]);
    let p = program(&[("k.dll", &[Err(2)])]);
    let (result, asked) = resolve(&p, &[], &[("k.dll", k)], &[]);
    assert_eq!(result, Ok(()));
    assert_eq!(asked, Vec::<String>::new());
}

#[test]
fn a_dll_import_from_a_library_that_is_not_beside_the_program_reaches_the_system() {
    let a = dll(
        vec![returns(Some("F"), 1)],
        &[("sys.dll", &[Ok("Q"), Err(5)])],
    );
    let p = program(&[("a.dll", &[Ok("F")])]);
    let (result, asked) = resolve(
        &p,
        &[],
        &[("a.dll", a)],
        &[("sys.dll", "Q"), ("sys.dll", "ordinal 5")],
    );
    assert_eq!(result, Ok(()));
    assert_eq!(asked, ["sys.dll Q", "sys.dll ordinal 5"]);
}

#[test]
fn a_stand_in_answers_a_dll_import_of_a_library_that_is_not_beside_the_program() {
    let a = dll(
        vec![returns(Some("F"), 1)],
        &[("winmm.dll", &[Ok("timeGetTime"), Err(7)])],
    );
    let p = program(&[("a.dll", &[Ok("F")])]);
    let (result, asked) = resolve(
        &p,
        &stand_ins("winmm.dll", "timeGetTime", 7),
        &[("a.dll", a)],
        &[],
    );
    assert_eq!(result, Ok(()));
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn a_stand_in_for_virtual_free_answers_the_program_and_the_system_is_never_asked() {
    // VirtualFree is exported by kernel32.dll, and the API set that a program may import it from has it too. A stand-in
    // answers under each of the two names, so neither is asked of the system.
    for library in ["kernel32.dll", "api-ms-win-core-memory-l1-1-0.dll"] {
        let pe = with_imports(library, 0x2000, vec![by_name("VirtualFree")]);
        let stand_ins = [StandIn {
            library,
            symbol: Symbol::Name("VirtualFree"),
            address: 0x1111,
        }];
        let slots = resolve_imports(&pe, &stand_ins, |asked, _| {
            panic!("the system was asked about {asked}")
        });
        assert_eq!(
            slots,
            Ok(vec![Slot {
                rva: 0x2000,
                address: 0x1111
            }]),
            "{library}"
        );
    }
}

#[test]
fn a_dll_beside_the_program_gets_a_stand_in_for_virtual_free_under_both_library_names() {
    let k = dll(
        vec![returns(Some("F"), 1)],
        &[
            ("kernel32.dll", &[Ok("VirtualFree")]),
            ("api-ms-win-core-memory-l1-1-0.dll", &[Ok("VirtualFree")]),
        ],
    );
    let p = program(&[("k.dll", &[Ok("F")])]);
    let stand_ins = [
        StandIn {
            library: "kernel32.dll",
            symbol: Symbol::Name("VirtualFree"),
            address: 0x1000,
        },
        StandIn {
            library: "api-ms-win-core-memory-l1-1-0.dll",
            symbol: Symbol::Name("VirtualFree"),
            address: 0x2000,
        },
    ];
    let (result, asked) = resolve(&p, &stand_ins, &[("k.dll", k)], &[]);
    assert_eq!(result, Ok(()));
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn an_export_name_is_matched_exactly_including_its_case() {
    let k = dll(vec![returns(Some("Answer"), 1)], &[]);
    let p = program(&[("k.dll", &[Ok("answer"), Ok("Answer")])]);
    let (result, asked) = resolve(&p, &[], &[("k.dll", k)], &[]);
    assert_eq!(
        result,
        Err(LoadError::MissingImports(vec!["k.dll answer".to_string()]))
    );
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn an_ordinal_that_a_dll_does_not_export_is_missing_even_between_two_that_it_does() {
    // Ordinals 1 and 3 are exported, and 2 is a hole in the function table, which holds RVA 0.
    let k = dll(vec![returns(Some("A"), 1), returns(None, 3)], &[]);
    let p = program(&[("k.dll", &[Err(1), Err(2), Err(3), Err(0), Err(4)])]);
    let (result, asked) = resolve(&p, &[], &[("k.dll", k)], &[]);
    assert_eq!(
        result,
        Err(LoadError::MissingImports(vec![
            "k.dll ordinal 2".to_string(),
            "k.dll ordinal 0".to_string(),
            "k.dll ordinal 4".to_string(),
        ]))
    );
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn the_same_dll_imported_twice_from_the_program_is_found_both_times() {
    let k = dll(vec![returns(Some("A"), 1), returns(Some("B"), 2)], &[]);
    let p = program(&[("k.dll", &[Ok("A")]), ("K.DLL", &[Ok("B"), Err(1)])]);
    let (result, asked) = resolve(&p, &[], &[("k.dll", k)], &[]);
    assert_eq!(result, Ok(()));
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn a_dll_with_many_exports_answers_every_import_by_name_and_by_ordinal() {
    // Every third export has no name, a hole of one ordinal follows each group of three, and the program asks for each
    // export by name or ordinal, so a wrong map would show as a missing line.
    let mut exports = Vec::new();
    let mut names = Vec::new();
    let mut ordinals = Vec::new();
    for index in 0..2000u16 {
        let ordinal = 1 + index + index / 3;
        if index % 3 == 2 {
            exports.push(returns(None, ordinal));
            ordinals.push(ordinal);
        } else {
            let name = format!("Export{index}");
            exports.push(returns(Some(&name), ordinal));
            names.push(name);
        }
    }
    let k = dll(exports, &[]);
    let mut entries: Vec<Result<&str, u16>> = names.iter().map(|name| Ok(name.as_str())).collect();
    entries.extend(ordinals.iter().map(|ordinal| Err(*ordinal)));
    // A name that nothing exports, and ordinal 4, which is the hole after the first group, are still missing.
    entries.push(Ok("Export2000"));
    entries.push(Err(4));
    let p = program(&[("k.dll", &entries)]);
    let (result, asked) = resolve(&p, &[], &[("k.dll", k)], &[]);
    assert_eq!(
        result,
        Err(LoadError::MissingImports(vec![
            "k.dll Export2000".to_string(),
            "k.dll ordinal 4".to_string(),
        ]))
    );
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}

#[test]
fn the_program_is_checked_before_any_library_is_asked_for() {
    let mut asked = false;
    let not_a_program = dll(vec![returns(Some("F"), 1)], &[]);
    let result = resolve_libraries(
        &not_a_program,
        &[],
        &mut |_| {
            asked = true;
            Ok(None)
        },
        |_, _| None,
    );
    assert_eq!(
        result,
        Err(LoadError::Refused("the program is a DLL".to_string()))
    );
    assert!(!asked, "the finder was not called");
}

/// The result of `missing_stand_ins` over the files of `resolve`, and the imports that the system resolver was asked about,
/// as `library symbol` text. The system answers the imports that `answers` names, as it does in `resolve`.
fn stubs(
    program: &[u8],
    stand_ins: &[StandIn],
    files: &[(&str, Vec<u8>)],
    answers: &[(&str, &str)],
) -> (Result<Vec<String>, LoadError>, Vec<String>) {
    let mut asked = Vec::new();
    let result = missing_stand_ins(
        program,
        stand_ins,
        &mut |name| {
            Ok(files
                .iter()
                .find(|(file, _)| file.eq_ignore_ascii_case(name))
                .map(|(_, bytes)| bytes.clone()))
        },
        |library, entry| {
            let symbol = match entry {
                ImportEntry::Name { name, .. } => name.clone(),
                ImportEntry::Ordinal(ordinal) => format!("ordinal {ordinal}"),
            };
            asked.push(format!("{library} {symbol}"));
            answers
                .iter()
                .any(|(l, s)| l.eq_ignore_ascii_case(library) && *s == symbol)
                .then_some(0x7000)
        },
    );
    (result, asked)
}

#[test]
fn a_program_missing_a_name_and_an_ordinal_gets_one_message_each_in_file_order() {
    let p = program(&[("x.dll", &[Ok("Name"), Err(3)])]);
    let (result, asked) = stubs(&p, &[], &[], &[]);
    assert_eq!(
        result,
        Ok(vec![
            "the program called a missing function: x.dll Name".to_string(),
            "the program called a missing function: x.dll ordinal 3".to_string(),
        ])
    );
    assert_eq!(asked, ["x.dll Name", "x.dll ordinal 3"]);
}

#[test]
fn a_dll_beside_the_program_that_lacks_an_import_is_still_refused_and_gets_no_stand_in() {
    let k = dll(vec![returns(Some("Here"), 1)], &[]);
    let p = program(&[("k.dll", &[Ok("Gone")]), ("x.dll", &[Ok("Other")])]);
    let (result, asked) = stubs(&p, &[], &[("k.dll", k)], &[]);
    assert_eq!(
        result,
        Err(LoadError::MissingImports(vec!["k.dll Gone".to_string()]))
    );
    assert_eq!(
        asked,
        ["x.dll Other"],
        "the system is not asked about k.dll"
    );
}

#[test]
fn a_dll_that_imports_a_missing_function_names_itself_in_its_message() {
    let a = dll(vec![returns(Some("A"), 1)], &[("x.dll", &[Err(3)])]);
    let p = program(&[("a.dll", &[Ok("A")])]);
    let (result, _) = stubs(&p, &[], &[("a.dll", a)], &[]);
    assert_eq!(
        result,
        Ok(vec![
            "a.dll called a missing function: x.dll ordinal 3".to_string()
        ])
    );
}

#[test]
fn a_function_that_a_dll_and_the_program_both_import_gets_a_stand_in_for_each_importer() {
    let a = dll(
        vec![returns(Some("A"), 1)],
        &[("x.dll", &[Ok("Same"), Err(3)])],
    );
    let p = program(&[("a.dll", &[Ok("A")]), ("x.dll", &[Ok("Same"), Err(3)])]);
    let (result, _) = stubs(&p, &[], &[("a.dll", a)], &[]);
    assert_eq!(
        result,
        Ok(vec![
            "a.dll called a missing function: x.dll Same".to_string(),
            "a.dll called a missing function: x.dll ordinal 3".to_string(),
            "the program called a missing function: x.dll Same".to_string(),
            "the program called a missing function: x.dll ordinal 3".to_string(),
        ])
    );
}

#[test]
fn an_import_that_a_stand_in_or_the_system_answers_gets_no_message() {
    let p = program(&[
        ("standin.dll", &[Ok("Answer")]),
        ("sys.dll", &[Ok("Q")]),
        ("x.dll", &[Ok("Missing")]),
    ]);
    let (result, asked) = stubs(
        &p,
        &stand_ins("standin.dll", "Answer", 9),
        &[],
        &[("sys.dll", "Q")],
    );
    assert_eq!(
        result,
        Ok(vec![
            "the program called a missing function: x.dll Missing".to_string()
        ])
    );
    assert_eq!(
        asked,
        ["sys.dll Q", "x.dll Missing"],
        "the stand-in answers its import without the system"
    );
}

#[test]
fn a_library_name_that_is_not_plain_gets_a_message_and_the_system_is_never_asked() {
    let p = program(&[("..\\x.dll", &[Ok("F")])]);
    let (result, asked) = stubs(&p, &[], &[], &[]);
    assert_eq!(
        result,
        Ok(vec![
            "the program called a missing function: ..\\\\x.dll F".to_string()
        ])
    );
    assert_eq!(asked, Vec::<String>::new(), "the system is not asked");
}
