//! The refusals of the title drive. A call that could write to the drive, or that names a device on it, fails with
//! `ERROR_ACCESS_DENIED` and leaves the title folder as it was. Each test installs the drive first, through `title`, so
//! that a refusal comes from the guard and not from a drive that is not installed.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "the helpers of these tests fail the test with a panic when a setup step fails"
)]

mod common;

use std::iter::successors;
use std::mem::zeroed;
use std::ptr::{null, null_mut};

use retax_files::{
    create_file_w, find_first_file_w, get_disk_free_space_ex_w, get_file_attributes_a,
    get_file_attributes_ex_w, get_file_attributes_w,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GENERIC_ALL, GENERIC_READ, GENERIC_WRITE, GetLastError,
    INVALID_HANDLE_VALUE, SetLastError,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CREATE_NEW, FILE_FLAG_DELETE_ON_CLOSE, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
    FILE_READ_EA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FindClose,
    GetFileExInfoStandard, INVALID_FILE_ATTRIBUTES, OPEN_ALWAYS, OPEN_EXISTING, READ_CONTROL,
    SYNCHRONIZE, TRUNCATE_EXISTING, WIN32_FILE_ATTRIBUTE_DATA, WIN32_FIND_DATAW,
};

use crate::common::{DATA, snapshot, title};

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// The access rights of a read of the drive, as `retax-files` gives them.
const READ_RIGHTS: u32 = GENERIC_READ
    | FILE_READ_DATA
    | FILE_READ_ATTRIBUTES
    | FILE_READ_EA
    | READ_CONTROL
    | SYNCHRONIZE;

/// `MAXIMUM_ALLOWED`. `windows-sys` gives it only under `Win32_System_SystemServices`, which this crate does not enable.
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;

