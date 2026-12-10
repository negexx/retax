//! The test files that `test-titles` builds: the DLLs `lower` and `upper`, and the `xmem` programs and DLL. They are read
//! with `retax_pe`. These tests check the files that later loader tests rely on: they are DLLs with relocations, `lower` has
//! one thread routine, `upper` imports `lower`, and `upper` exports one function by its ordinal alone. The hooks programs
//! export the allocation hooks table, `xmem_plain` does not, and `xmem_dll` is a DLL that imports `xmem.dll`.

#![allow(
    clippy::expect_used,
    reason = "the helpers fail the test with a panic when a built DLL is missing or does not parse"
)]

mod common;

use std::fs;

use common::titles;
use retax_pe::{PeFile, parse};

/// The `IMAGE_FILE_DLL` bit of the COFF header's `Characteristics`.
const IMAGE_FILE_DLL: u16 = 0x2000;

const LOWER: &str = "retax_test_lower.dll";
const UPPER: &str = "retax_test_upper.dll";
const XMEM_DLL: &str = "retax_test_xmem.dll";
/// The programs that export the allocation hooks table. `xmem_hooks_one` and `xmem_hooks_outside` have a table that the
/// loader refuses.
const XMEM_HOOKS: [&str; 3] = [
    "xmem_hooks.exe",
    "xmem_hooks_one.exe",
    "xmem_hooks_outside.exe",
];
/// The program that has no hooks table.
const XMEM_PLAIN: &str = "xmem_plain.exe";
/// The name that the hooks table is exported under.
const HOOKS_EXPORT: &str = "__XMemAllocationHooks__";

/// The parsed file `file`, which `titles::built()` builds.
fn built_file(file: &str) -> PeFile {
    let bytes = fs::read(titles::built().join(file)).expect("read the built file");
    parse(&bytes).expect("the built file parses")
}

/// Whether some export of `pe` has `name` among its names. A file with no export directory exports nothing.
fn exports_name(pe: &PeFile, name: &str) -> bool {
    pe.exports.as_ref().is_some_and(|exports| {
        exports
            .functions
            .iter()
            .any(|export| export.names.iter().any(|exported| exported == name))
    })
}

#[test]
fn copy_title_copies_the_program_and_both_dlls() {
    let dest = common::fresh_dir("test_dlls", "copy_title");
    titles::copy_title(&dest);
    for file in ["basic.exe", LOWER, UPPER] {
        let copy = fs::read(dest.join(file)).expect("read the copy");
        let original = fs::read(titles::built().join(file)).expect("read the built file");
        assert_eq!(copy, original, "{file} was not copied as it was built");
    }
}

#[test]
fn both_are_dlls_with_relocations() {
    for file in [LOWER, UPPER] {
        let pe = built_file(file);
        assert_ne!(
            pe.characteristics & IMAGE_FILE_DLL,
            0,
            "{file} is not a DLL"
        );
        assert!(!pe.relocations.is_empty(), "{file} has no relocations");
    }
}

#[test]
fn lower_has_one_thread_routine_and_exports_its_functions() {
    let lower = built_file(LOWER);
    let tls = lower.tls.as_ref().expect("lower has a TLS directory");
    assert_eq!(tls.callbacks.len(), 1);
    for name in [
        "lower_value",
        "lower_next_sequence",
        "lower_tls_address",
        "lower_tls_value",
        "lower_relocated",
        "lower_log",
        "lower_log_push",
    ] {
        assert!(exports_name(&lower, name), "lower does not export {name}");
    }
}

#[test]
fn upper_imports_lower_by_name() {
    let upper = built_file(UPPER);
    let library = upper
        .imports
        .iter()
        .find(|library| library.name == LOWER)
        .expect("upper imports lower");
    let imported = |wanted: &str| {
        library.entries.iter().any(
            |entry| matches!(entry, retax_pe::ImportEntry::Name { name, .. } if name == wanted),
        )
    };
    for name in ["lower_value", "lower_next_sequence", "lower_log_push"] {
        assert!(imported(name), "upper does not import {name}");
    }
}

#[test]
fn upper_exports_two_functions_by_name_and_one_by_ordinal_alone() {
    let upper = built_file(UPPER);
    assert!(exports_name(&upper, "upper_named"));
    assert!(exports_name(&upper, "upper_call"));
    assert!(exports_name(&upper, "upper_sequence"));
    let exports = upper
        .exports
        .as_ref()
        .expect("upper has an export directory");
    let ordinal_two = exports
        .functions
        .iter()
        .find(|export| export.ordinal == 2)
        .expect("upper exports ordinal 2");
    assert_eq!(ordinal_two.names, Vec::<String>::new());
    assert!(
        !exports_name(&upper, "upper_by_ordinal"),
        "upper_by_ordinal is exported by name as well"
    );
}

#[test]
fn each_hooks_program_exports_the_hooks_table_and_is_not_a_dll() {
    for file in XMEM_HOOKS {
        let pe = built_file(file);
        assert_eq!(pe.characteristics & IMAGE_FILE_DLL, 0, "{file} is a DLL");
        assert!(
            exports_name(&pe, HOOKS_EXPORT),
            "{file} does not export {HOOKS_EXPORT}"
        );
    }
}

#[test]
fn xmem_plain_exports_no_hooks_table() {
    let pe = built_file(XMEM_PLAIN);
    assert!(
        !exports_name(&pe, HOOKS_EXPORT),
        "{XMEM_PLAIN} exports {HOOKS_EXPORT}"
    );
}

#[test]
fn xmem_dll_is_a_dll_that_exports_two_functions_and_imports_xmem() {
    let dll = built_file(XMEM_DLL);
    assert_ne!(
        dll.characteristics & IMAGE_FILE_DLL,
        0,
        "{XMEM_DLL} is not a DLL"
    );
    for name in ["xmem_dll_alloc", "xmem_dll_free"] {
        assert!(
            exports_name(&dll, name),
            "{XMEM_DLL} does not export {name}"
        );
    }
    let library = dll
        .imports
        .iter()
        .find(|library| library.name == "xmem.dll")
        .expect("the DLL imports xmem.dll");
    let imported = |wanted: &str| {
        library.entries.iter().any(
            |entry| matches!(entry, retax_pe::ImportEntry::Name { name, .. } if name == wanted),
        )
    };
    for name in ["XMemAlloc", "XMemFree"] {
        assert!(
            imported(name),
            "the DLL does not import {name} from xmem.dll"
        );
    }
}
