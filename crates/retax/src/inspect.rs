//! Finds the `.exe` and `.dll` files under a folder and writes a JSON report about them. The folder is only read.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process;

use crate::report::{FileReport, Report, SCHEMA_VERSION, summarize};

/// Files longer than this are reported with an error and not read into memory.
pub(crate) const MAX_FILE_LEN: u64 = 1 << 30;

/// The error for a file over the limit.
pub(crate) const TOO_LARGE: &str = "file is larger than 1 GiB";

// The Windows values of these flags, which std does not export.
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const FILE_ADD_FILE: u32 = 0x2;

/// Inspects `folder` and writes the JSON report to `out`, replacing any file there.
/// Returns the number of files reported.
pub fn run(folder: &Path, out: &Path) -> Result<usize, String> {
    let metadata = fs::metadata(folder).map_err(|err| folder_check_error(&err))?;
    if !metadata.is_dir() {
        return Err("folder not found".to_string());
    }
    check_out_path(folder, out)?;
    let report = collect(folder).map_err(|err| format!("cannot read folder: {err}"))?;
    let mut json = serde_json::to_string_pretty(&report)
        .map_err(|err| format!("cannot write report: {err}"))?;
    json.push('\n');
    check_and_write_report(folder, out, json.as_bytes())?;
    Ok(report.files.len())
}

/// Writes the report with the guard, and with hooks that do nothing.
fn check_and_write_report(folder: &Path, out: &Path, bytes: &[u8]) -> Result<(), String> {
    check_and_write_report_with(folder, out, bytes, || {}, || {})
}

/// Checks `out`, holds the folder the report is written to, checks `out` again and requires the
/// same result, then writes `bytes` to the path that check returned. The scan before this call can
/// take long, and a folder on the way to `out` can be replaced by a junction during it. While the
/// hold is open, that folder and its parent cannot be renamed or removed. Writing to the checked
/// path, never to `out`, keeps the report out of the folder. `before_hold` runs after the first
/// check and `before_write` after the second; the tests use them to change the folder at those
/// points.
fn check_and_write_report_with(
    folder: &Path,
    out: &Path,
    bytes: &[u8],
    before_hold: impl FnOnce(),
    before_write: impl FnOnce(),
) -> Result<(), String> {
    let path = check_out_path(folder, out)?;
    let dir = path.parent().ok_or("output path has no parent")?;
    before_hold();
    let _held = hold_folder(dir).map_err(|err| format!("cannot write report: {err}"))?;
    if check_out_path(folder, out)? != path {
        return Err("output path changed during the run".to_string());
    }
    before_write();
    write_report(&path, bytes)
}

/// Opens `dir` without sharing delete. While the file is open, `dir` and the folders above it cannot
/// be renamed, and `dir` cannot be removed, because those need a handle that allows delete. Files
/// inside `dir` can still be written and renamed. Only `FILE_ADD_FILE` is requested, so a user who
/// may write into `dir` but not list it can still hold it.
fn hold_folder(dir: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .access_mode(FILE_ADD_FILE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(dir)
}

/// Writes `bytes` to a new file beside `out`, then renames it over `out`. `out` is never opened,
/// so a hard link or symlink at `out` cannot send the report into the inspected folder. The output
/// folder must allow adding files and reading attributes: with only adding files, the temporary
/// file is written but the rename fails. An error creating or writing the temporary file is
/// reported as "cannot write report"; an error renaming it is reported as "cannot replace the
/// report". The temporary file is removed if the write or the rename fails.
fn write_report(out: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = temp_path(out);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|err| format!("cannot write report: {err}"))?;
    let written = file.write_all(bytes);
    // Windows refuses to remove or rename a file that is still open, so it is closed first.
    drop(file);
    if let Err(err) = written {
        let _ = fs::remove_file(&temp);
        return Err(format!("cannot write report: {err}"));
    }
    fs::rename(&temp, out).map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("cannot replace the report: {err}")
    })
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
/// name. It may not exist yet; then its parent must. Returns the entry, the path the report is
/// written to. Only a path that does not exist is reported as missing; any other error refuses it.
pub fn check_out_path(folder: &Path, out: &Path) -> Result<PathBuf, String> {
    let folder = fs::canonicalize(folder).map_err(|err| folder_check_error(&err))?;
    let name = out.file_name().ok_or("output path has no file name")?;
    let parent = match out.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let entry = fs::canonicalize(parent)
        .map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => "output folder does not exist".to_string(),
            _ => format!("cannot check output path: {err}"),
        })?
        .join(name);
    let target = match fs::canonicalize(out) {
        Ok(target) => Some(target),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("cannot check output path: {err}")),
    };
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
    Ok(entry)
}

