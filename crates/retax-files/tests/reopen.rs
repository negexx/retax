//! `ReOpenFile`. A handle to a file of the title folder cannot be reopened to write or to delete, by one reopen or by a
//! chain of them. Any other reopen gives what Windows gives, with the same last error.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "the helpers of these tests fail the test with a panic when a setup step fails"
)]

mod common;

use std::fs;
use std::path::Path;
use std::ptr::{null, null_mut};

use retax_files::{create_file_w, re_open_file};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, SetLastError,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_APPEND_DATA, FILE_FLAG_DELETE_ON_CLOSE, FILE_READ_ATTRIBUTES,
    FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    ReOpenFile,
};

use crate::common::{ACCENTED, DATA, snapshot, title};

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
/// A value that no function sets, for the last error.
const ERROR_BEFORE: u32 = 0xDEAD;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The path as UTF-16 with its NUL.
fn wide_path(path: &Path) -> Vec<u16> {
    wide(path.to_str().expect("test paths are UTF-8"))
}

/// What `call` returns, and the last error it leaves when it starts from a value that no function sets.
fn with_error<T>(call: impl FnOnce() -> T) -> (T, u32) {
    // SAFETY: SetLastError writes the calling thread's error.
    unsafe { SetLastError(ERROR_BEFORE) };
    let result = call();
    // SAFETY: GetLastError reads the calling thread's error.
    let error = unsafe { GetLastError() };
    (result, error)
}

fn close(handle: HANDLE) {
    // SAFETY: `handle` is open, and this closes it once.
    assert_ne!(unsafe { CloseHandle(handle) }, 0);
}

fn close_if_open(handle: HANDLE) {
    if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
        close(handle);
    }
}

/// Whether the reopen that `call` makes gives a handle, and the last error it leaves. A handle that it gives is closed.
fn outcome(call: impl FnOnce() -> HANDLE) -> (bool, u32) {
    let (handle, error) = with_error(call);
    close_if_open(handle);
    (handle != INVALID_HANDLE_VALUE, error)
}

