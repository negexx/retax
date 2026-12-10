//! The refusals of the title drive. A call that could write to the drive, or that names a device on it, fails with
//! `ERROR_ACCESS_DENIED` and leaves the title folder as it was. Each test installs the drive first, through `title`, so
//! that a refusal comes from the guard and not from a drive that is not installed. Outside the drive, each writing
//! stand-in does what the Windows function does.
//!
//! A refusal that broke would reach a real `G:` drive, so a call that creates names a folder that the drive does not
//! have, and a call that deletes, changes or moves names a test file.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "the helpers of these tests fail the test with a panic when a setup step fails"
)]

mod common;

use std::fs;
use std::iter::successors;
use std::mem::zeroed;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use retax_files::{
    create_directory_w, create_file_w, delete_file_w, find_first_file_w, get_disk_free_space_ex_w,
    get_file_attributes_a, get_file_attributes_ex_w, get_file_attributes_w, move_file_ex_w,
    remove_directory_w, set_file_attributes_w,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GENERIC_ALL, GENERIC_READ, GENERIC_WRITE, GetLastError,
    INVALID_HANDLE_VALUE, SetLastError,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CREATE_NEW, CreateDirectoryW, DeleteFileW, FILE_ATTRIBUTE_HIDDEN,
    FILE_FLAG_DELETE_ON_CLOSE, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_READ_EA,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FindClose, GetFileExInfoStandard,
    INVALID_FILE_ATTRIBUTES, MOVEFILE_COPY_ALLOWED, MOVEFILE_DELAY_UNTIL_REBOOT,
    MOVEFILE_REPLACE_EXISTING, MoveFileExW, OPEN_ALWAYS, OPEN_EXISTING, READ_CONTROL,
    RemoveDirectoryW, SYNCHRONIZE, SetFileAttributesW, TRUNCATE_EXISTING,
    WIN32_FILE_ATTRIBUTE_DATA, WIN32_FIND_DATAW,
};

use crate::common::{DATA, DATA_BYTES, EMPTY, INNER_BYTES, snapshot, title};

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

/// A name that no test makes, in a folder that the title folder does not have.
const NEW: &str = r"retax-files-test-absent\retax-files-test-new";
/// The two files that a scratch folder starts with.
const SOURCE: &str = "retax-files-test-source.bin";
const TARGET: &str = "retax-files-test-target.bin";

type CreateDirectory = unsafe extern "system" fn(*const u16, *const SECURITY_ATTRIBUTES) -> i32;
/// The shape of `DeleteFileW` and of `RemoveDirectoryW`.
type Remove = unsafe extern "system" fn(*const u16) -> i32;
type SetAttributes = unsafe extern "system" fn(*const u16, u32) -> i32;
type Move = unsafe extern "system" fn(*const u16, *const u16, u32) -> i32;