/// The data file on the drive, spelled the ways that `route` maps to the title folder.
fn spellings() -> [String; 4] {
    [
        format!(r"G:\{DATA}"),
        format!("g:/{DATA}"),
        format!(r"\\?\G:\{DATA}"),
        format!(r"G:\..\{DATA}"),
    ]
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn narrow(text: &str) -> Vec<u8> {
    text.bytes().chain([0]).collect()
}

/// What `call` returns, and the last error it leaves when it starts from a value that no function sets.
fn with_error<T>(call: impl FnOnce() -> T) -> (T, u32) {
    // SAFETY: SetLastError writes the calling thread's error.
    unsafe { SetLastError(0xDEAD) };
    let result = call();
    // SAFETY: GetLastError reads the calling thread's error.
    let error = unsafe { GetLastError() };
    (result, error)
}

/// Whether `create_file_w` opens `name` with these arguments, and the last error it leaves. A handle that it opens is
/// closed at once, so that a call which should be refused cannot keep the file open.
fn opens(name: &[u16], access: u32, disposition: u32, flags: u32) -> (bool, u32) {
    let (handle, error) = with_error(|| {
        // SAFETY: `name` ends with a NUL, and the security attributes and the template are null.
        unsafe {
            create_file_w(
                name.as_ptr(),
                access,
                SHARE_ALL,
                null(),
                disposition,
                flags,
                null_mut(),
            )
        }
    });
    let opened = handle != INVALID_HANDLE_VALUE;
    if opened {
        // SAFETY: `handle` is open, and this closes it once.
        assert_ne!(unsafe { CloseHandle(handle) }, 0);
    }
    (opened, error)
}

/// Whether `find_first_file_w` finds `name`, and the last error it leaves. A search that it opens is closed at once.
fn finds(name: &[u16]) -> (bool, u32) {
    // SAFETY: all-zero bytes are a valid WIN32_FIND_DATAW.
    let mut data: WIN32_FIND_DATAW = unsafe { zeroed() };
    let (handle, error) = with_error(|| {
        // SAFETY: `name` ends with a NUL, and `data` is writable.
        unsafe { find_first_file_w(name.as_ptr(), &raw mut data) }
    });
    let found = handle != INVALID_HANDLE_VALUE;
    if found {
        // SAFETY: `handle` is an open search, and this closes it once.
        assert_ne!(unsafe { FindClose(handle) }, 0);
    }
    (found, error)
}

/// What `get_disk_free_space_ex_w` returns for `name`, and the last error. The sizes go to real pointers.
fn space(name: &[u16]) -> (i32, u32) {
    let (mut available, mut total, mut free) = (0_u64, 0_u64, 0_u64);
    with_error(|| {
        // SAFETY: `name` ends with a NUL, and the three sizes are writable.
        unsafe {
            get_disk_free_space_ex_w(
                name.as_ptr(),
                &raw mut available,
                &raw mut total,
                &raw mut free,
            )
        }
    })
}

/// What `get_file_attributes_w` returns for `name`, and the last error.
fn attributes(name: &[u16]) -> (u32, u32) {
    with_error(|| {
        // SAFETY: `name` ends with a NUL.
        unsafe { get_file_attributes_w(name.as_ptr()) }
    })
}

/// What `get_file_attributes_a` returns for `name`, and the last error.
fn narrow_attributes(name: &[u8]) -> (u32, u32) {
    with_error(|| {
        // SAFETY: `name` ends with a NUL.
        unsafe { get_file_attributes_a(name.as_ptr()) }
    })
}

/// What `get_file_attributes_ex_w` returns for `name`, and the last error.
fn attributes_ex(name: &[u16]) -> (i32, u32) {
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    with_error(|| {
        // SAFETY: `name` ends with a NUL, and `data` has the type of the standard level.
        unsafe {
            get_file_attributes_ex_w(name.as_ptr(), GetFileExInfoStandard, (&raw mut data).cast())
        }
    })
}

/// Every access right outside the read rights is refused, each one alone, on each spelling of the data file. The bits
/// are `FILE_WRITE_DATA`, `FILE_APPEND_DATA`, `FILE_WRITE_EA`, `FILE_WRITE_ATTRIBUTES`, `DELETE`, `WRITE_DAC`,
/// `WRITE_OWNER`, `ACCESS_SYSTEM_SECURITY` and the rest; the masks are `GENERIC_WRITE`, `GENERIC_ALL` and
/// `MAXIMUM_ALLOWED`.
#[test]
fn create_file_refuses_every_access_right_outside_the_read_rights() {
    let before = snapshot(title());
    // Each power of two up to the top bit, which is every single access bit.
    let bits = successors(Some(1_u32), |bit| bit.checked_mul(2));
    let mut accesses: Vec<u32> = bits.filter(|access| access & READ_RIGHTS == 0).collect();
    accesses.extend([
        GENERIC_WRITE,
        GENERIC_ALL,
        MAXIMUM_ALLOWED,
        GENERIC_READ | GENERIC_WRITE,
    ]);
    for path in spellings() {
        let name = wide(&path);
        for &access in &accesses {
            assert_eq!(
                opens(&name, access, OPEN_EXISTING, 0),
                (false, ERROR_ACCESS_DENIED),
                "{path} with access {access:#x}"
            );
        }
    }
    assert_eq!(snapshot(title()), before);
}

/// A creating or truncating call is refused. The creating calls name a file in a folder that the title folder does not
/// have, so a call that got through would fail with another error and would create nothing. The truncating call names
/// the data file, which must exist for it.
#[test]
fn create_file_refuses_the_dispositions_that_create_or_truncate() {
    let before = snapshot(title());
    let created = wide(r"G:\retax-files-test-absent\retax-files-test-new.bin");
    let data = wide(&format!(r"G:\{DATA}"));
    for access in [GENERIC_READ, READ_RIGHTS] {
        for disposition in [CREATE_NEW, OPEN_ALWAYS, CREATE_ALWAYS] {
            assert_eq!(
                opens(&created, access, disposition, 0),
                (false, ERROR_ACCESS_DENIED),
                "disposition {disposition} with access {access:#x}"
            );
        }
        assert_eq!(
            opens(&data, access, TRUNCATE_EXISTING, 0),
            (false, ERROR_ACCESS_DENIED),
            "access {access:#x}"
        );
    }
    assert_eq!(snapshot(title()), before);
}

/// A read that asks for `FILE_FLAG_DELETE_ON_CLOSE` is refused, so the data file is not deleted when its handle closes.
#[test]
fn create_file_refuses_delete_on_close_with_the_read_rights() {
    let before = snapshot(title());
    let data = wide(&format!(r"G:\{DATA}"));
    for access in [GENERIC_READ, READ_RIGHTS] {
        assert_eq!(
            opens(&data, access, OPEN_EXISTING, FILE_FLAG_DELETE_ON_CLOSE),
            (false, ERROR_ACCESS_DENIED),
            "access {access:#x}"
        );
    }
    assert_eq!(snapshot(title()), before);
}

// The device name `G:\NUL` is refused by each reading stand-in. On this Windows, `GetFullPathNameW` normalizes it to
// `\\.\NUL`, which is not under `G:\`, so `route` refuses it and it is not mapped into the title folder.

#[test]
fn create_file_w_refuses_the_device_name_on_the_drive() {
    title();
    assert_eq!(
        opens(&wide(r"G:\NUL"), GENERIC_READ, OPEN_EXISTING, 0),
        (false, ERROR_ACCESS_DENIED)
    );
}

#[test]
fn find_first_file_w_refuses_the_device_name_on_the_drive() {
    title();
    assert_eq!(finds(&wide(r"G:\NUL")), (false, ERROR_ACCESS_DENIED));
}

#[test]
fn get_disk_free_space_ex_w_refuses_the_device_name_on_the_drive() {
    title();
    assert_eq!(space(&wide(r"G:\NUL")), (0, ERROR_ACCESS_DENIED));
}

#[test]
fn get_file_attributes_a_refuses_the_device_name_on_the_drive() {
    title();
    assert_eq!(
        narrow_attributes(&narrow(r"G:\NUL")),
        (INVALID_FILE_ATTRIBUTES, ERROR_ACCESS_DENIED)
    );
}

#[test]
fn get_file_attributes_w_refuses_the_device_name_on_the_drive() {
    title();
    assert_eq!(
        attributes(&wide(r"G:\NUL")),
        (INVALID_FILE_ATTRIBUTES, ERROR_ACCESS_DENIED)
    );
}

#[test]
fn get_file_attributes_ex_w_refuses_the_device_name_on_the_drive() {
    title();
    assert_eq!(attributes_ex(&wide(r"G:\NUL")), (0, ERROR_ACCESS_DENIED));
}
