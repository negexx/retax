//! The stand-ins of the Windows file functions, each with the signature of the function it answers. A call with a path
//! that is not on the title drive is that function: nothing runs between the call and the return, so the result and the
//! last error are the ones it left. A call with a path on the drive is made on the title folder, or refused.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GENERIC_READ, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    MAX_PATH, SetLastError, TRUE,
};
use windows_sys::Win32::Globalization::{
    CP_ACP, CP_OEMCP, CSTR_EQUAL, CompareStringOrdinal, MB_ERR_INVALID_CHARS, MultiByteToWideChar,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    AreFileApisANSI, CreateDirectoryW, CreateFileW, DeleteFileW, FILE_CREATION_DISPOSITION,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_READ_EA, FILE_SHARE_DELETE,
    FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, FindFirstFileW,
    GET_FILEEX_INFO_LEVELS, GetDiskFreeSpaceExW, GetFileAttributesA, GetFileAttributesExW,
    GetFileAttributesW, GetFileType, GetFinalPathNameByHandleW, INVALID_FILE_ATTRIBUTES,
    MOVE_FILE_FLAGS, MoveFileExW, OPEN_EXISTING, READ_CONTROL, ReOpenFile, RemoveDirectoryW,
    SYNCHRONIZE, SetFileAttributesW, VOLUME_NAME_NT, WIN32_FIND_DATAW,
};

use crate::path::{Route, on_title_drive, on_title_drive_narrow, route};
use crate::{call_mapped, title_folder};

const BACKSLASH: u16 = b'\\' as u16;

/// The access rights with which a file on the drive can be opened.
const READ_RIGHTS: u32 = GENERIC_READ
    | FILE_READ_DATA
    | FILE_READ_ATTRIBUTES
    | FILE_READ_EA
    | READ_CONTROL
    | SYNCHRONIZE;

/// `CreateFileW`. On the title drive it only opens an existing file to read it: the file is not shared for writing or
/// deleting, and no folder is opened. The open always takes the right to read the data, because Windows holds another
/// open, `ReOpenFile` included, to the share mode only of a handle that has a right to the data.
///
/// # Safety
///
/// The arguments must be what `CreateFileW` accepts.
pub unsafe extern "system" fn create_file_w(
    name: *const u16,
    access: u32,
    share: FILE_SHARE_MODE,
    security: *const SECURITY_ATTRIBUTES,
    disposition: FILE_CREATION_DISPOSITION,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
    template: HANDLE,
) -> HANDLE {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { CreateFileW(name, access, share, security, disposition, flags, template) };
    }
    if access & !READ_RIGHTS != 0
        || disposition != OPEN_EXISTING
        || flags & FILE_FLAG_DELETE_ON_CLOSE != 0
    {
        return refuse(INVALID_HANDLE_VALUE);
    }
    // SAFETY: `name` ends with a NUL, as a name on the drive does.
    let Some(mapped) = (unsafe { map(name) }) else {
        return refuse(INVALID_HANDLE_VALUE);
    };
    call_mapped(mapped, |mapped| {
        // SAFETY: `mapped` ends with a NUL, and the other arguments are the caller's, with the right to read the data
        // and fewer rights to share.
        unsafe {
            CreateFileW(
                mapped,
                access | FILE_READ_DATA,
                share & FILE_SHARE_READ,
                security,
                disposition,
                flags & !FILE_FLAG_BACKUP_SEMANTICS,
                template,
            )
        }
    })
}

/// `FindFirstFileW`.
///
/// # Safety
///
/// The arguments must be what `FindFirstFileW` accepts.
pub unsafe extern "system" fn find_first_file_w(
    name: *const u16,
    data: *mut WIN32_FIND_DATAW,
) -> HANDLE {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { FindFirstFileW(name, data) };
    }
    // SAFETY: `name` ends with a NUL, as a name on the drive does.
    let Some(mapped) = (unsafe { map(name) }) else {
        return refuse(INVALID_HANDLE_VALUE);
    };
    // SAFETY: `mapped` ends with a NUL, and `data` is the caller's.
    call_mapped(mapped, |mapped| unsafe { FindFirstFileW(mapped, data) })
}