/// The error for a folder that cannot be read. Only a missing folder is reported as missing; any
/// other error, such as an invalid name or access denied, is reported with its own message.
fn folder_check_error(err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound => "folder not found".to_string(),
        _ => format!("cannot check folder: {err}"),
    }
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
    // The verbatim form keeps the trailing dots and spaces that Windows strips from ordinary paths.
    let folder = fs::canonicalize(folder)?;
    let mut files = Vec::new();
    let mut pending = vec![(folder, String::new())];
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

/// Whether the file name ends in `.exe` or `.dll`, in any letter case. Trailing dots and spaces
/// are ignored, so `a.dll.` counts: Windows can store such a name in the verbatim form of a path.
fn is_pe_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    let lower = name.to_lowercase();
    let trimmed = lower.trim_end_matches(['.', ' ']);
    // The extension is the text after the last dot, so a name that is only `.dll` still counts.
    matches!(trimmed.rsplit_once('.'), Some((_, "exe" | "dll")))
}

fn inspect_file(path: &Path, relative_path: String, max_len: u64) -> FileReport {
    // Zero when the metadata cannot be read. Then nothing is reserved, and the file is read as before.
    let len = fs::metadata(path).map_or(0, |metadata| metadata.len());
    let too_large = len > max_len;
    if too_large {
        return FileReport {
            path: relative_path,
            pe: None,
            error: Some(TOO_LARGE.to_string()),
        };
    }
    match fs::File::open(path).and_then(|file| read_capped(file, len, max_len)) {
        Err(err) => FileReport {
            path: relative_path,
            pe: None,
            error: Some(format!("read failed: {err}")),
        },
        // The file grew after its length was checked.
        Ok(None) => FileReport {
            path: relative_path,
            pe: None,
            error: Some(TOO_LARGE.to_string()),
        },
        Ok(Some(bytes)) => match retax_pe::parse(&bytes) {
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

/// Reads `reader` to its end, but no more than `max_len` bytes. Returns `None` when it holds more.
/// It reads at most one byte past the limit, so an endless or growing input is never read in full.
/// The buffer first reserves `size_hint`, the length the file reported, capped at `max_len`, so a
/// large file is not read into a buffer that doubles as it grows.
fn read_capped(reader: impl Read, size_hint: u64, max_len: u64) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    let capacity = usize::try_from(size_hint.min(max_len)).unwrap_or(0);
    // The reservation is only a hint. If it fails, the read still runs, and read_to_end reports any
    // allocation failure itself.
    let _ = bytes.try_reserve_exact(capacity);
    reader
        .take(max_len.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= max_len).then_some(bytes))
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

    #[test]
    fn endless_input_is_cut_off_one_byte_past_the_limit() {
        assert_eq!(read_capped(io::repeat(7), 0, 4).unwrap(), None);
    }

    #[test]
    fn input_of_exactly_the_limit_is_returned_whole() {
        assert_eq!(
            read_capped(&b"0123"[..], 4, 4).unwrap(),
            Some(b"0123".to_vec())
        );
    }

    #[test]
    fn input_one_byte_past_the_limit_is_refused() {
        assert_eq!(read_capped(&b"01234"[..], 5, 4).unwrap(), None);
    }

    #[test]
    fn buffer_is_sized_to_the_length_the_file_reported() {
        let bytes = read_capped(&b"0123"[..], 4, 1024).unwrap().unwrap();
        assert_eq!(bytes.capacity(), 4);
    }

    #[test]
    fn buffer_is_never_sized_past_the_limit() {
        let bytes = read_capped(&b"0123"[..], u64::MAX, 4).unwrap().unwrap();
        assert_eq!(bytes.capacity(), 4);
    }

    #[test]
    fn names_ending_in_exe_or_dll_are_selected_in_any_case() {
        for name in [
            ".dll", ".exe", "a.dll", "GAME.EXE", "a.dll.", "a.exe ", "A.DLL. .",
        ] {
            assert!(is_pe_file(Path::new(name)), "{name} is not selected");
        }
    }

    #[test]
    fn other_names_are_not_selected() {
        for name in [
            "a.txt",
            "dll",
            "exe",
            "a.dll.txt",
            "a.dl",
            "a.dllx",
            ".",
            "..",
        ] {
            assert!(!is_pe_file(Path::new(name)), "{name} is selected");
        }
    }

    /// An empty directory in the temp directory, unique to this test run.
    fn scratch_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("retax-{}-{name}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn out_inside_the_folder_is_refused_and_nothing_is_written() {
        let root = scratch_dir("out_inside_folder");
        let folder = root.join("folder");
        fs::create_dir_all(&folder).unwrap();
        let result = check_and_write_report(&folder, &folder.join("report.json"), b"{}");
        let entries = fs::read_dir(&folder).unwrap().count();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            result,
            Err("--out must be outside the inspected folder".to_string())
        );
        assert_eq!(entries, 0);
    }

    #[test]
    fn out_through_a_directory_symlink_is_checked_at_its_target() {
        let root = scratch_dir("out_through_symlink");
        let folder = root.join("folder");
        let outside = root.join("outside");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let link = root.join("link");
        std::os::windows::fs::symlink_dir(&outside, &link).unwrap();
        let expected = fs::canonicalize(&outside).unwrap().join("report.json");

        let checked = check_out_path(&folder, &link.join("report.json"));

        fs::remove_dir(&link).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(checked, Ok(expected));
    }

    #[test]
    fn held_folder_and_its_ancestors_cannot_be_renamed_or_removed_until_the_guard_is_dropped() {
        let base = scratch_dir("held_folder");
        let tree = base.join("tree");
        let parent = tree.join("parent");
        let dir = parent.join("dir");
        fs::create_dir_all(&dir).unwrap();
        let guard = hold_folder(&dir).unwrap();

        assert!(fs::rename(&dir, tree.join("moved_dir")).is_err());
        assert!(fs::rename(&parent, tree.join("moved_parent")).is_err());
        assert!(fs::rename(&tree, base.join("moved_tree")).is_err());
        assert!(fs::remove_dir(&dir).is_err());
        write_report(&dir.join("report.json"), b"{}").unwrap();
        assert!(dir.join("report.json").is_file());

        drop(guard);
        let renamed_dir = fs::rename(&dir, tree.join("moved_dir"));
        let renamed_parent = fs::rename(&parent, tree.join("moved_parent"));
        let renamed_tree = fs::rename(&tree, base.join("moved_tree"));
        fs::remove_dir_all(&base).unwrap();
        assert!(renamed_dir.is_ok(), "{renamed_dir:?}");
        assert!(renamed_parent.is_ok(), "{renamed_parent:?}");
        assert!(renamed_tree.is_ok(), "{renamed_tree:?}");
    }

    /// Runs `icacls` on `dir` with `args`. The result is returned rather than checked, so a test can
    /// restore the folder before it asserts.
    fn icacls(dir: &Path, args: &[&str]) -> io::Result<process::Output> {
        process::Command::new("icacls").arg(dir).args(args).output()
    }

    #[test]
    fn held_folder_can_be_written_into_by_a_user_who_cannot_list_it() {
        // The running account as `whoami` names it, which is the name the deny entry must use.
        let whoami = process::Command::new("whoami").output().unwrap();
        assert!(whoami.status.success(), "whoami failed");
        let account = String::from_utf8_lossy(&whoami.stdout).trim().to_string();
        let base = scratch_dir("held_folder_not_listable");
        let dir = base.join("dir");
        fs::create_dir_all(&dir).unwrap();
        let deny = format!("{account}:(RD)");
        let denied = icacls(&dir, &["/deny", deny.as_str()]);
        // Checked while the deny is in place and before the hold is tested.
        let listable = fs::read_dir(&dir).is_ok();
        let written = hold_folder(&dir)
            .map_err(|err| err.to_string())
            .and_then(|_held| write_report(&dir.join("report.json"), b"{}"));
        // The deny entry is removed before any assertion, so the folder is removed even if one fails.
        let restored = icacls(&dir, &["/remove:d", account.as_str()]);
        let cleanup = fs::remove_dir_all(&base);

        assert!(
            denied.is_ok_and(|output| output.status.success()),
            "icacls could not deny listing"
        );
        assert!(!listable, "the deny does not stop the folder being listed");
        assert!(
            restored.is_ok_and(|output| output.status.success()),
            "icacls could not remove the deny entry"
        );
        assert!(written.is_ok(), "{written:?}");
        cleanup.unwrap();
    }

    /// A path as `mklink` reads it. Its switches begin with `/`, so each `/` in a path is made `\`.
    fn mklink_path(path: &Path) -> String {
        path.to_string_lossy().replace('/', "\\")
    }

    #[test]
    fn junction_put_in_place_of_the_output_folder_is_refused_and_nothing_is_written() {
        let root = scratch_dir("guard_junction");
        let folder = root.join("folder");
        let reports = root.join("reports");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&reports).unwrap();
        fs::write(folder.join("a.dll"), b"x").unwrap();
        let out = reports.join("report.json");

        let result = check_and_write_report_with(
            &folder,
            &out,
            b"{}",
            || {
                fs::remove_dir(&reports).unwrap();
                let made = process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(mklink_path(&reports))
                    .arg(mklink_path(&folder))
                    .output()
                    .unwrap();
                assert!(made.status.success(), "mklink failed");
            },
            || {},
        );

        let entries = fs::read_dir(&folder).unwrap().count();
        fs::remove_dir(&reports).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert!(
            matches!(&result, Err(err) if err == "output path changed during the run"
                || err == "--out must be outside the inspected folder"),
            "{result:?}"
        );
        assert_eq!(
            entries, 1,
            "something was written under the inspected folder"
        );
    }

    #[test]
    fn output_folder_swapped_for_a_junction_elsewhere_is_refused_and_nothing_is_written() {
        let root = scratch_dir("guard_swap_junction");
        let folder = root.join("folder");
        let reports = root.join("reports");
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&reports).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(folder.join("a.dll"), b"x").unwrap();
        let out = reports.join("report.json");

        let result = check_and_write_report_with(
            &folder,
            &out,
            b"{}",
            || {
                fs::remove_dir(&reports).unwrap();
                let made = process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(mklink_path(&reports))
                    .arg(mklink_path(&elsewhere))
                    .output()
                    .unwrap();
                assert!(made.status.success(), "mklink failed");
            },
            || {},
        );

        let inspected = fs::read_dir(&folder).unwrap().count();
        let target = fs::read_dir(&elsewhere).unwrap().count();
        fs::remove_dir(&reports).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            result,
            Err("output path changed during the run".to_string())
        );
        assert_eq!(
            inspected, 1,
            "something was written under the inspected folder"
        );
        assert_eq!(
            target, 0,
            "something was written to the folder the junction points to"
        );
    }

    #[test]
    fn output_folder_cannot_be_renamed_while_the_report_is_written() {
        let root = scratch_dir("guard_rename");
        let folder = root.join("folder");
        let reports = root.join("reports");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&reports).unwrap();
        fs::write(folder.join("a.dll"), b"x").unwrap();
        let out = reports.join("report.json");
        let mut renamed = None;

        let result = check_and_write_report_with(
            &folder,
            &out,
            b"{}",
            || {},
            || {
                renamed = Some(fs::rename(&reports, root.join("moved")));
            },
        );

        let written = out.is_file();
        let moved = root.join("moved").exists();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(result, Ok(()));
        assert!(
            matches!(renamed, Some(Err(_))),
            "the output folder was renamed: {renamed:?}"
        );
        assert!(written, "the report was not written");
        assert!(!moved);
    }

    #[test]
    fn report_that_cannot_replace_the_output_file_says_the_replace_failed() {
        let root = scratch_dir("guard_replace_failed");
        let folder = root.join("folder");
        let reports = root.join("reports");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&reports).unwrap();
        fs::write(folder.join("a.dll"), b"x").unwrap();
        let out = reports.join("report.json");

        let result = check_and_write_report_with(
            &folder,
            &out,
            b"{}",
            || {},
            || {
                // A directory at the output path makes the rename over it fail.
                fs::create_dir(&out).unwrap();
            },
        );

        // Only the directory is left, so the temporary file was removed after the failed rename.
        let entries = fs::read_dir(&reports).unwrap().count();
        fs::remove_dir_all(&root).unwrap();
        let err = result.unwrap_err();
        assert!(err.starts_with("cannot replace the report: "), "{err}");
        assert_eq!(entries, 1, "the temporary file was left behind");
    }

    #[test]
    fn report_whose_temporary_file_cannot_be_created_says_the_write_failed() {
        let root = scratch_dir("guard_temp_failed");
        let folder = root.join("folder");
        let reports = root.join("reports");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&reports).unwrap();
        fs::write(folder.join("a.dll"), b"x").unwrap();
        let out = reports.join("report.json");

        let result = check_and_write_report_with(
            &folder,
            &out,
            b"{}",
            || {},
            || {
                // A file already at the temporary path makes its creation fail.
                fs::write(temp_path(&out), b"").unwrap();
            },
        );

        fs::remove_dir_all(&root).unwrap();
        let err = result.unwrap_err();
        assert!(err.starts_with("cannot write report: "), "{err}");
    }

    #[test]
    fn folder_that_cannot_be_checked_is_not_reported_as_missing() {
        let root = scratch_dir("folder_bad_name");
        let err = check_out_path(&root.join("bad?dir"), &root.join("report.json")).unwrap_err();
        fs::remove_dir_all(&root).unwrap();
        assert!(err.starts_with("cannot check folder: "), "{err}");
    }

    #[test]
    fn out_in_a_folder_that_cannot_be_checked_is_refused() {
        let root = scratch_dir("out_bad_parent");
        let folder = root.join("folder");
        fs::create_dir_all(&folder).unwrap();
        let out = root.join("bad?dir").join("report.json");
        let err = check_out_path(&folder, &out).unwrap_err();
        fs::remove_dir_all(&root).unwrap();
        assert!(err.starts_with("cannot check output path: "), "{err}");
    }

    #[test]
    fn out_that_cannot_be_checked_is_refused() {
        let root = scratch_dir("out_bad_name");
        let folder = root.join("folder");
        fs::create_dir_all(&folder).unwrap();
        let err = check_out_path(&folder, &root.join("bad?name.json")).unwrap_err();
        fs::remove_dir_all(&root).unwrap();
        assert!(err.starts_with("cannot check output path: "), "{err}");
    }

    #[test]
    fn missing_out_folder_is_still_reported_as_missing() {
        let root = scratch_dir("out_missing_parent");
        let folder = root.join("folder");
        fs::create_dir_all(&folder).unwrap();
        let out = root.join("missing").join("report.json");
        let err = check_out_path(&folder, &out).unwrap_err();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(err, "output folder does not exist");
    }

    #[test]
    fn run_does_not_report_a_folder_it_cannot_check_as_missing() {
        let root = scratch_dir("run_folder_bad_name");
        let err = run(&root.join("bad?dir"), &root.join("report.json")).unwrap_err();
        fs::remove_dir_all(&root).unwrap();
        assert!(err.starts_with("cannot check folder: "), "{err}");
    }

    #[test]
    fn run_reports_a_file_in_place_of_the_folder_as_folder_not_found() {
        let root = scratch_dir("run_folder_is_file");
        let file = root.join("a.dll");
        fs::write(&file, b"x").unwrap();
        let err = run(&file, &root.join("report.json")).unwrap_err();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(err, "folder not found");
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
