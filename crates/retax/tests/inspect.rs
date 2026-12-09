//! End-to-end tests for `retax inspect`. Each test builds its folders under the target temp directory.

#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "the helpers fail the test with a panic when a setup step or the test program fails"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

/// A new, empty folder for one test. Leftovers from an earlier run are removed first.
fn fresh_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("inspect")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test folder");
    dir
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

/// A path as `mklink` reads it. Its switches begin with `/`, so each `/` in a path is made `\`.
fn mklink_path(path: &Path) -> String {
    path_str(path).replace('/', "\\")
}

fn inspect(current_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_retax"))
        .arg("inspect")
        .args(args)
        .current_dir(current_dir)
        .output()
        .expect("run retax")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn read_report(path: &Path) -> serde_json::Value {
    let text = fs::read_to_string(path).expect("report was written");
    serde_json::from_str(&text).expect("report is JSON")
}

#[test]
fn invalid_dll_is_listed_with_its_error_and_other_files_are_ignored() {
    let root = fresh_dir("invalid_dll");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.dll"), b"not a pe").unwrap();
    fs::write(folder.join("notes.txt"), b"hello").unwrap();
    let out = root.join("report.json");

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "inspected 1 files\n"
    );
    let report = read_report(&out);
    assert_eq!(report["schema_version"], 1);
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["path"], "a.dll");
    assert!(files[0]["error"].is_string());
    assert!(files[0].get("pe").is_none());
}

#[test]
fn empty_folder_lists_no_files() {
    let root = fresh_dir("empty");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    let out = root.join("report.json");

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "inspected 0 files\n"
    );
    assert_eq!(read_report(&out)["files"], serde_json::json!([]));
}

#[test]
fn exe_and_dll_match_in_any_letter_case_and_subfolders_are_read() {
    let root = fresh_dir("names");
    let folder = root.join("title");
    fs::create_dir_all(folder.join("sub")).unwrap();
    fs::write(folder.join("GAME.EXE"), b"x").unwrap();
    fs::write(folder.join("sub").join("Mixed.Dll"), b"x").unwrap();
    let out = root.join("report.json");

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let report = read_report(&out);
    let paths: Vec<&str> = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["GAME.EXE", "sub/Mixed.Dll"]);
}

#[test]
fn names_with_trailing_dots_or_spaces_are_read() {
    let root = fresh_dir("trailing_dots_and_spaces");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    // Windows strips trailing dots and spaces from ordinary paths, so these files are created
    // through the verbatim form of the folder.
    let verbatim = fs::canonicalize(&folder).unwrap();
    for name in ["a.dll.", "b.exe ", ".dll"] {
        fs::write(verbatim.join(name), b"not a pe").unwrap();
    }
    let out = root.join("report.json");

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "inspected 3 files\n"
    );
    let report = read_report(&out);
    let files = report["files"].as_array().unwrap();
    let paths: Vec<&str> = files
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, [".dll", "a.dll.", "b.exe "]);
    for file in files {
        let error = file["error"].as_str().expect("file has an error");
        assert!(!error.starts_with("read failed"), "{error}");
    }
}

#[test]
fn out_inside_the_folder_is_refused_and_nothing_is_written() {
    let root = fresh_dir("out_inside");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.dll"), b"x").unwrap();
    let out = folder.join("report.json");

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("--out must be outside the inspected folder"));
    assert!(!out.exists());
}

#[test]
fn out_that_cannot_be_checked_is_refused_and_the_message_has_no_path() {
    let root = fresh_dir("out_bad_name");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.dll"), b"x").unwrap();
    // A `?` is not allowed in a file name, so the check fails with an error other than not found.
    let out = root.join("bad?dir").join("report.json");

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(1));
    let err = stderr(&output);
    assert!(
        err.contains("error: cannot check output path: "),
        "stderr: {err}"
    );
    assert!(!err.contains(path_str(&out)));
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
}

#[test]
fn out_equal_to_the_folder_is_refused_and_nothing_is_written() {
    let root = fresh_dir("out_equal");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.dll"), b"x").unwrap();

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&folder)]);

    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("--out must be outside the inspected folder"));
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
}

#[test]
fn relative_out_is_resolved_from_the_working_directory() {
    let root = fresh_dir("relative_out");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.dll"), b"x").unwrap();

    let outside = inspect(&root, &[path_str(&folder), "--out", "report.json"]);
    assert_eq!(
        outside.status.code(),
        Some(0),
        "stderr: {}",
        stderr(&outside)
    );
    assert!(root.join("report.json").is_file());

    let inside = inspect(&folder, &[path_str(&folder), "--out", "report.json"]);
    assert_eq!(inside.status.code(), Some(1));
    assert!(!folder.join("report.json").exists());
}

