//! The title drive `G:` of a console, for Windows x64. A title finds the files of its package there, and under retax they
//! are the files of the program's folder. `route` is the rule that says which paths are on the drive, and where in the
//! folder each one is. `install` names the folder, and the stand-ins answer the program's calls to the file functions: a
//! path on the drive leads into the folder, and a call that could write there is refused; any other path reaches
//! Windows, or the C runtime of Windows, unchanged.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

mod crt;
mod kernel;
mod path;

use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{GetLastError, SetLastError};

pub use crt::{fopen, remove, wfopen, wstat64};
pub use kernel::{
    create_directory_w, create_file_w, delete_file_w, find_first_file_w, get_disk_free_space_ex_w,
    get_file_attributes_a, get_file_attributes_ex_w, get_file_attributes_w, move_file_ex_w,
    re_open_file, remove_directory_w, set_file_attributes_w,
};
pub use path::{Route, route};

/// The program's folder, as `route` wants it.
static FOLDER: OnceLock<Vec<u16>> = OnceLock::new();

/// The program's folder in the NT namespace, as `re_open_file` compares the handles with it. It is set before
/// `FOLDER`, so a folder that is set always has its real path.
static REAL_FOLDER: OnceLock<Vec<u16>> = OnceLock::new();

/// Makes `folder` the title drive of this process.
///
/// # Errors
///
/// If `folder` cannot be made absolute or its path cannot be read, the C runtime functions cannot be resolved, or the
/// drive already has a folder.
pub fn install(folder: &Path) -> Result<(), String> {
    let absolute = std::path::absolute(folder)
        .map_err(|err| format!("cannot find the full path of the folder: {err}"))?;
    let mut folder: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    let real = kernel::real_folder(&folder)?;
    // The root of a drive ends with a `\`, and `route` adds its own.
    folder.pop_if(|unit| *unit == u16::from(b'\\'));
    // Before the folder is set, so that a drive with a folder always has its functions.
    crt::load()?;
    REAL_FOLDER
        .set(real)
        .map_err(|_| "the title drive already has a folder".to_string())?;
    FOLDER
        .set(folder)
        .map_err(|_| "the title drive already has a folder".to_string())
}

/// The file functions that retax answers, each with the library that a program imports it from, its name and the address
/// of its stand-in. Each function of `api-ms-win-core-file-l1-1-0.dll`, and `MoveFileExW` and `ReOpenFile` of
/// `api-ms-win-core-file-l2-1-0.dll`, is also answered under `kernel32.dll`, which programs' DLLs import from.
#[must_use]
pub fn functions() -> Vec<(&'static str, &'static str, usize)> {
    const CORE_FILE_L1: &str = "api-ms-win-core-file-l1-1-0.dll";
    const CORE_FILE_L2: &str = "api-ms-win-core-file-l2-1-0.dll";
    const KERNEL32: &str = "kernel32.dll";
    const CRT_STDIO: &str = "api-ms-win-crt-stdio-l1-1-0.dll";
    const CRT_FILESYSTEM: &str = "api-ms-win-crt-filesystem-l1-1-0.dll";
    let file_l1 = [
        ("CreateFileW", create_file_w as *const () as usize),
        ("CreateDirectoryW", create_directory_w as *const () as usize),
        ("DeleteFileW", delete_file_w as *const () as usize),
        ("FindFirstFileW", find_first_file_w as *const () as usize),
        (
            "GetDiskFreeSpaceExW",
            get_disk_free_space_ex_w as *const () as usize,
        ),
        (
            "GetFileAttributesA",
            get_file_attributes_a as *const () as usize,
        ),
        (
            "GetFileAttributesW",
            get_file_attributes_w as *const () as usize,
        ),
        (
            "GetFileAttributesExW",
            get_file_attributes_ex_w as *const () as usize,
        ),
        ("RemoveDirectoryW", remove_directory_w as *const () as usize),
        (
            "SetFileAttributesW",
            set_file_attributes_w as *const () as usize,
        ),
    ];
    let move_file = move_file_ex_w as *const () as usize;
    let reopen_file = re_open_file as *const () as usize;
    let mut rows = Vec::with_capacity(28);
    for (name, address) in file_l1 {
        rows.push((CORE_FILE_L1, name, address));
        rows.push((KERNEL32, name, address));
    }
    rows.push((CORE_FILE_L2, "MoveFileExW", move_file));
    rows.push((KERNEL32, "MoveFileExW", move_file));
    rows.push((CORE_FILE_L2, "ReOpenFile", reopen_file));
    rows.push((KERNEL32, "ReOpenFile", reopen_file));
    rows.push((CRT_STDIO, "fopen", fopen as *const () as usize));
    rows.push((CRT_STDIO, "_wfopen", wfopen as *const () as usize));
    rows.push((CRT_FILESYSTEM, "_wstat64", wstat64 as *const () as usize));
    rows.push((CRT_FILESYSTEM, "remove", remove as *const () as usize));
    rows
}

/// The folder of the title drive, once `install` has named it.
fn title_folder() -> Option<&'static [u16]> {
    FOLDER.get().map(Vec::as_slice)
}

/// The folder of the title drive in the NT namespace, once `install` has named it.
fn real_title_folder() -> Option<&'static [u16]> {
    REAL_FOLDER.get().map(Vec::as_slice)
}

/// Calls `call` with the path `mapped`, and leaves the last error that `call` left.
fn call_mapped<T>(mapped: Vec<u16>, call: impl FnOnce(*const u16) -> T) -> T {
    let result = call(mapped.as_ptr());
    // SAFETY: GetLastError reads the calling thread's error.
    let error = unsafe { GetLastError() };
    // Freeing the path may change the error.
    drop(mapped);
    // SAFETY: SetLastError writes the calling thread's error.
    unsafe { SetLastError(error) };
    result
}