/// `name` on the drive, spelled the ways that `route` maps to the title folder.
fn spellings(name: &str) -> [String; 5] {
    [
        format!(r"G:\{name}"),
        format!("g:/{name}"),
        format!(r"\\?\G:\{name}"),
        format!(r"\\?\g:/{name}"),
        format!(r"G:\..\{name}"),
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
    for path in spellings(DATA) {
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

#[test]
fn create_directory_w_is_refused_on_the_drive() {
    let before = snapshot(title());
    for path in spellings(NEW) {
        let name = wide(&path);
        // SAFETY: `name` ends with a NUL, and the security attributes are null.
        let got = with_error(|| unsafe { create_directory_w(name.as_ptr(), null()) });
        assert_eq!(got, (0, ERROR_ACCESS_DENIED), "{path}");
    }
    assert_eq!(snapshot(title()), before);
}

#[test]
fn delete_file_w_is_refused_on_the_drive() {
    let before = snapshot(title());
    for path in spellings(DATA) {
        let name = wide(&path);
        // SAFETY: `name` ends with a NUL.
        let got = with_error(|| unsafe { delete_file_w(name.as_ptr()) });
        assert_eq!(got, (0, ERROR_ACCESS_DENIED), "{path}");
    }
    assert_eq!(snapshot(title()), before);
}

#[test]
fn remove_directory_w_is_refused_on_the_drive() {
    let before = snapshot(title());
    for path in spellings(EMPTY) {
        let name = wide(&path);
        // SAFETY: `name` ends with a NUL.
        let got = with_error(|| unsafe { remove_directory_w(name.as_ptr()) });
        assert_eq!(got, (0, ERROR_ACCESS_DENIED), "{path}");
    }
    assert_eq!(snapshot(title()), before);
}

#[test]
fn set_file_attributes_w_is_refused_on_the_drive() {
    let before = snapshot(title());
    for path in spellings(DATA) {
        let name = wide(&path);
        let got = with_error(|| {
            // SAFETY: `name` ends with a NUL.
            unsafe { set_file_attributes_w(name.as_ptr(), FILE_ATTRIBUTE_HIDDEN) }
        });
        assert_eq!(got, (0, ERROR_ACCESS_DENIED), "{path}");
    }
    assert_eq!(snapshot(title()), before);
}

/// What `move_file_ex_w` returns, and the last error.
fn moves(existing: *const u16, new: *const u16, flags: u32) -> (i32, u32) {
    // SAFETY: each name is null or ends with a NUL.
    with_error(|| unsafe { move_file_ex_w(existing, new, flags) })
}

#[test]
fn move_file_ex_w_refuses_a_source_on_the_drive() {
    let before = snapshot(title());
    let target = scratch("moved-from-the-drive").join(TARGET);
    let new = name_of(&target);
    for path in spellings(DATA) {
        let existing = wide(&path);
        for flags in [0, MOVEFILE_REPLACE_EXISTING, MOVEFILE_COPY_ALLOWED] {
            assert_eq!(
                moves(existing.as_ptr(), new.as_ptr(), flags),
                (0, ERROR_ACCESS_DENIED),
                "{path} with flags {flags}"
            );
        }
    }
    assert!(!target.exists());
    assert_eq!(snapshot(title()), before);
}

#[test]
fn move_file_ex_w_refuses_a_destination_on_the_drive() {
    let before = snapshot(title());
    let source = scratch("moved-to-the-drive").join(SOURCE);
    fs::write(&source, DATA_BYTES).expect("write the source file");
    let existing = name_of(&source);
    for path in spellings(NEW) {
        let new = wide(&path);
        for flags in [0, MOVEFILE_REPLACE_EXISTING, MOVEFILE_COPY_ALLOWED] {
            assert_eq!(
                moves(existing.as_ptr(), new.as_ptr(), flags),
                (0, ERROR_ACCESS_DENIED),
                "{path} with flags {flags}"
            );
        }
    }
    assert!(source.exists());
    assert_eq!(snapshot(title()), before);
}

/// With no new name, this move deletes the file at the next start of Windows. Windows refuses it to a user who is not
/// an administrator with the same error, so for such a user this test cannot tell who refused.
#[test]
fn move_file_ex_w_refuses_a_delayed_delete_on_the_drive() {
    let before = snapshot(title());
    for path in spellings(DATA) {
        let existing = wide(&path);
        assert_eq!(
            moves(existing.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT),
            (0, ERROR_ACCESS_DENIED),
            "{path}"
        );
    }
    assert_eq!(snapshot(title()), before);
}

/// A new, empty folder `name` beside the title folder.
fn scratch(name: &str) -> PathBuf {
    let folder = title().with_file_name(name);
    fs::create_dir(&folder).expect("create a scratch folder");
    folder
}

fn name_of(path: &Path) -> Vec<u16> {
    wide(path.to_str().expect("test paths are UTF-8"))
}

/// Makes the same `calls` with `stand_in` in one scratch folder and with `windows` in its twin, which start with the
/// same files. Each pair of calls must return the same and leave the same last error, and the folders must hold the same
/// afterwards. Returns whether each call succeeded.
fn twins<F: Copy>(
    test: &str,
    stand_in: F,
    windows: F,
    calls: impl Fn(F, &Path) -> Vec<(i32, u32)>,
) -> Vec<bool> {
    let run = |function: F, side: &str| {
        let folder = scratch(&format!("{test}-{side}"));
        fs::write(folder.join(SOURCE), DATA_BYTES).expect("write the source file");
        fs::write(folder.join(TARGET), INNER_BYTES).expect("write the target file");
        let results = calls(function, &folder);
        (results, snapshot(&folder))
    };
    let expected = run(windows, "windows");
    assert_eq!(run(stand_in, "stand-in"), expected);
    expected.0.iter().map(|&(result, _)| result != 0).collect()
}

#[test]
fn create_directory_w_outside_the_drive_is_the_windows_function() {
    // A real security attributes, with no descriptor, which the stand-in passes to Windows unread.
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>().try_into().unwrap(),
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 0,
    };
    let succeeded = twins::<CreateDirectory>(
        "create-directory",
        create_directory_w,
        CreateDirectoryW,
        |create, folder| {
            let call = |name: *const u16, security: *const SECURITY_ATTRIBUTES| {
                // SAFETY: `name` is null or ends with a NUL, and `security` is null or points to a live one.
                with_error(|| unsafe { create(name, security) })
            };
            let new = name_of(&folder.join("retax-files-test-new"));
            let other = name_of(&folder.join("retax-files-test-other"));
            vec![
                call(new.as_ptr(), null()),
                call(new.as_ptr(), null()),
                call(other.as_ptr(), &raw const security),
                call(name_of(&folder.join(SOURCE)).as_ptr(), null()),
                call(name_of(&folder.join(NEW)).as_ptr(), null()),
                call(null(), null()),
            ]
        },
    );
    assert_eq!(succeeded, [true, false, true, false, false, false]);
}

/// What `remove` gives for the file or folder `name`, twice, then for the other kind and for no name.
fn removes(remove: Remove, folder: &Path, name: &str, other_kind: &str) -> Vec<(i32, u32)> {
    fs::create_dir(folder.join(EMPTY)).expect("create the empty folder");
    let name = name_of(&folder.join(name));
    let other = name_of(&folder.join(other_kind));
    [name.as_ptr(), name.as_ptr(), other.as_ptr(), null()]
        .map(|name| {
            // SAFETY: `name` is null or ends with a NUL.
            with_error(|| unsafe { remove(name) })
        })
        .to_vec()
}

#[test]
fn delete_file_w_outside_the_drive_is_the_windows_function() {
    let succeeded = twins::<Remove>(
        "delete-file",
        delete_file_w,
        DeleteFileW,
        |delete, folder| removes(delete, folder, SOURCE, EMPTY),
    );
    assert_eq!(succeeded, [true, false, false, false]);
}

#[test]
fn remove_directory_w_outside_the_drive_is_the_windows_function() {
    let succeeded = twins::<Remove>(
        "remove-directory",
        remove_directory_w,
        RemoveDirectoryW,
        |remove, folder| removes(remove, folder, EMPTY, SOURCE),
    );
    assert_eq!(succeeded, [true, false, false, false]);
}

#[test]
fn set_file_attributes_w_outside_the_drive_is_the_windows_function() {
    let succeeded = twins::<SetAttributes>(
        "set-file-attributes",
        set_file_attributes_w,
        SetFileAttributesW,
        |set, folder| {
            let source = name_of(&folder.join(SOURCE));
            let missing = name_of(&folder.join(NEW));
            [source.as_ptr(), missing.as_ptr(), null()]
                .map(|name| {
                    // SAFETY: `name` is null or ends with a NUL.
                    with_error(|| unsafe { set(name, FILE_ATTRIBUTE_HIDDEN) })
                })
                .to_vec()
        },
    );
    assert_eq!(succeeded, [true, false, false]);
}

#[test]
fn move_file_ex_w_outside_the_drive_is_the_windows_function() {
    let succeeded = twins::<Move>(
        "move-file",
        move_file_ex_w,
        MoveFileExW,
        |move_file, folder| {
            let source = name_of(&folder.join(SOURCE));
            let target = name_of(&folder.join(TARGET));
            let call = |existing: *const u16, new: *const u16, flags: u32| {
                // SAFETY: each name is null or ends with a NUL.
                with_error(|| unsafe { move_file(existing, new, flags) })
            };
            vec![
                call(source.as_ptr(), target.as_ptr(), 0),
                call(source.as_ptr(), target.as_ptr(), MOVEFILE_REPLACE_EXISTING),
                call(source.as_ptr(), target.as_ptr(), MOVEFILE_REPLACE_EXISTING),
                call(target.as_ptr(), null(), 0),
                call(null(), source.as_ptr(), 0),
            ]
        },
    );
    assert_eq!(succeeded, [false, true, false, false, false]);
}
