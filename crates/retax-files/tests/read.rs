//! The reading stand-ins of Windows: a path on the title drive is read from the title folder, and any other path is
//! answered as the Windows function answers it.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "the helpers of these tests fail the test with a panic when a setup step fails"
)]

mod common;

use std::ffi::c_void;
use std::fs::File;
use std::io::Read as _;
use std::mem::zeroed;
use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard, PoisonError};

use retax_files::{
    create_file_w, find_first_file_w, get_disk_free_space_ex_w, get_file_attributes_a,
    get_file_attributes_ex_w, get_file_attributes_w, install,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SHARING_VIOLATION, GENERIC_READ,
    GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, SetLastError,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_READ_EA, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FindClose, FindFirstFileW, GetDiskFreeSpaceExW, GetFileAttributesA,
    GetFileAttributesExW, GetFileAttributesW, GetFileExInfoStandard, INVALID_FILE_ATTRIBUTES,
    OPEN_EXISTING, READ_CONTROL, ReOpenFile, SYNCHRONIZE, WIN32_FILE_ATTRIBUTE_DATA,
    WIN32_FIND_DATAW,
};

use crate::common::{DATA, DATA_BYTES, INNER, INNER_BYTES, snapshot, title};

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// Held by each test that opens the inner data file, so that no other handle on it explains a refused `ReOpenFile`.
fn inner_file() -> MutexGuard<'static, ()> {
    static INNER_FILE: Mutex<()> = Mutex::new(());
    INNER_FILE.lock().unwrap_or_else(PoisonError::into_inner)
}

type Create = unsafe extern "system" fn(
    *const u16,
    u32,
    u32,
    *const SECURITY_ATTRIBUTES,
    u32,
    u32,
    HANDLE,
) -> HANDLE;
type Find = unsafe extern "system" fn(*const u16, *mut WIN32_FIND_DATAW) -> HANDLE;
type DiskSpace = unsafe extern "system" fn(*const u16, *mut u64, *mut u64, *mut u64) -> i32;
type Attributes = unsafe extern "system" fn(*const u16) -> u32;
type NarrowAttributes = unsafe extern "system" fn(*const u8) -> u32;
type AttributesEx = unsafe extern "system" fn(*const u16, i32, *mut c_void) -> i32;

