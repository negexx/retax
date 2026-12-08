//! End-to-end tests for `retax inspect`. Each test builds its folders under the target temp directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
    assert!(!stderr(&output).is_empty());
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
        err.contains("error: cannot write report: "),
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
