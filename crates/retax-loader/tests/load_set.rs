//! Loads a program together with the DLLs beside it, with hand-made files from `common::library`, and runs it. A process
//! holds one loaded program, so this file has one test, and it is the only test in its process that loads successfully.
//! A failed load comes first, which shows that a load that fails after it found DLLs gives the process back.
//!
//! The graph: the program imports `two.dll` and `three.dll`. `two.dll` imports `one.dll`, by name and by ordinal.
//! `three.dll` imports `standin.dll`, which is a DLL beside the program and also the name of a stand-in. So the order in
//! which the DLLs are found (`two`, `three`, `one`, `standin`) is not the order in which they start (`one`, `two`,
//! `standin`, `three`), and every value that comes back says which export answered through which import slot.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::collections::HashMap;
use std::mem::transmute;
use std::path::Path;
use std::ptr::with_exposed_provenance;
use std::sync::atomic::{AtomicU32, Ordering};

use common::library::{EntrySpec, ExportSpec, ImportSpec, LibrarySpec, library, offsets};
use common::program::put;
use retax_loader::{LoadError, StandIn, Symbol, load_with_libraries};

/// What `one.dll` `G` returns.
const G_VALUE: u32 = 0xA001;
/// What `one.dll` ordinal 7, which has no name, returns.
const SEVEN_VALUE: u32 = 0xA007;
/// What `Answer` of the DLL `standin.dll` beside the program returns.
const BESIDE_ANSWER: u32 = 0xB001;
/// What the stand-in `standin.dll` `Answer` returns. The DLL beside the program must win, so this is never seen.
const STAND_IN_ANSWER: u32 = 0xC001;

/// How many times the stand-in has been called.
static STAND_IN_CALLS: AtomicU32 = AtomicU32::new(0);

/// The stand-in for `standin.dll` `Answer`.
extern "system" fn stand_in_answer() -> u32 {
    STAND_IN_CALLS.fetch_add(1, Ordering::SeqCst);
    STAND_IN_ANSWER
}

fn stand_ins() -> [StandIn; 1] {
    [StandIn {
        library: "standin.dll",
        symbol: Symbol::Name("Answer"),
        address: stand_in_answer as *const () as usize,
    }]
}

/// A DLL with these exports and imports, and no entry point.
fn spec(exports: Vec<ExportSpec>, imports: Vec<(&str, Vec<ImportSpec>)>) -> LibrarySpec {
    LibrarySpec {
        exports,
        imports: imports
            .into_iter()
            .map(|(name, entries)| (name.to_string(), entries))
            .collect(),
        entry: EntrySpec::None,
        tls: None,
        exceptions: false,
    }
}

fn import_name(name: &str) -> ImportSpec {
    ImportSpec::Name(name.to_string())
}

/// `one.dll`: `G` by name, and ordinal 7 with no name.
fn one() -> Vec<u8> {
    library(&spec(
        vec![
            ExportSpec::Returns {
                name: Some("G".to_string()),
                ordinal: 1,
                value: G_VALUE,
            },
            ExportSpec::Returns {
                name: None,
                ordinal: 7,
                value: SEVEN_VALUE,
            },
        ],
        Vec::new(),
    ))
}

/// `two.dll`: `F` jumps to `one.dll` `G` by name, and `H` jumps to `one.dll` ordinal 7.
fn two() -> Vec<u8> {
    library(&spec(
        vec![
            ExportSpec::CallsImport {
                name: "F".to_string(),
                ordinal: 1,
                import: 0,
            },
            ExportSpec::CallsImport {
                name: "H".to_string(),
                ordinal: 2,
                import: 1,
            },
        ],
        vec![("one.dll", vec![import_name("G"), ImportSpec::Ordinal(7)])],
    ))
}

/// `standin.dll`, a DLL beside the program that has the name of a stand-in's library.
fn standin() -> Vec<u8> {
    library(&spec(
        vec![ExportSpec::Returns {
            name: Some("Answer".to_string()),
            ordinal: 1,
            value: BESIDE_ANSWER,
        }],
        Vec::new(),
    ))
}

/// `three.dll`: `S` jumps to `standin.dll` `Answer`.
fn three() -> Vec<u8> {
    library(&spec(
        vec![ExportSpec::CallsImport {
            name: "S".to_string(),
            ordinal: 1,
            import: 0,
        }],
        vec![("standin.dll", vec![import_name("Answer")])],
    ))
}

