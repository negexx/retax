//! Finds the `.exe` and `.dll` files under a folder and writes a JSON report about them. The folder is only read.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;

use crate::report::{FileReport, Report, SCHEMA_VERSION, summarize};

/// Inspects `folder` and writes the JSON report to `out`. Returns the number of files reported.
pub fn run(folder: &Path, out: &Path) -> Result<usize, String> {
    if !folder.is_dir() {
        return Err("folder not found".to_string());
    }
    check_out_path(folder, out)?;
    let report = collect(folder).map_err(|err| format!("cannot read folder: {err}"))?;
    let mut json = serde_json::to_string_pretty(&report)
        .map_err(|err| format!("cannot write report: {err}"))?;
    json.push('\n');
    fs::write(out, json).map_err(|err| format!("cannot write report: {err}"))?;
    Ok(report.files.len())
}

/// Refuses an `out` path inside `folder`, or equal to it. `out` may not exist yet; then its parent must.
pub fn check_out_path(folder: &Path, out: &Path) -> Result<(), String> {
    let folder = fs::canonicalize(folder).map_err(|_| "folder not found".to_string())?;
    let out = match fs::canonicalize(out) {
        Ok(path) => path,
        Err(_) => {
            let parent = match out.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent,
                _ => Path::new("."),
            };
            let name = out.file_name().ok_or("output path has no file name")?;
            fs::canonicalize(parent)
                .map_err(|_| "output folder does not exist".to_string())?
                .join(name)
        }
    };
    if out.starts_with(&folder) {
        return Err("--out must be outside the inspected folder".to_string());
    }
    Ok(())
}

/// Reads every `.exe` and `.dll` under `folder`, sorted by relative path. Symlinks are skipped.
pub fn collect(folder: &Path) -> io::Result<Report> {
    let mut files = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), String::new())];
    while let Some((dir, relative)) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative_path = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            if file_type.is_dir() {
                pending.push((path, relative_path));
            } else if file_type.is_file() && is_pe_file(&path) {
                files.push(inspect_file(&path, relative_path));
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Report {
        schema_version: SCHEMA_VERSION,
        files,
    })
}

fn is_pe_file(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("dll"))
}

fn inspect_file(path: &Path, relative_path: String) -> FileReport {
    match fs::read(path) {
        Err(err) => FileReport {
            path: relative_path,
            pe: None,
            error: Some(format!("read failed: {err}")),
        },
        Ok(bytes) => match retax_pe::parse(&bytes) {
            Ok(pe) => FileReport {
                path: relative_path,
                pe: Some(summarize(&pe)),
                error: None,
            },
            Err(err) => FileReport {
                path: relative_path,
                pe: None,
                error: Some(err.to_string()),
            },
        },
    }
}
