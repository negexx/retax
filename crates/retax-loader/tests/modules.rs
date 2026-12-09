//! Finding the DLLs that a program imports, and putting them in dependency order. The programs and the DLLs are built by
//! `common::library`, and a finder that counts its calls stands in for the folder.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the helpers that build the bytes are not test functions, so clippy.toml's test allowances miss them"
)]

mod common;

use std::collections::HashMap;

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, library, offsets};
use common::program::put;
use retax_loader::{LoadError, MAX_MODULES, discovery_names, module_names};

/// A spec for a DLL that exports `F` and imports `F` from each of `imports`, in order.
fn spec(imports: &[&str]) -> LibrarySpec {
    LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("F".to_string()),
            ordinal: 1,
            value: 1,
        }],
        imports: imports
            .iter()
            .map(|name| ((*name).to_string(), vec![ImportSpec::Name("F".to_string())]))
            .collect(),
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    }
}

/// The bytes of a DLL that imports from `imports`.
fn dll(imports: &[&str]) -> Vec<u8> {
    library(&spec(imports))
}

/// The bytes of a program that imports from `imports`: the same file with the DLL flag cleared.
fn program(imports: &[&str]) -> Vec<u8> {
    let spec = spec(imports);
    let mut bytes = library(&spec);
    put(
        &mut bytes,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    bytes
}

/// A folder of files that counts the names it is asked for.
#[derive(Default)]
struct Folder {
    /// The files, by lowercase name.
    files: HashMap<String, Vec<u8>>,
    /// The names that are refused, by lowercase name, with the reason.
    refused: HashMap<String, String>,
    /// Every name that the finder was called with, as given.
    calls: Vec<String>,
}

impl Folder {
    fn with(files: &[(&str, Vec<u8>)]) -> Self {
        Self {
            files: files
                .iter()
                .map(|(name, bytes)| (name.to_ascii_lowercase(), bytes.clone()))
                .collect(),
            ..Self::default()
        }
    }

    fn find(&mut self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.calls.push(name.to_string());
        let key = name.to_ascii_lowercase();
        if let Some(reason) = self.refused.get(&key) {
            return Err(reason.clone());
        }
        Ok(self.files.get(&key).cloned())
    }

    fn names(&mut self, program: &[u8]) -> Result<Vec<String>, LoadError> {
        module_names(program, &mut |name| self.find(name))
    }

    fn discovered(&mut self, program: &[u8]) -> Result<Vec<String>, LoadError> {
        discovery_names(program, &mut |name| self.find(name))
    }
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_string()).collect()
}

#[test]
fn a_program_with_no_dlls_has_no_names() {
    let mut folder = Folder::default();
    assert_eq!(folder.names(&program(&[])), Ok(Vec::new()));
    assert_eq!(folder.calls, strings(&[]));
}

#[test]
fn a_dll_comes_after_the_dlls_it_imports() {
    let mut folder = Folder::with(&[("b.dll", dll(&["a.dll"])), ("a.dll", dll(&[]))]);
    assert_eq!(
        folder.names(&program(&["b.dll"])),
        Ok(strings(&["a.dll", "b.dll"]))
    );
    assert_eq!(folder.calls, strings(&["b.dll", "a.dll"]));
}

#[test]
fn start_order_and_discovery_order_differ() {
    // The program imports b and c, and b imports d. Windows maps b, c, d. d must start before b.
    let files = [
        ("b.dll", dll(&["d.dll"])),
        ("c.dll", dll(&[])),
        ("d.dll", dll(&[])),
    ];
    let program = program(&["b.dll", "c.dll"]);
    assert_eq!(
        Folder::with(&files).names(&program),
        Ok(strings(&["d.dll", "b.dll", "c.dll"]))
    );
    assert_eq!(
        Folder::with(&files).discovered(&program),
        Ok(strings(&["b.dll", "c.dll", "d.dll"]))
    );
}

#[test]
fn a_dll_that_two_dlls_import_is_asked_for_once_and_starts_before_both() {
    let files = [
        ("b.dll", dll(&["d.dll"])),
        ("c.dll", dll(&["d.dll"])),
        ("d.dll", dll(&[])),
    ];
    let program = program(&["b.dll", "c.dll"]);
    let mut folder = Folder::with(&files);
    assert_eq!(
        folder.names(&program),
        Ok(strings(&["d.dll", "b.dll", "c.dll"]))
    );
    assert_eq!(folder.calls, strings(&["b.dll", "c.dll", "d.dll"]));
    assert_eq!(
        Folder::with(&files).discovered(&program),
        Ok(strings(&["b.dll", "c.dll", "d.dll"]))
    );
}