/// The program: its entry point jumps to `two.dll` `F`, so running it returns what `F` returns. It also imports
/// `three.dll` `S`, so that DLL is found too.
fn program() -> Vec<u8> {
    let spec = LibrarySpec {
        exports: vec![ExportSpec::Returns {
            name: Some("P".to_string()),
            ordinal: 1,
            value: 1,
        }],
        imports: vec![
            ("two.dll".to_string(), vec![import_name("F")]),
            ("three.dll".to_string(), vec![import_name("S")]),
        ],
        entry: EntrySpec::JumpsToImport(0),
        tls: None,
        exceptions: false,
    };
    let mut bytes = library(&spec);
    // The same file with the DLL flag cleared is a program.
    put(
        &mut bytes,
        offsets(&spec).characteristics,
        &0x0022u16.to_le_bytes(),
    );
    bytes
}

/// The RVA of the export `name` of the DLL `bytes`, or of its ordinal `ordinal` if `name` is empty.
fn export_rva(bytes: &[u8], name: &str, ordinal: u32) -> u32 {
    let pe = retax_pe::parse(bytes).expect("the DLL parses");
    let exports = pe.exports.expect("the DLL has exports");
    exports
        .functions
        .iter()
        .find(|export| {
            if name.is_empty() {
                export.ordinal == ordinal
            } else {
                export.names.iter().any(|candidate| candidate == name)
            }
        })
        .expect("the DLL has the export")
        .rva
}

/// Calls the function at `base + rva`, which must be an export of a loaded DLL that takes no arguments.
fn call(base: usize, rva: u32) -> u32 {
    let address = base + usize::try_from(rva).expect("an RVA fits in usize");
    let code: *const () = with_exposed_provenance(address);
    // SAFETY: `address` is an export of a DLL that `load_with_libraries` mapped and protected, and that stays mapped. Its
    // code is a stub that returns a number, or jumps through an import slot to such a stub, and takes no arguments, so
    // calling it with none is sound.
    let function = unsafe { transmute::<*const (), extern "system" fn() -> u32>(code) };
    function()
}

/// `IMAGE_REL_BASED_DIR64`.
const REL_BASED_DIR64: u8 = 10;

/// Checks that each DLL's first 64-bit fixup was applied with that DLL's own base: the live word must be the base plus the
/// distance of the stored address from the DLL's preferred base. The stored address is read from the file laid out
/// as it is before any fixup.
fn check_relocations(files: &HashMap<String, Vec<u8>>, bases: &[(String, usize)]) {
    for (name, bytes) in files {
        let base = bases
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, base)| *base)
            .expect("the module is loaded");
        let pe = retax_pe::parse(bytes).expect("the DLL parses");
        let (block, entry) = pe
            .relocations
            .iter()
            .find_map(|block| {
                block
                    .entries
                    .iter()
                    .find(|entry| entry.kind == REL_BASED_DIR64)
                    .map(|entry| (block, entry))
            })
            .expect("the DLL has a 64-bit fixup");
        let rva = usize::try_from(block.page_rva).expect("an RVA fits in usize")
            + usize::from(entry.offset);
        let mut image = vec![0u8; usize::try_from(pe.size_of_image).expect("a size fits")];
        retax_loader::layout(&pe, bytes, &mut image).expect("the DLL lays out");
        let stored = u64::from_le_bytes(
            image[rva..rva + 8]
                .try_into()
                .expect("a slice of eight bytes"),
        );
        let moved = stored - pe.image_base;
        assert_ne!(
            moved, 0,
            "{name}: the stored address is not the base itself"
        );

        let address = base + rva;
        let live: *const u64 = with_exposed_provenance(address);
        // SAFETY: `address` is inside the image of a DLL that `load_with_libraries` mapped and protected readable, at a
        // fixup RVA that lies in the image and is eight-byte aligned, and the image stays mapped.
        let live = unsafe { live.read() };
        assert_eq!(
            live,
            u64::try_from(base).expect("a base fits in u64") + moved,
            "{name}: the fixup was applied with the DLL's own base"
        );
    }
}