/// `GetDiskFreeSpaceExW`.
///
/// # Safety
///
/// The arguments must be what `GetDiskFreeSpaceExW` accepts.
pub unsafe extern "system" fn get_disk_free_space_ex_w(
    name: *const u16,
    available: *mut u64,
    total: *mut u64,
    free: *mut u64,
) -> i32 {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { GetDiskFreeSpaceExW(name, available, total, free) };
    }
    // SAFETY: `name` ends with a NUL, as a name on the drive does.
    let Some(mapped) = (unsafe { map(name) }) else {
        return refuse(0);
    };
    call_mapped(mapped, |mapped| {
        // SAFETY: `mapped` ends with a NUL, and the other pointers are the caller's.
        unsafe { GetDiskFreeSpaceExW(mapped, available, total, free) }
    })
}

/// `GetFileAttributesA`. A path on the title drive is widened with the code page of the file functions.
///
/// # Safety
///
/// `name` must be what `GetFileAttributesA` accepts.
#[must_use]
pub unsafe extern "system" fn get_file_attributes_a(name: *const u8) -> u32 {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive_narrow(name) } {
        // SAFETY: the caller's argument is what the function accepts.
        return unsafe { GetFileAttributesA(name) };
    }
    // SAFETY: `name` ends with a NUL, as a name on the drive does.
    let Some(wide) = (unsafe { widen(name) }) else {
        return refuse(INVALID_FILE_ATTRIBUTES);
    };
    // SAFETY: `wide` ends with a NUL.
    call_mapped(wide, |wide| unsafe { get_file_attributes_w(wide) })
}

/// `GetFileAttributesW`.
///
/// # Safety
///
/// `name` must be what `GetFileAttributesW` accepts.
#[must_use]
pub unsafe extern "system" fn get_file_attributes_w(name: *const u16) -> u32 {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's argument is what the function accepts.
        return unsafe { GetFileAttributesW(name) };
    }
    // SAFETY: `name` ends with a NUL, as a name on the drive does.
    let Some(mapped) = (unsafe { map(name) }) else {
        return refuse(INVALID_FILE_ATTRIBUTES);
    };
    // SAFETY: `mapped` ends with a NUL.
    call_mapped(mapped, |mapped| unsafe { GetFileAttributesW(mapped) })
}

/// `GetFileAttributesExW`.
///
/// # Safety
///
/// The arguments must be what `GetFileAttributesExW` accepts.
pub unsafe extern "system" fn get_file_attributes_ex_w(
    name: *const u16,
    level: GET_FILEEX_INFO_LEVELS,
    information: *mut c_void,
) -> i32 {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { GetFileAttributesExW(name, level, information) };
    }
    // SAFETY: `name` ends with a NUL, as a name on the drive does.
    let Some(mapped) = (unsafe { map(name) }) else {
        return refuse(0);
    };
    call_mapped(mapped, |mapped| {
        // SAFETY: `mapped` ends with a NUL, and `information` is the caller's, for `level`.
        unsafe { GetFileAttributesExW(mapped, level, information) }
    })
}

/// `CreateDirectoryW`. No folder is made on the title drive.
///
/// # Safety
///
/// The arguments must be what `CreateDirectoryW` accepts.
#[must_use]
pub unsafe extern "system" fn create_directory_w(
    name: *const u16,
    security: *const SECURITY_ATTRIBUTES,
) -> i32 {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { CreateDirectoryW(name, security) };
    }
    refuse(0)
}

