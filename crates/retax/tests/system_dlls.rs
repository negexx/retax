//! The `retax.exe` that the build makes links the C runtime statically, so a Windows install needs no runtime DLL
//! beyond the ones that ship with Windows. The tests read the imports of the built file.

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

#[test]
fn retax_exe_imports_only_dlls_that_ship_with_windows() {
    let bytes = fs::read(env!("CARGO_BIN_EXE_retax")).expect("read retax.exe");
    let pe = parse(&bytes).expect("retax.exe parses");
    for library in pe.imports.iter().chain(&pe.delay_imports) {
        assert!(
            ships_with_windows(&library.name),
            "retax.exe imports {}, which does not ship with Windows",
            library.name
        );
    }
}

#[test]
fn retax_exe_imports_are_files_in_the_system_folder() {
    let bytes = fs::read(env!("CARGO_BIN_EXE_retax")).expect("read retax.exe");
    let pe = parse(&bytes).expect("retax.exe parses");
    let system =
        PathBuf::from(env::var_os("SystemRoot").expect("SystemRoot is set")).join("System32");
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
            "retax.exe imports {}, which is not a file in {}",
            library.name,
            system.display()
        );
    }
}
