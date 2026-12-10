//! End-to-end tests for graphics: `retax run` on the test program under `test-titles/graphics`, which the test builds.
//! Building it needs `d3dcompiler_47.dll`, and running it on the software device needs WARP; both ship with Windows.

#![allow(
    clippy::expect_used,
    reason = "the helpers fail the test with a panic when a setup step fails"
)]

mod common;

use std::fs;
use std::process::Command;

use common::{file_bytes, fresh_dir, stderr, titles};
use retax_pe::ImportEntry;

#[test]
fn the_graphics_program_imports_the_two_console_graphics_functions() {
    let bytes = fs::read(titles::built_graphics().join("graphics.exe")).expect("read the program");
    let pe = retax_pe::parse(&bytes).expect("parse the program");

    let mut names: Vec<String> = pe
        .imports
        .iter()
        .filter(|library| library.name.eq_ignore_ascii_case("d3d12_xs.dll"))
        .flat_map(|library| &library.entries)
        .map(|entry| match entry {
            ImportEntry::Name { name, .. } => name.clone(),
            ImportEntry::Ordinal(ordinal) => format!("ordinal {ordinal}"),
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "D3D12SerializeVersionedRootSignature",
            "D3D12XboxCreateDevice"
        ]
    );
}

#[test]
fn an_unimplemented_method_stops_the_graphics_program() {
    let root = fresh_dir("graphics", "unimplemented");
    let tmp = root.join("tmp");
    let title = root.join("title");
    fs::create_dir_all(&tmp).expect("create the temp folder");
    fs::create_dir_all(&title).expect("create the title folder");
    let program = title.join("graphics.exe");
    fs::copy(titles::built_graphics().join("graphics.exe"), &program).expect("copy the program");
    let before = file_bytes(&title);

    let output = Command::new(env!("CARGO_BIN_EXE_retax"))
        .args(["run", "--software-device"])
        .arg(&program)
        .current_dir(&root)
        .env("TMP", &tmp)
        .env("TEMP", &tmp)
        .env("RETAX_GRAPHICS_TEST_UNIMPLEMENTED", "1")
        .output()
        .expect("run retax");

    assert_eq!(
        stderr(&output),
        "error: device method 17 is not implemented\nerror: program was stopped\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        fs::read_dir(&tmp).expect("read the temp folder").count(),
        0,
        "a run folder was left behind"
    );
    assert_eq!(file_bytes(&title), before, "the program's folder changed");
}