#[test]
fn out_may_come_before_the_folder() {
    let root = fresh_dir("out_first");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    let out = root.join("report.json");

    let output = inspect(&root, &["--out", path_str(&out), path_str(&folder)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert!(out.is_file());
}

#[test]
fn missing_out_is_a_usage_error() {
    let root = fresh_dir("no_out");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();

    let output = inspect(&root, &[path_str(&folder)]);

    assert_eq!(output.status.code(), Some(2));
    assert_ne!(stderr(&output), "");
}

#[test]
fn missing_folder_is_a_run_error_and_the_message_has_no_path() {
    let root = fresh_dir("missing_folder");
    let folder = root.join("nope");
    let out = root.join("report.json");

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(1));
    let err = stderr(&output);
    assert!(err.contains("error: folder not found"), "stderr: {err}");
    assert!(!err.contains(path_str(&folder)));
    assert!(!out.exists());
}

#[test]
fn hard_link_out_leaves_the_inspected_file_unchanged() {
    let root = fresh_dir("hard_link_out");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    let inside = folder.join("a.dll");
    fs::write(&inside, b"original").unwrap();
    let out = root.join("report.json");
    fs::hard_link(&inside, &out).unwrap();

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(fs::read(&inside).unwrap(), b"original");
    assert_eq!(read_report(&out)["files"][0]["path"], "a.dll");
}

#[test]
fn dangling_symlink_out_creates_nothing_in_the_folder() {
    let root = fresh_dir("dangling_symlink_out");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.dll"), b"x").unwrap();
    let out = root.join("report.json");
    std::os::windows::fs::symlink_file(folder.join("created.json"), &out).unwrap();

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert!(!folder.join("created.json").exists());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    assert_eq!(read_report(&out)["files"][0]["path"], "a.dll");
}

#[test]
fn symlink_out_inside_the_folder_to_a_file_outside_is_refused() {
    let root = fresh_dir("symlink_out_into_folder");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.dll"), b"x").unwrap();
    let outside = root.join("outside.json");
    fs::write(&outside, b"original").unwrap();
    let out = folder.join("link.json");
    std::os::windows::fs::symlink_file(&outside, &out).unwrap();

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("--out must be outside the inspected folder"));
    assert!(fs::symlink_metadata(&out).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(&outside).unwrap(), b"original");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
}

#[test]
fn file_and_directory_links_and_junctions_in_the_folder_are_skipped() {
    let root = fresh_dir("links_skipped");
    let folder = root.join("title");
    let outside = root.join("outside");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(outside.join("pack")).unwrap();
    fs::write(folder.join("real.dll"), b"x").unwrap();
    fs::write(outside.join("file.dll"), b"x").unwrap();
    fs::write(outside.join("pack").join("pack.dll"), b"x").unwrap();
    std::os::windows::fs::symlink_file(outside.join("file.dll"), folder.join("file_link.dll"))
        .unwrap();
    std::os::windows::fs::symlink_dir(outside.join("pack"), folder.join("dir_link")).unwrap();
    let junction = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(mklink_path(&folder.join("junction")))
        .arg(mklink_path(&outside.join("pack")))
        .output()
        .expect("run mklink");
    assert!(junction.status.success(), "stderr: {}", stderr(&junction));
    let out = root.join("report.json");

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "inspected 1 files\n"
    );
    let report = read_report(&out);
    let paths: Vec<&str> = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["real.dll"]);
}

#[test]
fn existing_report_at_out_is_replaced_and_no_temporary_file_is_left() {
    let root = fresh_dir("replace_report");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.dll"), b"x").unwrap();
    let out = root.join("report.json");
    fs::write(&out, b"old report").unwrap();

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(read_report(&out)["files"][0]["path"], "a.dll");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
}

#[test]
fn failed_rename_exits_1_and_leaves_no_temporary_file() {
    let root = fresh_dir("rename_fails");
    let folder = root.join("title");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.dll"), b"x").unwrap();
    let out = root.join("reports");
    fs::create_dir(&out).unwrap();

    let output = inspect(&root, &[path_str(&folder), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(1));
    let err = stderr(&output);
    assert!(
        err.contains("error: cannot replace the report: "),
        "stderr: {err}"
    );
    assert!(!err.contains(path_str(&out)));
    let mut names: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["reports", "title"]);
    assert!(out.is_dir());
}

