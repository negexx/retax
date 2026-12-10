//! The `retax.exe` that the build makes links the C runtime statically, so a Windows install needs no runtime DLL
//! beyond the ones that ship with Windows. The tests read the imports of the built file, and of `retax_child.dll`,
//! which is built beside it.

mod common;

use std::env;
use std::fs;
use std::path::PathBuf;

use retax_pe::parse;

/// The DLLs that ship with Windows and that `retax.exe` imports, in lower case.
const SYSTEM_DLLS: [&str; 6] = [
    "bcryptprimitives.dll",
    "d3d12.dll",
    "dxgi.dll",
    "kernel32.dll",
    "ntdll.dll",
    "oleaut32.dll",
];
/// The start of every API-set DLL name. The API-set DLLs ship with Windows, so the prefix is accepted.
const API_SET_PREFIX: &str = "api-ms-win-";

/// Whether `name` is a DLL that ships with Windows. The comparison ignores case.
fn ships_with_windows(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SYSTEM_DLLS.contains(&lower.as_str()) || lower.starts_with(API_SET_PREFIX)
}

/// The two files that `retax` runs from: `retax.exe`, and `retax_child.dll` beside it. `common::retax` builds both.
fn retax_files() -> [PathBuf; 2] {
    let exe = common::retax().to_path_buf();
    let dll = exe.with_file_name("retax_child.dll");
    [exe, dll]
}

#[test]
fn retax_exe_imports_only_dlls_that_ship_with_windows() {
    for file in retax_files() {
        let bytes = fs::read(&file).expect("read the file");
        let pe = parse(&bytes).expect("the file parses");
        for library in pe.imports.iter().chain(&pe.delay_imports) {
            assert!(
                ships_with_windows(&library.name),
                "{} imports {}, which does not ship with Windows",
                file.display(),
                library.name
            );
        }
    }
}

#[test]
fn retax_exe_imports_are_files_in_the_system_folder() {
    let system =
        PathBuf::from(env::var_os("SystemRoot").expect("SystemRoot is set")).join("System32");
    for file in retax_files() {
        let bytes = fs::read(&file).expect("read the file");
        let pe = parse(&bytes).expect("the file parses");
        for library in pe.imports.iter().chain(&pe.delay_imports) {
            // The test above accepts API-set names by prefix, so they are skipped here.
            if library
                .name
                .to_ascii_lowercase()
                .starts_with(API_SET_PREFIX)
            {
                continue;
            }
            assert!(
                system.join(&library.name).is_file(),
                "{} imports {}, which is not a file in {}",
                file.display(),
                library.name,
                system.display()
            );
        }
    }
}

#[test]
fn retax_child_dll_is_beside_retax_exe_and_exports_the_host_entry() {
    let [_, dll] = retax_files();
    assert!(dll.is_file(), "{} is not beside retax.exe", dll.display());
    let bytes = fs::read(&dll).expect("read retax_child.dll");
    let pe = parse(&bytes).expect("retax_child.dll parses");
    let exported = pe.exports.is_some_and(|exports| {
        exports
            .functions
            .iter()
            .any(|function| function.names.iter().any(|name| name == "retax_child_main"))
    });
    assert!(
        exported,
        "{} does not export retax_child_main",
        dll.display()
    );
}