#[test]
fn a_dll_imported_in_two_cases_is_asked_for_once() {
    let mut folder = Folder::with(&[("a.dll", dll(&[])), ("b.dll", dll(&["a.DLL"]))]);
    assert_eq!(
        folder.names(&program(&["A.dll", "b.dll", "a.DLL"])),
        Ok(strings(&["A.dll", "b.dll"]))
    );
    assert_eq!(folder.calls, strings(&["A.dll", "b.dll"]));
}

#[test]
fn a_dll_that_is_not_beside_the_program_is_not_listed_and_is_asked_for_once() {
    let mut folder = Folder::with(&[("b.dll", dll(&["k.dll"]))]);
    assert_eq!(
        folder.names(&program(&["k.dll", "b.dll"])),
        Ok(strings(&["b.dll"]))
    );
    assert_eq!(folder.calls, strings(&["k.dll", "b.dll"]));
}

#[test]
fn two_dlls_that_import_each_other_are_refused_naming_the_loop() {
    let mut folder = Folder::with(&[("a.dll", dll(&["b.dll"])), ("b.dll", dll(&["a.dll"]))]);
    assert_eq!(
        folder.names(&program(&["a.dll"])),
        Err(LoadError::Refused(
            "DLLs import each other in a loop: a.dll -> b.dll -> a.dll".to_string()
        ))
    );
}

#[test]
fn a_loop_does_not_include_the_dlls_on_the_way_to_it() {
    // The program imports x, x imports a, a imports b, b imports a.
    let mut folder = Folder::with(&[
        ("x.dll", dll(&["a.dll"])),
        ("a.dll", dll(&["b.dll"])),
        ("b.dll", dll(&["a.dll"])),
    ]);
    assert_eq!(
        folder.names(&program(&["x.dll"])),
        Err(LoadError::Refused(
            "DLLs import each other in a loop: a.dll -> b.dll -> a.dll".to_string()
        ))
    );
}

#[test]
fn a_dll_that_imports_itself_is_refused_naming_the_loop() {
    let mut folder = Folder::with(&[("a.dll", dll(&["A.dll"]))]);
    assert_eq!(
        folder.names(&program(&["a.dll"])),
        Err(LoadError::Refused(
            "DLLs import each other in a loop: a.dll -> a.dll".to_string()
        ))
    );
}

#[test]
fn a_loop_is_named_with_its_names_escaped() {
    let mut folder = Folder::with(&[("a\n.dll", dll(&["a\n.dll"]))]);
    assert_eq!(
        folder.names(&program(&["a\n.dll"])),
        Err(LoadError::Refused(
            "DLLs import each other in a loop: a\\n.dll -> a\\n.dll".to_string()
        ))
    );
}

/// A folder of DLLs in which each one imports every other one of `names`, in order, and the program that imports the
/// first of them. Every DLL is in the same loop.
fn clique(names: &[&str]) -> (Folder, Vec<u8>) {
    let files: Vec<(&str, Vec<u8>)> = names
        .iter()
        .map(|name| {
            let others: Vec<&str> = names
                .iter()
                .copied()
                .filter(|other| other != name)
                .collect();
            (*name, dll(&others))
        })
        .collect();
    (Folder::with(&files), program(&names[..1]))
}

#[test]
fn three_dlls_that_import_each_other_report_one_loop() {
    let (mut folder, program) = clique(&["a.dll", "b.dll", "c.dll"]);
    assert_eq!(
        folder.names(&program),
        Err(LoadError::Refused(
            "DLLs import each other in a loop: a.dll -> b.dll -> a.dll".to_string()
        ))
    );
}

#[test]
fn five_dlls_that_import_each_other_report_one_loop() {
    let (mut folder, program) = clique(&["n1.dll", "n2.dll", "n3.dll", "n4.dll", "n5.dll"]);
    assert_eq!(
        folder.names(&program),
        Err(LoadError::Refused(
            "DLLs import each other in a loop: n1.dll -> n2.dll -> n1.dll".to_string()
        ))
    );
}

#[test]
fn a_refusal_from_the_finder_is_listed_with_the_dlls_name() {
    let mut folder = Folder::default();
    folder
        .refused
        .insert("x.dll".to_string(), "too large".to_string());
    assert_eq!(
        folder.names(&program(&["x.dll"])),
        Err(LoadError::InModule {
            module: "x.dll".to_string(),
            error: Box::new(LoadError::Refused("too large".to_string())),
        })
    );
}

#[test]
fn a_dll_name_is_escaped_in_the_list() {
    let mut folder = Folder::default();
    folder
        .refused
        .insert("x\ny.dll".to_string(), "no".to_string());
    assert_eq!(
        folder.names(&program(&["x\ny.dll"])),
        Err(LoadError::InModule {
            module: "x\\ny.dll".to_string(),
            error: Box::new(LoadError::Refused("no".to_string())),
        })
    );
}