/// The test program, built once per test run. Returns the path of its `basic.exe`.
fn test_program() -> &'static Path {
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
fn file_bytes(folder: &Path) -> BTreeMap<String, Vec<u8>> {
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

/// The entries of the import library `library` in one file's summary.
fn import_entries<'a>(pe: &'a serde_json::Value, library: &str) -> &'a [serde_json::Value] {
    pe["imports"]
        .as_array()
        .unwrap()
        .iter()
        .find(|imported| imported["library"] == library)
        .unwrap_or_else(|| panic!("no import library {library}"))["entries"]
        .as_array()
        .unwrap()
}

/// Whether some entry in `entries` imports the function `name`.
fn imports_name(entries: &[serde_json::Value], name: &str) -> bool {
    entries.iter().any(|entry| entry["name"] == name)
}

/// Whether some entry in `entries` imports by `ordinal`.
fn imports_ordinal(entries: &[serde_json::Value], ordinal: u64) -> bool {
    entries.iter().any(|entry| entry["ordinal"] == ordinal)
}

#[test]
fn inspect_reports_the_test_program_and_the_invalid_file() {
    let root = fresh_dir("end_to_end");
    let title = root.join("title");
    fs::create_dir_all(title.join("sub")).unwrap();
    fs::copy(test_program(), title.join("basic.exe")).unwrap();
    fs::write(title.join("sub").join("broken.dll"), b"not a pe").unwrap();
    let before = file_bytes(&title);
    let out = root.join("report.json");

    let output = inspect(&root, &[path_str(&title), "--out", path_str(&out)]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "inspected 2 files\n"
    );
    assert_eq!(file_bytes(&title), before, "the inspected folder changed");

    let text = fs::read_to_string(&out).expect("report was written");
    let report: serde_json::Value = serde_json::from_str(&text).expect("report is JSON");
    let files = report["files"].as_array().unwrap();
    let paths: Vec<&str> = files
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["basic.exe", "sub/broken.dll"]);

    let program = &files[0]["pe"];
    assert!(program.is_object(), "basic.exe has no pe: {}", files[0]);
    assert_eq!(program["machine"], 34404);

    let xgameruntime = import_entries(program, "xgameruntime.dll");
    assert!(
        imports_name(xgameruntime, "XGameRuntimeInitialize"),
        "{xgameruntime:?}"
    );
    assert!(
        imports_name(xgameruntime, "XSystemGetDeviceType"),
        "{xgameruntime:?}"
    );
    let synthetic = import_entries(program, "retax_synthetic_ordinals.dll");
    assert!(imports_ordinal(synthetic, 1), "{synthetic:?}");
    assert!(imports_ordinal(synthetic, 7), "{synthetic:?}");

    let relocations = program["relocation_count"].as_u64().unwrap();
    assert!(relocations >= 3, "relocation_count is {relocations}");
    let exceptions = program["exception_entry_count"].as_u64().unwrap();
    assert!(exceptions >= 1, "exception_entry_count is {exceptions}");
    assert_eq!(program["delay_imports"], serde_json::json!([]));
    assert_eq!(program["export_count"], 0);
    assert_eq!(program["tls_callback_count"], 0);
    assert!(
        program["sections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|section| section["name"] == ".text"),
        "no .text section"
    );

    let broken = &files[1];
    assert!(broken["error"].is_string());
    assert!(broken.get("pe").is_none());

    let lowered = text.to_lowercase();
    assert!(
        !lowered.contains("not a pe"),
        "the report has file contents"
    );
    // The DOS stub is text the linker writes into basic.exe. The report must not carry it.
    let dos_stub = "This program cannot be run in DOS mode";
    let program_bytes = fs::read(title.join("basic.exe")).unwrap();
    assert!(
        String::from_utf8_lossy(&program_bytes).contains(dos_stub),
        "basic.exe has no DOS stub text"
    );
    assert!(
        !lowered.contains(&dos_stub.to_lowercase()),
        "the report has the contents of basic.exe"
    );
    // The separators are normalised first, so a root spelled with forward slashes gives the same
    // needles. JSON writes each backslash as two, so the escaped form is the one that can occur.
    let root_path = path_str(&root).to_lowercase().replace('\\', "/");
    let json_escaped = root_path.replace('/', "\\\\");
    for needle in [root_path.as_str(), json_escaped.as_str()] {
        assert!(!lowered.contains(needle), "the report has an absolute path");
    }
}
