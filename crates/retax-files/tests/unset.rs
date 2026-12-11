//! The reading stand-ins before `install`. With no title folder, a path on `G:` is refused, and any other path is answered
//! by Windows as it is. This file never installs the drive, so its tests run in a process where the drive is not set.

use std::ffi::c_void;
use std::mem::zeroed;
use std::ptr::{null, null_mut};

use retax_files::{
    create_file_w, find_first_file_w, get_disk_free_space_ex_w, get_file_attributes_a,
    get_file_attributes_ex_w, get_file_attributes_w,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GENERIC_READ, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    SetLastError,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FindClose, FindFirstFileW, GetDiskFreeSpaceExW,
    GetFileAttributesA, GetFileAttributesExW, GetFileAttributesW, GetFileExInfoStandard,
    INVALID_FILE_ATTRIBUTES, OPEN_EXISTING, WIN32_FILE_ATTRIBUTE_DATA, WIN32_FIND_DATAW,
};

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

/// A file on the drive. It is refused here, because no folder is set for the drive.
const ON_DRIVE: &str = r"G:\retax-files-test-data.bin";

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

/// Whether `create` opens `name` for reading, and the last error. A handle that it opens is closed at once.
fn opens(create: Create, name: &[u16]) -> (bool, u32) {
    with_error(|| {
        // SAFETY: `name` ends with a NUL, and the security attributes and the template are null.
        let handle = unsafe {
            create(
                name.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        let opened = handle != INVALID_HANDLE_VALUE;
        if opened {
            // SAFETY: `handle` is open, and this closes it once.
            assert_ne!(unsafe { CloseHandle(handle) }, 0);
        }
        opened
    })
}

/// Whether `find` finds `name`, and the last error. A search that it opens is closed at once.
fn finds(find: Find, name: &[u16]) -> (bool, u32) {
    // SAFETY: all-zero bytes are a valid WIN32_FIND_DATAW.
    let mut data: WIN32_FIND_DATAW = unsafe { zeroed() };
    with_error(|| {
        // SAFETY: `name` ends with a NUL, and `data` is writable.
        let handle = unsafe { find(name.as_ptr(), &raw mut data) };
        let found = handle != INVALID_HANDLE_VALUE;
        if found {
            // SAFETY: `handle` is an open search, and this closes it once.
            assert_ne!(unsafe { FindClose(handle) }, 0);
        }
        found
    })
}

/// What `function` returns for the folder `name`, its total size, and the last error. The sizes go to real pointers.
fn disk(function: DiskSpace, name: &[u16]) -> (i32, u64, u32) {
    let (mut available, mut total, mut free) = (0_u64, 0_u64, 0_u64);
    let (result, error) = with_error(|| {
        // SAFETY: `name` ends with a NUL, and the three sizes are writable.
        unsafe {
            function(
                name.as_ptr(),
                &raw mut available,
                &raw mut total,
                &raw mut free,
            )
        }
    });
    (result, total, error)
}

/// What `function` returns for `name`, and the last error.
fn attributes(function: Attributes, name: &[u16]) -> (u32, u32) {
    with_error(|| {
        // SAFETY: `name` ends with a NUL.
        unsafe { function(name.as_ptr()) }
    })
}

/// What `function` returns for the narrow name `name`, and the last error.
fn narrow_attributes(function: NarrowAttributes, name: &[u8]) -> (u32, u32) {
    with_error(|| {
        // SAFETY: `name` ends with a NUL.
        unsafe { function(name.as_ptr()) }
    })
}

/// What `function` returns for `name`, the attributes and size of the file, and the last error.
fn attributes_ex(function: AttributesEx, name: &[u16]) -> (i32, u32, u32, u32) {
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    let (result, error) = with_error(|| {
        // SAFETY: `name` ends with a NUL, and `data` has the type of the standard level.
        unsafe { function(name.as_ptr(), GetFileExInfoStandard, (&raw mut data).cast()) }
    });
    (result, data.dwFileAttributes, data.nFileSizeLow, error)
}

/// Before `install`, each reading stand-in refuses a path on the drive with its failure value and `ERROR_ACCESS_DENIED`.
#[test]
fn before_install_each_reading_stand_in_refuses_a_path_on_the_drive() {
    let name = wide(ON_DRIVE);
    let narrow_name = narrow(ON_DRIVE);
    assert_eq!(opens(create_file_w, &name), (false, ERROR_ACCESS_DENIED));
    assert_eq!(
        finds(find_first_file_w, &name),
        (false, ERROR_ACCESS_DENIED)
    );
    assert_eq!(
        disk(get_disk_free_space_ex_w, &name),
        (0, 0, ERROR_ACCESS_DENIED)
    );
    assert_eq!(
        narrow_attributes(get_file_attributes_a, &narrow_name),
        (INVALID_FILE_ATTRIBUTES, ERROR_ACCESS_DENIED)
    );
    assert_eq!(
        attributes(get_file_attributes_w, &name),
        (INVALID_FILE_ATTRIBUTES, ERROR_ACCESS_DENIED)
    );
    assert_eq!(
        attributes_ex(get_file_attributes_ex_w, &name),
        (0, 0, 0, ERROR_ACCESS_DENIED)
    );
}

/// Before `install`, each reading stand-in answers a path off the drive as the Windows function does, with the same
/// result and last error, for a file that exists.
#[test]
fn before_install_each_reading_stand_in_answers_a_path_off_the_drive_as_windows_does() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), r"\Cargo.toml");
    let name = wide(file);
    let narrow_name = narrow(file);
    let folder = wide(env!("CARGO_MANIFEST_DIR"));
    // The parity means something only if Windows finds the file.
    assert!(opens(CreateFileW, &name).0);
    assert_eq!(opens(create_file_w, &name), opens(CreateFileW, &name));
    assert_eq!(
        finds(find_first_file_w, &name),
        finds(FindFirstFileW, &name)
    );
    assert_eq!(
        disk(get_disk_free_space_ex_w, &folder),
        disk(GetDiskFreeSpaceExW, &folder)
    );
    assert_eq!(
        narrow_attributes(get_file_attributes_a, &narrow_name),
        narrow_attributes(GetFileAttributesA, &narrow_name)
    );
    assert_eq!(
        attributes(get_file_attributes_w, &name),
        attributes(GetFileAttributesW, &name)
    );
    assert_eq!(
        attributes_ex(get_file_attributes_ex_w, &name),
        attributes_ex(GetFileAttributesExW, &name)
    );
}