#[test]
fn a_broken_dll_is_asked_for_and_listed_once() {
    let mut folder = Folder::with(&[("b.dll", dll(&["x.dll"]))]);
    folder.refused.insert("x.dll".to_string(), "no".to_string());
    let result = folder.names(&program(&["x.dll", "b.dll"]));
    assert_eq!(
        result,
        Err(LoadError::InModule {
            module: "x.dll".to_string(),
            error: Box::new(LoadError::Refused("no".to_string())),
        })
    );
    assert_eq!(folder.calls, strings(&["x.dll", "b.dll"]));
}

#[test]
fn two_broken_dlls_are_both_listed() {
    let mut folder = Folder::with(&[
        ("x.dll", vec![0u8; 10]),
        ("y.dll", program(&[])),
        ("z.dll", dll(&[])),
    ]);
    let Err(LoadError::Several(errors)) = folder.names(&program(&["x.dll", "y.dll", "z.dll"]))
    else {
        panic!("two broken DLLs give several errors");
    };
    assert_eq!(errors.len(), 2);
    assert!(
        matches!(&errors[0], LoadError::InModule { module, error }
            if module == "x.dll" && matches!(**error, LoadError::Parse(_))),
        "the first is x.dll, which is not a PE file: {:?}",
        errors[0]
    );
    assert_eq!(
        errors[1],
        LoadError::InModule {
            module: "y.dll".to_string(),
            error: Box::new(LoadError::Refused("the file is not a DLL".to_string())),
        }
    );
}

#[test]
fn a_loop_and_a_broken_dll_are_listed_together() {
    let mut folder = Folder::with(&[("a.dll", dll(&["a.dll"])), ("y.dll", program(&[]))]);
    let Err(LoadError::Several(errors)) = folder.names(&program(&["y.dll", "a.dll"])) else {
        panic!("a broken DLL and a loop give several errors");
    };
    assert_eq!(errors.len(), 2);
    assert!(matches!(&errors[0], LoadError::InModule { module, .. } if module == "y.dll"));
    assert_eq!(
        errors[1],
        LoadError::Refused("DLLs import each other in a loop: a.dll -> a.dll".to_string())
    );
}

/// The names `n1.dll` to `n{count}.dll`.
fn numbered(count: usize) -> Vec<String> {
    (1..=count).map(|n| format!("n{n}.dll")).collect()
}

/// A folder with a DLL for each of `names`, and the program that imports all of them.
fn crowd(names: &[String]) -> (Folder, Vec<u8>) {
    let plain = dll(&[]);
    let folder = Folder {
        files: names
            .iter()
            .map(|name| (name.clone(), plain.clone()))
            .collect(),
        ..Folder::default()
    };
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    (folder, program(&names))
}

#[test]
fn the_program_and_255_dlls_are_accepted() {
    assert_eq!(MAX_MODULES, 256);
    let names = numbered(255);
    let (mut folder, program) = crowd(&names);
    assert_eq!(folder.names(&program), Ok(names));
}

#[test]
fn the_program_and_256_dlls_are_refused_and_later_names_are_not_asked_for() {
    let names = numbered(258);
    let (mut folder, program) = crowd(&names);
    assert_eq!(
        folder.names(&program),
        Err(LoadError::Refused("more than 256 modules".to_string()))
    );
    // `n256.dll` is asked for, found, and refused for the count. The two after it are not asked for.
    assert_eq!(folder.calls, numbered(256));
}

#[test]
fn a_name_that_is_a_path_never_reaches_the_finder() {
    let bad = ["..\\x.dll", "a/b.dll", "c:x.dll", "..", ".", "sub\\"];
    let mut folder = Folder::default();
    assert_eq!(folder.names(&program(&bad)), Ok(Vec::new()));
    assert!(folder.calls.is_empty(), "asked for {:?}", folder.calls);

    // The same names, imported by a DLL.
    let mut folder = Folder::with(&[("a.dll", dll(&bad))]);
    assert_eq!(folder.names(&program(&["a.dll"])), Ok(strings(&["a.dll"])));
    assert_eq!(folder.calls, strings(&["a.dll"]));
}

#[test]
fn the_program_is_checked_before_any_dll_is_asked_for() {
    // A DLL, not a program, that imports `a.dll`.
    let mut folder = Folder::with(&[("a.dll", dll(&[]))]);
    assert_eq!(
        folder.names(&dll(&["a.dll"])),
        Err(LoadError::Refused("the program is a DLL".to_string()))
    );
    assert_eq!(folder.calls, strings(&[]));
}

#[test]
fn bytes_that_are_not_a_program_are_a_parse_error() {
    let mut folder = Folder::default();
    assert!(matches!(folder.names(&[0u8; 10]), Err(LoadError::Parse(_))));
    assert_eq!(folder.calls, strings(&[]));
}