/// `DeleteFileW`. No file on the title drive is deleted.
///
/// # Safety
///
/// `name` must be what `DeleteFileW` accepts.
#[must_use]
pub unsafe extern "system" fn delete_file_w(name: *const u16) -> i32 {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's argument is what the function accepts.
        return unsafe { DeleteFileW(name) };
    }
    refuse(0)
}

/// `RemoveDirectoryW`. No folder on the title drive is removed.
///
/// # Safety
///
/// `name` must be what `RemoveDirectoryW` accepts.
#[must_use]
pub unsafe extern "system" fn remove_directory_w(name: *const u16) -> i32 {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's argument is what the function accepts.
        return unsafe { RemoveDirectoryW(name) };
    }
    refuse(0)
}

/// `SetFileAttributesW`. No attribute on the title drive is changed.
///
/// # Safety
///
/// `name` must be what `SetFileAttributesW` accepts.
#[must_use]
pub unsafe extern "system" fn set_file_attributes_w(
    name: *const u16,
    attributes: FILE_FLAGS_AND_ATTRIBUTES,
) -> i32 {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { SetFileAttributesW(name, attributes) };
    }
    refuse(0)
}

/// `MoveFileExW`. Nothing is moved from or to the title drive.
///
/// # Safety
///
/// The arguments must be what `MoveFileExW` accepts.
#[must_use]
pub unsafe extern "system" fn move_file_ex_w(
    existing: *const u16,
    new: *const u16,
    flags: MOVE_FILE_FLAGS,
) -> i32 {
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    let from_drive = unsafe { on_title_drive(existing) };
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    let to_drive = unsafe { on_title_drive(new) };
    if !from_drive && !to_drive {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { MoveFileExW(existing, new, flags) };
    }
    refuse(0)
}

/// `ReOpenFile`. A reopen that asks for no more than the rights that `CreateFileW` gives on the drive, with no delete
/// on close, is Windows' own. Any other reopen of a disk file in the title folder is refused, and so is one whose path
/// cannot be read. Otherwise the call reaches Windows unchanged, and the last error is Windows' own.
///
/// # Safety
///
/// The arguments must be what `ReOpenFile` accepts.
pub unsafe extern "system" fn re_open_file(
    original: HANDLE,
    access: u32,
    share: FILE_SHARE_MODE,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
) -> HANDLE {
    let may_write = access & !READ_RIGHTS != 0 || flags & FILE_FLAG_DELETE_ON_CLOSE != 0;
    if let Some(folder) = crate::real_title_folder().filter(|_| may_write) {
        // SAFETY: GetLastError reads the calling thread's error.
        let error = unsafe { GetLastError() };
        let inside = in_folder(original, folder);
        // SAFETY: SetLastError writes the calling thread's error.
        unsafe { SetLastError(error) };
        if inside {
            return refuse(INVALID_HANDLE_VALUE);
        }
    }
    // SAFETY: the caller's arguments are what the function accepts. This call is the last action, so the last error it
    // leaves is the one that Windows gives.
    unsafe { ReOpenFile(original, access, share, flags) }
}

/// Whether `handle` is a disk file in the folder `folder`, or a disk file whose path cannot be read. A handle of
/// another kind, such as a pipe, or one that is not open, is not.
fn in_folder(handle: HANDLE, folder: &[u16]) -> bool {
    // SAFETY: GetFileType reads the handle, and gives `FILE_TYPE_UNKNOWN` for one that is not open.
    if unsafe { GetFileType(handle) } != FILE_TYPE_DISK {
        return false;
    }
    match final_path(handle) {
        Some(path) => is_inside(&path, folder),
        None => true,
    }
}

