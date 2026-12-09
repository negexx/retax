//! The `retax.exe` that the build makes links the C runtime statically, so a Windows install needs no runtime DLL
//! beyond the ones that ship with Windows. The test reads the imports of the built file.

use std::fs;

use retax_pe::parse;

/// The DLLs that ship with Windows and that `retax.exe` imports, in lower case.
const SYSTEM_DLLS: [&str; 3] = ["bcryptprimitives.dll", "kernel32.dll", "ntdll.dll"];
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