/// Checks the bases that `module_bases` gave, and calls the exports that the program does not call.
fn check_bases_and_exports(files: &HashMap<String, Vec<u8>>, bases: &[(String, usize)]) {
    let base_of = |name: &str| {
        bases
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, base)| *base)
            .expect("the module is loaded")
    };
    // Every module has an address of its own, and no DLL is at the base that its header prefers.
    let mut sorted: Vec<usize> = bases.iter().map(|(_, base)| *base).collect();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), bases.len(), "the modules have distinct bases");
    for (name, bytes) in files {
        let preferred = retax_pe::parse(bytes).expect("the DLL parses").image_base;
        assert_ne!(
            u64::try_from(base_of(name)).expect("a base fits in u64"),
            preferred,
            "{name} is mapped at an address other than the one it prefers"
        );
    }

    // The exports that the program does not call are called here, at their addresses in the loaded DLLs. The value shows
    // which export answered, through which importer's slot.
    let one_bytes = &files["one.dll"];
    assert_eq!(
        call(base_of("one.dll"), export_rva(one_bytes, "G", 0)),
        G_VALUE
    );
    assert_eq!(
        call(base_of("one.dll"), export_rva(one_bytes, "", 7)),
        SEVEN_VALUE
    );
    let two_bytes = &files["two.dll"];
    assert_eq!(
        call(base_of("two.dll"), export_rva(two_bytes, "H", 0)),
        SEVEN_VALUE,
        "an import by ordinal reaches the export with that ordinal"
    );
    assert_eq!(
        call(base_of("two.dll"), export_rva(two_bytes, "F", 0)),
        G_VALUE,
        "an import by name reaches the export with that name"
    );
    let three_bytes = &files["three.dll"];
    assert_eq!(
        call(base_of("three.dll"), export_rva(three_bytes, "S", 0)),
        BESIDE_ANSWER,
        "a DLL beside the program wins over a stand-in of the same name"
    );
    assert_eq!(
        STAND_IN_CALLS.load(Ordering::SeqCst),
        0,
        "the stand-in was never called"
    );
}

#[test]
fn a_program_and_its_dlls_are_mapped_together_and_each_import_reaches_the_right_export() {
    let files: HashMap<String, Vec<u8>> = [
        ("one.dll", one()),
        ("two.dll", two()),
        ("standin.dll", standin()),
        ("three.dll", three()),
    ]
    .into_iter()
    .map(|(name, bytes)| (name.to_string(), bytes))
    .collect();
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let stand_ins = stand_ins();
    let program = program();

    // A load that finds the DLLs and then fails gives the process back: `one.dll` is not beside the program, so `two.dll`
    // has two imports that nothing answers.
    let mut without_one = files.clone();
    without_one.remove("one.dll");
    let error = load_with_libraries(
        &program,
        &stand_ins,
        &mut |name| Ok(without_one.get(&name.to_ascii_lowercase()).cloned()),
        folder,
    )
    .expect_err("two.dll imports from a DLL that is missing");
    assert_eq!(
        error,
        LoadError::InModule {
            module: "two.dll".to_string(),
            error: Box::new(LoadError::MissingImports(vec![
                "one.dll G".to_string(),
                "one.dll ordinal 7".to_string(),
            ])),
        }
    );

    let loaded = load_with_libraries(
        &program,
        &stand_ins,
        &mut |name| Ok(files.get(&name.to_ascii_lowercase()).cloned()),
        folder,
    )
    .expect("the program and its DLLs load");
    assert_eq!(
        STAND_IN_CALLS.load(Ordering::SeqCst),
        0,
        "a load runs no code"
    );

    // Each module in start order: a DLL after the DLLs it imports, and the program, whose name is empty, last.
    let bases = loaded.module_bases();
    let names: Vec<&str> = bases.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        ["one.dll", "two.dll", "standin.dll", "three.dll", ""]
    );
    check_bases_and_exports(&files, &bases);
    check_relocations(&files, &bases);

    // SAFETY: the program and its DLLs are hand-made stubs. The program has no thread routines, and its entry point jumps
    // through an import slot to a stub in `two.dll` that jumps to a stub in `one.dll` that returns a number. The test
    // process is expendable.
    let result = unsafe { loaded.run() };
    assert_eq!(
        result,
        Ok(G_VALUE),
        "the program's entry point reaches one.dll through two.dll"
    );

    assert_eq!(
        load_with_libraries(
            &program,
            &stand_ins,
            &mut |name| Ok(files.get(&name.to_ascii_lowercase()).cloned()),
            folder,
        )
        .expect_err("a second load is refused"),
        LoadError::Refused("a program has already been loaded in this process".to_string())
    );
}
