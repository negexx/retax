//! Builds the test titles under `test-titles`: the programs `basic` and `graphics`, the DLLs `lower` and `upper`, and
//! the `xmem` programs with their DLL `xmem_dll`. Each title is a workspace of its own, so each gets its own cargo run.
//! The loader's tests and the command's tests both include this file (the command's with `#[path]`), so it uses only
//! the environment variables that cargo sets for every integration test.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "building a test title is test setup, and a failure fails the test with a panic"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// The target the titles are built for. It is named, so a `CARGO_BUILD_TARGET` or a build target in a config file does
/// not move the output.
const TARGET: &str = "x86_64-pc-windows-msvc";

/// The crates under `test-titles` that `built` builds.
const CRATES: [&str; 5] = ["basic", "lower", "upper", "xmem", "xmem_dll"];

/// The files that `copy_title` copies: the program, then the DLLs it imports.
const FILES: [&str; 3] = ["basic.exe", "retax_test_lower.dll", "retax_test_upper.dll"];

/// The DLL that the `xmem` programs import, which `copy_xmem_title` copies beside a program.
const XMEM_DLL: &str = "retax_test_xmem.dll";

/// The folder that holds `basic.exe`, `retax_test_lower.dll` and `retax_test_upper.dll`, and the `xmem` programs with
/// `retax_test_xmem.dll`. The crates are built once per test process, with `--release --locked`, into one target
/// folder.
pub fn built() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| build(&CRATES)).as_path()
}

/// The folder that holds `graphics.exe`, built once per test process in the same way. It is apart from `built`, so the
/// loader's tests do not build a program that needs the Direct3D compiler.
pub fn built_graphics() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| build(&["graphics"])).as_path()
}

/// Builds the crates `names` under `test-titles`, and returns the folder that holds what they made.
fn build(names: &[&str]) -> PathBuf {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("test-title-build");
    for name in names {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test-titles")
            .join(name)
            .join("Cargo.toml");
        let output = Command::new(env!("CARGO"))
            .args([
                "build",
                "--release",
                "--locked",
                "--target",
                TARGET,
                "--manifest-path",
            ])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&target)
            .output()
            .expect("run cargo to build a test title");
        assert!(
            output.status.success(),
            "building the test title {name} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    target.join(TARGET).join("release")
}

/// Copies `basic.exe`, `retax_test_lower.dll` and `retax_test_upper.dll` into the folder `dest`, which must exist.
pub fn copy_title(dest: &Path) {
    let folder = built();
    for file in FILES {
        fs::copy(folder.join(file), dest.join(file)).expect("copy a built test title file");
    }
}

/// Copies the `xmem` program `program`, given by its file name such as `xmem_plain.exe`, and `retax_test_xmem.dll` into
/// the folder `dest`, which must exist.
pub fn copy_xmem_title(dest: &Path, program: &str) {
    let folder = built();
    for file in [program, XMEM_DLL] {
        fs::copy(folder.join(file), dest.join(file)).expect("copy a built test title file");
    }
}
