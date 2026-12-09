//! Helpers shared by the end-to-end test files. A test file uses some of them, so the unused ones are allowed.

#![allow(
    dead_code,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "each test file uses some of these helpers, and they fail the test with a panic when a setup step or the test program fails"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

// The loader's tests build the test titles with the same file.
#[path = "../../../retax-loader/tests/common/titles.rs"]
pub mod titles;

// The loader's tests build hand-made DLLs with these two files. `library` reaches `program` as `super::program`, so they
// stay siblings here, as they are in the loader's tests.
#[path = "../../../retax-loader/tests/common/library.rs"]
pub mod library;
#[path = "../../../retax-loader/tests/common/program.rs"]
pub mod program;

/// A new, empty folder for one test, under `suite` in the target temp directory. Leftovers from an earlier run are
/// removed first.
pub fn fresh_dir(suite: &str, name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(suite)
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test folder");
    dir
}

pub fn path_str(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The test program, built once per test run with its DLLs. Returns the path of its `basic.exe`.
pub fn test_program() -> PathBuf {
    titles::built().join("basic.exe")
}

/// The bytes of every file under `folder`, keyed by its path relative to `folder`, with `/`.
pub fn file_bytes(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut contents = BTreeMap::new();
    let mut pending = vec![(folder.to_path_buf(), String::new())];
    while let Some((dir, relative)) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("read folder") {
            let entry = entry.expect("read folder entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            if entry.file_type().expect("file type").is_dir() {
                pending.push((entry.path(), relative));
            } else {
                let bytes = fs::read(entry.path()).expect("read file");
                contents.insert(relative, bytes);
            }
        }
    }
    contents
}