/// Opens `name` on the drive for reading, with the stand-in of `CreateFileW`, and checks that it opened.
fn open_drive_file(name: &[u16]) -> HANDLE {
    // SAFETY: `name` ends with a NUL, and the security pointer and the template are null, which the call accepts.
    let handle = unsafe {
        create_file_w(
            name.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    assert_ne!(handle, INVALID_HANDLE_VALUE);
    handle
}

/// Opens `name` with `CreateFileW` of Windows, for reading and with every share, and checks that it opened.
fn open_real(name: &[u16]) -> HANDLE {
    // SAFETY: `name` ends with a NUL, and the security pointer and the template are null, which the call accepts.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ,
            SHARE_ALL,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    assert_ne!(handle, INVALID_HANDLE_VALUE);
    handle
}

/// A chain of reopens that would give a writing handle: a read reopen, the first handle closed, then a write reopen
/// of the read one. Each reopen goes through the stand-in. The write is refused, and the folder is the same.
#[test]
fn a_handle_from_the_drive_cannot_be_reopened_to_write_in_steps() {
    title();
    let before = snapshot(title());
    // The middle handle has only the right to read attributes, or no right at all. The refusal must read the path of a
    // handle with no data right, so both are tried.
    for read in [FILE_READ_ATTRIBUTES, 0] {
        let first = open_drive_file(&wide(&format!(r"G:\{DATA}")));
        // SAFETY: `first` is an open file.
        let (second, _) = with_error(|| unsafe { re_open_file(first, read, SHARE_ALL, 0) });
        assert_ne!(second, INVALID_HANDLE_VALUE, "read {read:#x}");
        close(first);
        // SAFETY: `second` is an open file.
        let (third, error) =
            with_error(|| unsafe { re_open_file(second, GENERIC_WRITE, SHARE_ALL, 0) });
        close_if_open(third);
        close(second);
        assert_eq!(
            (third, error),
            (INVALID_HANDLE_VALUE, ERROR_ACCESS_DENIED),
            "read {read:#x}"
        );
    }
    assert_eq!(snapshot(title()), before);
}

/// Deleting is refused on the drive as writing is: `DELETE` access, and the delete-on-close flag, on a handle from it.
#[test]
fn delete_access_and_delete_on_close_are_refused_on_the_drive() {
    title();
    let before = snapshot(title());
    let handle = open_drive_file(&wide(&format!(r"G:\{ACCENTED}")));
    for (access, flags) in [(DELETE, 0), (GENERIC_READ, FILE_FLAG_DELETE_ON_CLOSE)] {
        // SAFETY: `handle` is an open file.
        let (got, error) = with_error(|| unsafe { re_open_file(handle, access, SHARE_ALL, flags) });
        close_if_open(got);
        assert_eq!(
            (got, error),
            (INVALID_HANDLE_VALUE, ERROR_ACCESS_DENIED),
            "access {access:#x} with flags {flags:#x}"
        );
    }
    close(handle);
    assert_eq!(snapshot(title()), before);
}

/// A handle opened by the real path of the folder, not through the drive, is refused a write reopen too, as its file
/// is in the folder.
#[test]
fn a_write_reopen_of_a_handle_by_the_real_path_of_the_folder_is_refused() {
    let before = snapshot(title());
    let handle = open_real(&wide_path(&title().join(DATA)));
    for access in [GENERIC_WRITE, FILE_APPEND_DATA, DELETE] {
        // SAFETY: `handle` is an open file.
        let (got, error) = with_error(|| unsafe { re_open_file(handle, access, SHARE_ALL, 0) });
        close_if_open(got);
        assert_eq!(
            (got, error),
            (INVALID_HANDLE_VALUE, ERROR_ACCESS_DENIED),
            "access {access:#x}"
        );
    }
    close(handle);
    assert_eq!(snapshot(title()), before);
}

/// A write reopen of a handle outside the folder gives what Windows gives, with the same last error. The files are
/// beside the folder, or in a sibling folder whose name starts with the folder's name.
#[test]
fn a_write_reopen_outside_the_folder_is_the_windows_function() {
    title();
    let root = title().parent().expect("the title folder has a parent");
    let sibling = root.join("title-sibling");
    fs::create_dir_all(&sibling).expect("create the sibling folder");
    fs::write(sibling.join("file.bin"), b"outside").expect("write the sibling file");
    for path in [root.join(DATA), sibling.join("file.bin")] {
        let handle = open_real(&wide_path(&path));
        for access in [GENERIC_WRITE, FILE_APPEND_DATA, DELETE] {
            // SAFETY: `handle` is an open file.
            let ours = outcome(|| unsafe { re_open_file(handle, access, SHARE_ALL, 0) });
            // SAFETY: `handle` is an open file.
            let real = outcome(|| unsafe { ReOpenFile(handle, access, SHARE_ALL, 0) });
            assert_eq!(ours, real, "{} with access {access:#x}", path.display());
        }
        close(handle);
    }
}

/// A read reopen of a handle inside the folder gives what Windows gives, with the same last error.
#[test]
fn a_read_reopen_inside_the_folder_is_the_windows_function() {
    title();
    let handle = open_drive_file(&wide(&format!(r"G:\{DATA}")));
    for access in [GENERIC_READ, FILE_READ_DATA, FILE_READ_ATTRIBUTES, 0] {
        // SAFETY: `handle` is an open file.
        let ours = outcome(|| unsafe { re_open_file(handle, access, SHARE_ALL, 0) });
        // SAFETY: `handle` is an open file.
        let real = outcome(|| unsafe { ReOpenFile(handle, access, SHARE_ALL, 0) });
        assert!(ours.0, "access {access:#x}");
        assert_eq!(ours, real, "access {access:#x}");
    }
    close(handle);
}

/// An invalid handle, or a null one, gives what Windows gives for a write reopen, with the same last error.
#[test]
fn an_invalid_handle_is_the_windows_function() {
    for handle in [INVALID_HANDLE_VALUE, null_mut()] {
        // SAFETY: the handle is not open, which the call reports.
        let ours = outcome(|| unsafe { re_open_file(handle, GENERIC_WRITE, SHARE_ALL, 0) });
        // SAFETY: the handle is not open, which the call reports.
        let real = outcome(|| unsafe { ReOpenFile(handle, GENERIC_WRITE, SHARE_ALL, 0) });
        assert_eq!(ours, real);
        assert!(!ours.0);
    }
}