/// The paths on the title drive that lead to the data file.
fn data_spellings() -> [String; 7] {
    [
        format!(r"G:\{DATA}"),
        format!("g:/{DATA}"),
        format!(r"\\?\G:\{DATA}"),
        format!("//./g:/{}", DATA.to_uppercase()),
        format!("G:{DATA}"),
        format!(r"G:\..\{DATA}"),
        format!(r"G:\sub\..\..\{DATA}"),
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

fn open(create: Create, name: *const u16, access: u32, share: u32, flags: u32) -> (HANDLE, u32) {
    with_error(|| {
        // SAFETY: `name` is null or ends with a NUL, and the other pointers are null.
        unsafe {
            create(
                name,
                access,
                share,
                null(),
                OPEN_EXISTING,
                flags,
                null_mut(),
            )
        }
    })
}

fn close(handle: HANDLE) {
    // SAFETY: `handle` is open, and this closes it once.
    assert_ne!(unsafe { CloseHandle(handle) }, 0);
}

/// Whether a file was found, its attributes, size, times and name, and the last error.
fn find(find: Find, name: *const u16) -> (Option<(u32, u32, u32, String)>, u32) {
    // SAFETY: all-zero bytes are a valid WIN32_FIND_DATAW.
    let mut data: WIN32_FIND_DATAW = unsafe { zeroed() };
    // SAFETY: `name` is null or ends with a NUL, and `data` is writable.
    let (handle, error) = with_error(|| unsafe { find(name, &raw mut data) });
    if handle == INVALID_HANDLE_VALUE {
        return (None, error);
    }
    // SAFETY: `handle` is an open search, and this closes it once.
    assert_ne!(unsafe { FindClose(handle) }, 0);
    let name = data.cFileName.split(|&unit| unit == 0).next().unwrap();
    let found = String::from_utf16_lossy(name);
    let written = data.ftLastWriteTime.dwLowDateTime;
    (
        Some((data.dwFileAttributes, data.nFileSizeLow, written, found)),
        error,
    )
}

/// What the function returns, the size of the disk, and the last error. The free space is left out of the comparison,
/// since other programs change it between two calls; it is checked only to have been written.
fn disk_space(function: DiskSpace, name: *const u16) -> (i32, u64, u32) {
    let (mut available, mut total, mut free) = (u64::MAX, 0, u64::MAX);
    let (result, error) = with_error(|| {
        // SAFETY: `name` is null or ends with a NUL, and the three sizes are writable.
        unsafe { function(name, &raw mut available, &raw mut total, &raw mut free) }
    });
    if result != 0 {
        // Each size was written. The free space is not compared with the total: under a disk quota the total is the
        // caller's, and the free space is the volume's, so the free space can be the larger of the two.
        assert!(available <= total && free != u64::MAX);
    }
    (result, total, error)
}

fn attributes(function: Attributes, name: *const u16) -> (u32, u32) {
    // SAFETY: `name` is null or ends with a NUL.
    with_error(|| unsafe { function(name) })
}

fn narrow_attributes(function: NarrowAttributes, name: *const u8) -> (u32, u32) {
    // SAFETY: `name` is null or ends with a NUL.
    with_error(|| unsafe { function(name) })
}

/// What the function returns, the attributes, size and write time, and the last error.
fn attributes_ex(function: AttributesEx, name: *const u16) -> (i32, u32, u32, u32, u32) {
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    let (result, error) = with_error(|| {
        // SAFETY: `name` is null or ends with a NUL, and `data` has the type of the standard level.
        unsafe { function(name, GetFileExInfoStandard, (&raw mut data).cast()) }
    });
    let written = data.ftLastWriteTime.dwLowDateTime;
    (
        result,
        data.dwFileAttributes,
        data.nFileSizeLow,
        written,
        error,
    )
}

/// The bytes read through `handle`, which is closed then.
fn read_all(handle: HANDLE) -> Vec<u8> {
    // SAFETY: `handle` is an open file that nothing else closes.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut bytes = Vec::new();
    File::from(handle).read_to_end(&mut bytes).unwrap();
    bytes
}

/// Paths that are not on the title drive: a file, a folder and nothing.
fn outside() -> [String; 3] {
    let folder = title().to_str().expect("test paths are UTF-8");
    [
        format!(r"{folder}\{DATA}"),
        format!(r"{folder}\sub"),
        format!(r"{folder}\retax-files-test-absent"),
    ]
}

#[test]
fn a_second_install_is_refused() {
    assert!(install(title()).is_err());
}

#[test]
fn create_file_reads_the_title_through_the_drive() {
    let before = snapshot(title());
    for path in data_spellings() {
        let name = wide(&path);
        let (handle, _) = open(
            create_file_w,
            name.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ,
            0,
        );
        assert_ne!(handle, INVALID_HANDLE_VALUE, "{path}");
        assert_eq!(read_all(handle), DATA_BYTES, "{path}");
    }
    let _inner = inner_file();
    let name = wide(&format!("g:/SUB/{INNER}"));
    let (handle, _) = open(
        create_file_w,
        name.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ,
        0,
    );
    assert_eq!(read_all(handle), INNER_BYTES);
    assert_eq!(snapshot(title()), before);
}

#[test]
fn find_first_file_finds_the_title_through_the_drive() {
    title();
    let size = u32::try_from(DATA_BYTES.len()).unwrap();
    for path in data_spellings() {
        let name = wide(&path);
        let (found, _) = find(find_first_file_w, name.as_ptr());
        let (_, found_size, _, found_name) = found.expect("the data file is found");
        assert_eq!((found_size, found_name.as_str()), (size, DATA), "{path}");
    }
    let name = wide(r"G:\sub\retax-files-test-*");
    let (found, _) = find(find_first_file_w, name.as_ptr());
    assert_eq!(found.expect("the inner file is found").3, INNER);
}

#[test]
fn get_disk_free_space_answers_for_the_title_through_the_drive() {
    let folder = wide(title().to_str().expect("test paths are UTF-8"));
    let (_, total, _) = disk_space(GetDiskFreeSpaceExW, folder.as_ptr());
    for path in [r"G:\", "g:/sub", r"\\?\G:\", r"G:\.."] {
        let name = wide(path);
        let (result, got, _) = disk_space(get_disk_free_space_ex_w, name.as_ptr());
        assert_eq!((result != 0, got), (true, total), "{path}");
    }
    let name = wide(r"G:\retax-files-test-absent");
    assert_eq!(disk_space(get_disk_free_space_ex_w, name.as_ptr()).0, 0);
}

#[test]
fn the_attribute_functions_read_the_title_through_the_drive() {
    let real = wide(&outside()[0]);
    let (expected, _) = attributes(GetFileAttributesW, real.as_ptr());
    let size = u32::try_from(DATA_BYTES.len()).unwrap();
    for path in data_spellings() {
        let name = wide(&path);
        let bytes = narrow(&path);
        assert_eq!(
            attributes(get_file_attributes_w, name.as_ptr()).0,
            expected,
            "{path}"
        );
        assert_eq!(
            narrow_attributes(get_file_attributes_a, bytes.as_ptr()).0,
            expected,
            "{path}"
        );
        let (result, got, got_size, _, _) = attributes_ex(get_file_attributes_ex_w, name.as_ptr());
        assert_eq!(
            (result != 0, got, got_size),
            (true, expected, size),
            "{path}"
        );
    }
}

#[test]
fn what_the_title_does_not_have_is_not_found_on_the_drive() {
    title();
    let path = r"G:\retax-files-test-absent";
    let name = wide(path);
    let bytes = narrow(path);
    let missing = (INVALID_FILE_ATTRIBUTES, ERROR_FILE_NOT_FOUND);
    assert_eq!(attributes(get_file_attributes_w, name.as_ptr()), missing);
    assert_eq!(
        narrow_attributes(get_file_attributes_a, bytes.as_ptr()),
        missing
    );
    let (_, _, _, _, error) = attributes_ex(get_file_attributes_ex_w, name.as_ptr());
    assert_eq!(error, ERROR_FILE_NOT_FOUND);
    assert_eq!(
        find(find_first_file_w, name.as_ptr()),
        (None, ERROR_FILE_NOT_FOUND)
    );
    assert_eq!(
        open(
            create_file_w,
            name.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ,
            0
        ),
        (INVALID_HANDLE_VALUE, ERROR_FILE_NOT_FOUND)
    );
    let folder = wide(r"G:\sub");
    let (got, _) = attributes(get_file_attributes_w, folder.as_ptr());
    assert_ne!(got & FILE_ATTRIBUTE_DIRECTORY, 0);
}

#[test]
fn a_handle_from_the_drive_cannot_be_reopened_to_write() {
    title();
    let _inner = inner_file();
    let name = wide(&format!(r"G:\sub\{INNER}"));
    let reads = [
        GENERIC_READ,
        FILE_READ_DATA,
        0,
        FILE_READ_ATTRIBUTES,
        FILE_READ_EA,
        READ_CONTROL,
        SYNCHRONIZE,
    ];
    for access in reads {
        let (handle, _) = open(create_file_w, name.as_ptr(), access, SHARE_ALL, 0);
        assert_ne!(handle, INVALID_HANDLE_VALUE, "access {access:#x}");
        for wanted in [GENERIC_WRITE, FILE_APPEND_DATA, DELETE] {
            // SAFETY: `handle` is an open file.
            let (again, error) = with_error(|| unsafe { ReOpenFile(handle, wanted, SHARE_ALL, 0) });
            assert_eq!(
                (again, error),
                (INVALID_HANDLE_VALUE, ERROR_SHARING_VIOLATION),
                "access {access:#x} reopened for {wanted:#x}"
            );
        }
        close(handle);
    }
}

#[test]
fn no_handle_to_a_folder_is_given_on_the_drive() {
    title();
    for path in [r"G:\", r"G:\sub", "g:/sub/", r"\\?\G:\", r"G:\.."] {
        let name = wide(path);
        let got = open(
            create_file_w,
            name.as_ptr(),
            GENERIC_READ,
            SHARE_ALL,
            FILE_FLAG_BACKUP_SEMANTICS,
        );
        assert_eq!(got.0, INVALID_HANDLE_VALUE, "{path}");
    }
}

#[test]
fn a_write_open_on_the_drive_is_refused() {
    let before = snapshot(title());
    let name = wide(&format!(r"G:\{DATA}"));
    let got = open(create_file_w, name.as_ptr(), GENERIC_WRITE, SHARE_ALL, 0);
    assert_eq!(got, (INVALID_HANDLE_VALUE, ERROR_ACCESS_DENIED));
    assert_eq!(snapshot(title()), before);
}

#[test]
fn create_file_outside_the_drive_is_the_windows_function() {
    // A handle itself differs between two calls, so only whether there is one is compared.
    let opened = |create: Create, name: *const u16, security: *const SECURITY_ATTRIBUTES| {
        let (handle, error) = with_error(|| {
            // SAFETY: `name` is null or ends with a NUL, and `security` is null or points to a live SECURITY_ATTRIBUTES.
            unsafe {
                create(
                    name,
                    GENERIC_READ,
                    SHARE_ALL,
                    security,
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                )
            }
        });
        let valid = handle != INVALID_HANDLE_VALUE;
        if valid {
            close(handle);
        }
        (valid, error)
    };
    // A real security attributes, with no descriptor, which the stand-in passes to Windows unread.
    let security_attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>().try_into().unwrap(),
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 0,
    };
    for path in outside() {
        let name = wide(&path);
        for security in [null(), &raw const security_attributes] {
            assert_eq!(
                opened(create_file_w, name.as_ptr(), security),
                opened(CreateFileW, name.as_ptr(), security),
                "{path}"
            );
        }
    }
    for security in [null(), &raw const security_attributes] {
        assert_eq!(
            opened(create_file_w, null(), security),
            opened(CreateFileW, null(), security),
            "null"
        );
    }
}

/// Backup semantics, which the drive drops, reach Windows from any other path.
#[test]
fn create_file_outside_the_drive_keeps_its_arguments() {
    let name = wide(&outside()[1]);
    let (handle, _) = open(
        create_file_w,
        name.as_ptr(),
        GENERIC_READ,
        SHARE_ALL,
        FILE_FLAG_BACKUP_SEMANTICS,
    );
    assert_ne!(handle, INVALID_HANDLE_VALUE);
    close(handle);
}

#[test]
fn find_first_file_outside_the_drive_is_the_windows_function() {
    for path in outside() {
        let name = wide(&path);
        assert_eq!(
            find(find_first_file_w, name.as_ptr()),
            find(FindFirstFileW, name.as_ptr()),
            "{path}"
        );
    }
    assert_eq!(
        find(find_first_file_w, null()),
        find(FindFirstFileW, null())
    );
}

#[test]
fn get_disk_free_space_outside_the_drive_is_the_windows_function() {
    for path in outside() {
        let name = wide(&path);
        assert_eq!(
            disk_space(get_disk_free_space_ex_w, name.as_ptr()),
            disk_space(GetDiskFreeSpaceExW, name.as_ptr()),
            "{path}"
        );
    }
    assert_eq!(
        disk_space(get_disk_free_space_ex_w, null()),
        disk_space(GetDiskFreeSpaceExW, null())
    );
}

#[test]
fn the_attribute_functions_outside_the_drive_are_the_windows_functions() {
    for path in outside() {
        let name = wide(&path);
        let bytes = narrow(&path);
        assert_eq!(
            attributes(get_file_attributes_w, name.as_ptr()),
            attributes(GetFileAttributesW, name.as_ptr()),
            "{path}"
        );
        assert_eq!(
            narrow_attributes(get_file_attributes_a, bytes.as_ptr()),
            narrow_attributes(GetFileAttributesA, bytes.as_ptr()),
            "{path}"
        );
        assert_eq!(
            attributes_ex(get_file_attributes_ex_w, name.as_ptr()),
            attributes_ex(GetFileAttributesExW, name.as_ptr()),
            "{path}"
        );
    }
    assert_eq!(
        attributes(get_file_attributes_w, null()),
        attributes(GetFileAttributesW, null())
    );
    assert_eq!(
        narrow_attributes(get_file_attributes_a, null()),
        narrow_attributes(GetFileAttributesA, null())
    );
    assert_eq!(
        attributes_ex(get_file_attributes_ex_w, null()),
        attributes_ex(GetFileAttributesExW, null())
    );
}