/// The path of `handle` in the NT namespace, normalized, with its volume. When the buffer is too short, Windows gives
/// the length the path needs, and the call is made again with that size, so a long path is not cut short.
fn final_path(handle: HANDLE) -> Option<Vec<u16>> {
    let flags = FILE_NAME_NORMALIZED | VOLUME_NAME_NT;
    let mut path = vec![0; usize::try_from(MAX_PATH).ok()?];
    loop {
        let size = u32::try_from(path.len()).ok()?;
        // SAFETY: `path` has `size` units, which the call writes, including its NUL.
        let length = unsafe { GetFinalPathNameByHandleW(handle, path.as_mut_ptr(), size, flags) };
        if length == 0 {
            return None;
        }
        let length = usize::try_from(length).ok()?;
        if length < path.len() {
            path.truncate(length);
            return Some(path);
        }
        // Too short: `length` is the size of the whole path, with its NUL.
        path.resize(length, 0);
    }
}

/// Whether the NT path `path` is inside the NT path `folder`, which has no `\` at its end: `path` goes on past `folder`
/// with a `\`. The folder's own path is not inside it.
fn is_inside(path: &[u16], folder: &[u16]) -> bool {
    let prefix = [folder, &[BACKSLASH]].concat();
    path.get(..prefix.len())
        .is_some_and(|head| equal_ignoring_case(head, &prefix))
}

/// Whether `a` and `b` are the same text, ignoring case as `CompareStringOrdinal` does. NTFS folds case with its own
/// table, which may differ from this for some characters outside ASCII.
fn equal_ignoring_case(a: &[u16], b: &[u16]) -> bool {
    let (Ok(a_length), Ok(b_length)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        // Too long to compare: taken as the same, which refuses.
        return true;
    };
    // SAFETY: each text has as many units as its length says, and the call only reads them.
    unsafe { CompareStringOrdinal(a.as_ptr(), a_length, b.as_ptr(), b_length, TRUE) == CSTR_EQUAL }
}

/// The path of the folder `folder` in the NT namespace, without a `\` at its end. The folder is opened with no access
/// right, and with backup semantics, which `CreateFileW` needs to open a folder. The handle is closed again.
///
/// # Errors
///
/// If the folder cannot be opened, or its path cannot be read.
pub(crate) fn real_folder(folder: &[u16]) -> Result<Vec<u16>, String> {
    let name = [folder, &[0]].concat();
    // SAFETY: `name` ends with a NUL, and the security pointer and the template are null, which the call accepts.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err("cannot open the folder to find its path".to_string());
    }
    let path = final_path(handle);
    // SAFETY: `handle` is open, and this closes it once.
    _ = unsafe { CloseHandle(handle) };
    let mut path = path.ok_or_else(|| "cannot find the path of the folder".to_string())?;
    // The root of a drive has a `\` at its end, which `is_inside` adds to the folder.
    path.pop_if(|unit| *unit == BACKSLASH);
    Ok(path)
}

/// Fails a call as a read-only drive does: `failure`, with `ERROR_ACCESS_DENIED` as the last error.
fn refuse<T>(failure: T) -> T {
    // SAFETY: SetLastError writes the calling thread's error.
    unsafe { SetLastError(ERROR_ACCESS_DENIED) };
    failure
}

/// The path in the title folder of `name`, a path on the drive. None if the call must be refused.
///
/// # Safety
///
/// `name` must end with a NUL.
pub(crate) unsafe fn map(name: *const u16) -> Option<Vec<u16>> {
    let folder = title_folder()?;
    // SAFETY: `name` ends with a NUL.
    let path = unsafe { units(name) };
    match route(&path, folder) {
        Route::Title(mapped) => Some(mapped),
        Route::Windows | Route::Refused => None,
    }
}

