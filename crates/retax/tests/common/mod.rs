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
use std::process::{Command, Output};
use std::sync::OnceLock;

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

/// The test program, built once per test run. Returns the path of its `basic.exe`.
pub fn test_program() -> &'static Path {
    // The target is named, so a CARGO_BUILD_TARGET or a build target in a config file does not
    // move the output.
    const TARGET: &str = "x86_64-pc-windows-msvc";
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM
        .get_or_init(|| {
            let manifest =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-titles/basic/Cargo.toml");
            let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("test-title-build");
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
                .expect("run cargo to build the test program");
            assert!(
                output.status.success(),
                "building the test program failed: {}",
                stderr(&output)
            );
            target.join(TARGET).join("release").join("basic.exe")
        })
        .as_path()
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
