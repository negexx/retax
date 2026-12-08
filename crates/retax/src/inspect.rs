//! Finds the `.exe` and `.dll` files under a folder and writes a JSON report about them. The folder is only read.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::process;

use crate::report::{FileReport, Report, SCHEMA_VERSION, summarize};

/// Files longer than this are reported with an error and not read into memory.
const MAX_FILE_LEN: u64 = 1 << 30;

/// Inspects `folder` and writes the JSON report to `out`, replacing any file there.
/// Returns the number of files reported.
pub fn run(folder: &Path, out: &Path) -> Result<usize, String> {
    if !folder.is_dir() {
        return Err("folder not found".to_string());
    }
    check_out_path(folder, out)?;
    let report = collect(folder).map_err(|err| format!("cannot read folder: {err}"))?;
    let mut json = serde_json::to_string_pretty(&report)
        .map_err(|err| format!("cannot write report: {err}"))?;
    json.push('\n');
    write_report(out, json.as_bytes()).map_err(|err| format!("cannot write report: {err}"))?;
    Ok(report.files.len())
}

/// Writes `bytes` to a new file beside `out`, then renames it over `out`. `out` is never opened,
/// so a hard link or symlink at `out` cannot send the report into the inspected folder. The
/// temporary file is removed if the write or the rename fails.
fn write_report(out: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = temp_path(out);
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?
        .write_all(bytes);
    let result = written.and_then(|()| fs::rename(&temp, out));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// A name beside `out`, built from its file name and this process id.
fn temp_path(out: &Path) -> PathBuf {
    let name = out.file_name().unwrap_or_default().to_string_lossy();
    out.with_file_name(format!(".{name}.{}.tmp", process::id()))
}

/// Refuses an `out` that is inside `folder` or equal to it, and an `out` on a different network
/// share from `folder`, or on one network and one local. Two places are checked: the entry the
/// report is written to (the canonical parent of `out` joined with its file name, so a symlink at
/// `out` is not followed), and the file `out` resolves to, when it exists. `out` must have a file
/// name. It may not exist yet; then its parent must.
pub fn check_out_path(folder: &Path, out: &Path) -> Result<(), String> {
    let folder = fs::canonicalize(folder).map_err(|_| "folder not found".to_string())?;
    let name = out.file_name().ok_or("output path has no file name")?;
    let parent = match out.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let entry = fs::canonicalize(parent)
        .map_err(|_| "output folder does not exist".to_string())?
        .join(name);
    let target = fs::canonicalize(out).ok();
    for path in std::iter::once(&entry).chain(&target) {
        if !same_share_or_local(&folder, path) {
            return Err(
                "--out and the folder must be on the same network share, or both local".to_string(),
            );
        }
        if path.starts_with(&folder) {
            return Err("--out must be outside the inspected folder".to_string());
        }
    }
    Ok(())
}

/// Whether two canonical paths can be compared with `starts_with`. A network path (UNC) is only
/// comparable with a path that has the same prefix, that is the same server and share. Two local
/// paths always are. Without this, one folder named by a UNC path and by a drive letter would not
/// match, and an `out` inside it would pass the check.
fn same_share_or_local(folder: &Path, out: &Path) -> bool {
    let (folder, out) = (prefix_kind(folder), prefix_kind(out));
    !(is_network(folder) || is_network(out)) || folder == out
}

fn prefix_kind(path: &Path) -> Option<Prefix<'_>> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => Some(prefix.kind()),
        _ => None,
    }
}

fn is_network(prefix: Option<Prefix<'_>>) -> bool {
    matches!(prefix, Some(Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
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
                files.push(inspect_file(&path, relative_path, MAX_FILE_LEN));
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

fn inspect_file(path: &Path, relative_path: String, max_len: u64) -> FileReport {
    let too_large = fs::metadata(path).is_ok_and(|metadata| metadata.len() > max_len);
    if too_large {
        return FileReport {
            path: relative_path,
            pe: None,
            error: Some("file is larger than 1 GiB".to_string()),
        };
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A small file in the temp directory, unique to this test run.
    fn scratch_file(name: &str, bytes: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("retax-{}-{name}.dll", std::process::id()));
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn file_over_the_limit_is_reported_and_not_parsed() {
        let path = scratch_file("over_limit", b"0123456789");
        let report = inspect_file(&path, "a.dll".to_string(), 4);
        fs::remove_file(&path).unwrap();
        assert_eq!(report.path, "a.dll");
        assert!(report.pe.is_none());
        assert_eq!(report.error.as_deref(), Some("file is larger than 1 GiB"));
    }

    #[test]
    fn file_at_the_limit_is_still_read() {
        let path = scratch_file("at_limit", b"0123456789");
        let report = inspect_file(&path, "a.dll".to_string(), 10);
        fs::remove_file(&path).unwrap();
        assert!(
            report
                .error
                .is_some_and(|error| error != "file is larger than 1 GiB")
        );
    }

    fn comparable(folder: &str, out: &str) -> bool {
        same_share_or_local(Path::new(folder), Path::new(out))
    }

    #[test]
    fn two_local_drives_are_comparable() {
        assert!(comparable(r"\\?\C:\games\title", r"\\?\D:\out\report.json"));
    }

    #[test]
    fn same_share_is_comparable() {
        assert!(comparable(
            r"\\?\UNC\server\share\title",
            r"\\?\UNC\server\share\out\report.json"
        ));
    }

    #[test]
    fn different_shares_are_refused() {
        assert!(!comparable(
            r"\\?\UNC\server\share1\title",
            r"\\?\UNC\server\share2\report.json"
        ));
    }

    #[test]
    fn different_servers_are_refused() {
        assert!(!comparable(
            r"\\?\UNC\server1\share\title",
            r"\\?\UNC\server2\share\report.json"
        ));
    }

    #[test]
    fn network_and_local_are_refused_in_either_order() {
        assert!(!comparable(
            r"\\?\UNC\localhost\C$\games\title",
            r"\\?\C:\games\title\report.json"
        ));
        assert!(!comparable(
            r"\\?\C:\games\title",
            r"\\?\UNC\localhost\C$\games\title\report.json"
        ));
    }
}