/// The units of `text` before its NUL. A null `text` has none.
///
/// # Safety
///
/// `text` must be null, or end with a NUL.
pub(crate) unsafe fn units(text: *const u16) -> Vec<u16> {
    let mut units = Vec::new();
    while !text.is_null() {
        // SAFETY: no NUL came before this unit, so the caller says that it is there. The read does not assume
        // alignment.
        let unit = unsafe { text.wrapping_add(units.len()).read_unaligned() };
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    units
}

/// `name` in UTF-16 with its NUL, read in the code page of the file functions. None if it is not text in that page.
///
/// # Safety
///
/// `name` must end with a NUL.
unsafe fn widen(name: *const u8) -> Option<Vec<u16>> {
    // SAFETY: AreFileApisANSI only reads the process's setting.
    let code_page = if unsafe { AreFileApisANSI() } != 0 {
        CP_ACP
    } else {
        CP_OEMCP
    };
    // SAFETY: `name` ends with a NUL.
    unsafe { widen_in(name, code_page) }
}

/// `name` in UTF-16 with its NUL, read in `code_page`. None if it is not text in that page.
///
/// # Safety
///
/// `name` must end with a NUL.
pub(crate) unsafe fn widen_in(name: *const u8, code_page: u32) -> Option<Vec<u16>> {
    // SAFETY: `name` ends with a NUL, which the length -1 says, and a null buffer of length 0 asks for the size.
    let size =
        unsafe { MultiByteToWideChar(code_page, MB_ERR_INVALID_CHARS, name, -1, null_mut(), 0) };
    let mut wide = vec![0; usize::try_from(size).ok()?];
    // SAFETY: `name` ends with a NUL, and `wide` has room for `size` units.
    let written = unsafe {
        MultiByteToWideChar(
            code_page,
            MB_ERR_INVALID_CHARS,
            name,
            -1,
            wide.as_mut_ptr(),
            size,
        )
    };
    // A failure gives 0.
    (written > 0).then_some(wide)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::{env, fs};

    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    /// A path is inside the folder when it goes on past the folder with a `\`, in any case. A sibling whose name starts
    /// with the folder's name is not inside it, and neither is the folder itself.
    #[test]
    fn a_path_is_inside_the_folder_only_below_it() {
        let folder = wide(r"\Device\HarddiskVolume3\data\title");
        for (path, inside) in [
            (r"\Device\HarddiskVolume3\data\title\file.bin", true),
            (r"\Device\HarddiskVolume3\data\TITLE\sub\file.bin", true),
            (
                r"\Device\HarddiskVolume3\data\title-sibling\file.bin",
                false,
            ),
            (r"\Device\HarddiskVolume3\data\title", false),
            (r"\Device\HarddiskVolume3\data\titl", false),
            (r"\Device\HarddiskVolume3\data\other\title\file.bin", false),
            (r"\Device\HarddiskVolume3\data", false),
        ] {
            assert_eq!(is_inside(&wide(path), &folder), inside, "{path}");
        }
    }

    /// The path of a file that is deeper than `MAX_PATH` is given whole, not cut short.
    #[test]
    fn a_long_path_is_given_whole() {
        fn verbatim(path: &Path) -> String {
            format!(r"\\?\{}", path.display())
        }
        let root = env::temp_dir().join(format!("retax-files-kernel-{}", std::process::id()));
        let mut deep = root.clone();
        for _ in 0..16 {
            deep.push("abcdefghijklmnopqrst");
        }
        let file = deep.join("long-name.bin");
        _ = fs::remove_dir_all(verbatim(&root));
        fs::create_dir_all(verbatim(&deep)).expect("create the deep folder");
        fs::write(verbatim(&file), b"long").expect("write the deep file");
        let name: Vec<u16> = verbatim(&file).encode_utf16().chain([0]).collect();
        // SAFETY: `name` ends with a NUL, and the security pointer and the template are null, which the call accepts.
        let handle = unsafe {
            CreateFileW(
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
        let path = final_path(handle);
        // SAFETY: `handle` is open, and this closes it once.
        _ = unsafe { CloseHandle(handle) };
        _ = fs::remove_dir_all(verbatim(&root));
        let text = String::from_utf16(&path.expect("the path is given")).expect("the path is text");
        assert!(
            text.len() > 260 && text.ends_with(r"\long-name.bin"),
            "{text}"
        );
    }
}
