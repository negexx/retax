//! The title drive `G:`, end to end. The program reads the files of its own folder through `G:` with each covered
//! reading function, then calls each covered writing function on `G:`, which must refuse. It returns `PASS` when all its
//! checks pass, and the number of its first failed check otherwise.
//!
//! So that a refusal that did not work would harm nothing on a real `G:` drive, every create targets a folder that does
//! not exist, and every delete, change or move names a `retax-files-test-` file.

#![no_std]
#![no_main]

use core::ffi::{c_char, c_void};
use core::mem::MaybeUninit;
use core::ptr::{null, null_mut, read_volatile};

#[path = "../common.rs"]
#[allow(dead_code, reason = "each program uses only part of the shared module")]
mod common;

use common::PASS;

// The Windows file functions. The signatures are those of Microsoft's documentation of each function.
#[link(name = "api-ms-win-core-file-l1-1-0", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    fn CreateDirectoryW(name: *const u16, security: *const c_void) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn FindFirstFileW(name: *const u16, data: *mut FindData) -> *mut c_void;
    fn FindNextFileW(find: *mut c_void, data: *mut FindData) -> i32;
    fn FindClose(find: *mut c_void) -> i32;
    fn GetDiskFreeSpaceExW(
        name: *const u16,
        available: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
    fn GetFileAttributesA(name: *const u8) -> u32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetFileAttributesExW(name: *const u16, level: i32, information: *mut c_void) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn SetFileAttributesW(name: *const u16, attributes: u32) -> i32;
    fn ReadFile(
        file: *mut c_void,
        buffer: *mut u8,
        size: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

#[link(name = "api-ms-win-core-file-l2-1-0", kind = "raw-dylib")]
unsafe extern "system" {
    fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    fn ReOpenFile(file: *mut c_void, access: u32, share: u32, flags: u32) -> *mut c_void;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetLastError() -> u32;
}

// The C runtime functions. The signatures are those of Microsoft's documentation of each function.
#[link(name = "api-ms-win-crt-stdio-l1-1-0", kind = "raw-dylib")]
unsafe extern "C" {
    fn fopen(name: *const c_char, mode: *const c_char) -> *mut c_void;
    fn _wfopen(name: *const u16, mode: *const u16) -> *mut c_void;
    fn fread(buffer: *mut u8, size: usize, count: usize, stream: *mut c_void) -> usize;
    fn fclose(stream: *mut c_void) -> i32;
}

#[link(name = "api-ms-win-crt-runtime-l1-1-0", kind = "raw-dylib")]
unsafe extern "C" {
    fn _errno() -> *mut i32;
}

#[link(name = "api-ms-win-crt-filesystem-l1-1-0", kind = "raw-dylib")]
unsafe extern "C" {
    fn _wstat64(name: *const u16, buffer: *mut c_void) -> i32;
    fn remove(name: *const c_char) -> i32;
}

/// `WIN32_FIND_DATAW`.
#[repr(C)]
struct FindData {
    attributes: u32,
    times: [u32; 6],
    size_high: u32,
    size_low: u32,
    reserved: [u32; 2],
    name: [u16; 260],
    alternate: [u16; 14],
}

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 1;
/// Read, write and delete shared, which `ReOpenFile` is given for a reopen.
const SHARE_ALL: u32 = 7;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
const CREATE_NEW: u32 = 1;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_READONLY: u32 = 1;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const EACCES: i32 = 13;

/// What the data file of the title folder holds. The file of this name beside the folder holds other bytes, of another
/// length.
const DATA_BYTES: &[u8] = b"the data of the title";

macro_rules! data {
    () => {
        "retax-files-test-data.bin"
    };
}
macro_rules! inner {
    () => {
        "retax-files-test-inner.bin"
    };
}
/// A folder that is not there, so that nothing can be made in it.
macro_rules! absent {
    () => {
        r"G:\retax-files-test-absent\retax-files-test-new"
    };
}

/// The text in UTF-16, ending in a zero, made when the program is built.
macro_rules! wide {
    ($($part:expr),+) => {{
        const TEXT: &str = concat!($($part),+);
        static UNITS: [u16; TEXT.len() + 1] = widen(TEXT);
        UNITS.as_ptr()
    }};
}
/// The text in bytes, ending in a zero.
macro_rules! narrow {
    ($($part:expr),+) => {
        concat!($($part),+, "\0").as_ptr()
    };
}
/// A path of the title folder through the title drive, in each spelling: both slash directions, either letter case and
/// the long-path prefix.
macro_rules! spellings {
    ($kind:ident, $name:expr) => {
        [
            $kind!(r"G:\", $name),
            $kind!("g:/", $name),
            $kind!(r"\\?\G:\", $name),
        ]
    };
}

/// The units of `text`, which is ASCII, and a zero. `N` is the length of `text` and one more.
const fn widen<const N: usize>(text: &str) -> [u16; N] {
    let mut units = [0; N];
    let mut from = text.as_bytes();
    let mut to: &mut [u16] = &mut units;
    while let ([byte, bytes @ ..], [unit, rest @ ..]) = (from, to) {
        *unit = *byte as u16;
        from = bytes;
        to = rest;
    }
    units
}

/// Whether the `len` bytes read into `buffer` are those of the title's data file.
fn is_data(buffer: &[u8; 64], len: usize) -> bool {
    len == DATA_BYTES.len() && buffer.iter().zip(DATA_BYTES).all(|(a, b)| a == b)
}

/// Whether `CreateFileW` opens `path` and the handle reads the title's data.
fn handle_reads_data(path: *const u16) -> bool {
    // SAFETY: `path` ends in a zero, and the null pointers are ones that the call accepts.
    let file = unsafe {
        CreateFileW(
            path,
            GENERIC_READ,
            FILE_SHARE_READ,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    // `INVALID_HANDLE_VALUE`.
    if file.addr() == usize::MAX {
        return false;
    }
    let mut buffer = [0; 64];
    let mut len = 0;
    // SAFETY: `buffer` has room for the 64 bytes that the call may write, and `len` is a local.
    let read = unsafe { ReadFile(file, buffer.as_mut_ptr(), 64, &raw mut len, null_mut()) };
    // SAFETY: `file` is the handle that was opened, and it is closed once.
    let closed = unsafe { CloseHandle(file) };
    read != 0 && closed != 0 && is_data(&buffer, len as usize)
}

/// Whether the stream `file` is open and reads the title's data. The stream is closed.
fn stream_reads_data(file: *mut c_void) -> bool {
    if file.is_null() {
        return false;
    }
    let mut buffer = [0; 64];
    // SAFETY: `buffer` has room for the 64 bytes that the call may write, and `file` is an open stream.
    let len = unsafe { fread(buffer.as_mut_ptr(), 1, 64, file) };
    // SAFETY: `file` is an open stream, and it is closed once.
    let closed = unsafe { fclose(file) };
    closed == 0 && is_data(&buffer, len)
}

/// Whether the name in `data` is `name`, which ends in a zero.
fn found_name_is(data: &MaybeUninit<FindData>, name: &[u16]) -> bool {
    // SAFETY: the pointer is to a field of the local, and no value is read through it here.
    let found = unsafe { &raw const (*data.as_ptr()).name };
    name.iter().enumerate().all(|(index, unit)| {
        // SAFETY: the call that filled `data` wrote the name and its zero. All units before this one matched, so none
        // of them was that zero, and this unit is at most the zero.
        *unit == unsafe { found.cast::<u16>().wrapping_add(index).read() }
    })
}

/// Whether a search of `pattern` finds a file named `name`, which ends in a zero, of `size` bytes if `size` is given.
fn search_finds(pattern: *const u16, name: &[u16], size: Option<usize>) -> bool {
    let mut data = MaybeUninit::<FindData>::uninit();
    // SAFETY: `pattern` ends in a zero, and `data` has room for what the call writes.
    let find = unsafe { FindFirstFileW(pattern, data.as_mut_ptr()) };
    // `INVALID_HANDLE_VALUE`.
    if find.addr() == usize::MAX {
        return false;
    }
    let found = loop {
        if found_name_is(&data, name) {
            // SAFETY: the call that gave this entry wrote the size.
            let low = unsafe { (&raw const (*data.as_ptr()).size_low).read() };
            break size.is_none_or(|size| size == low as usize);
        }
        // SAFETY: `find` is an open search, and `data` has room for what the call writes.
        if unsafe { FindNextFileW(find, data.as_mut_ptr()) } == 0 {
            break false;
        }
    };
    // SAFETY: `find` is the search that was opened, and it is closed once.
    let closed = unsafe { FindClose(find) };
    found && closed != 0
}

fn create_file_reads() -> bool {
    spellings!(wide, data!())
        .iter()
        .all(|&path| handle_reads_data(path))
}

fn find_reads() -> bool {
    static DATA_NAME: [u16; data!().len() + 1] = widen(data!());
    static INNER_NAME: [u16; inner!().len() + 1] = widen(inner!());
    let data = spellings!(wide, data!())
        .iter()
        .all(|&path| search_finds(path, &DATA_NAME, Some(DATA_BYTES.len())));
    // The inner file comes after `.` and `..`, so `FindNextFileW` gives it.
    let inner = [
        wide!(r"G:\sub\*"),
        wide!("g:/sub/*"),
        wide!(r"\\?\G:\sub\*"),
    ]
    .iter()
    .all(|&pattern| search_finds(pattern, &INNER_NAME, None));
    data && inner
}

fn disk_space_reads() -> bool {
    spellings!(wide, "").iter().all(|&path| {
        let (mut available, mut total, mut free) = (0, 0, 0);
        // SAFETY: `path` ends in a zero, and the three pointers are to locals.
        let given =
            unsafe { GetDiskFreeSpaceExW(path, &raw mut available, &raw mut total, &raw mut free) };
        given != 0 && total > 0
    })
}

/// Whether `attributes` are those of a file.
fn is_file(attributes: u32) -> bool {
    attributes != INVALID_FILE_ATTRIBUTES && attributes & FILE_ATTRIBUTE_DIRECTORY == 0
}

fn attributes_read() -> bool {
    spellings!(wide, data!()).iter().all(|&path| {
        // SAFETY: `path` ends in a zero.
        is_file(unsafe { GetFileAttributesW(path) })
    })
}

fn narrow_attributes_read() -> bool {
    spellings!(narrow, data!()).iter().all(|&path| {
        // SAFETY: `path` ends in a zero.
        is_file(unsafe { GetFileAttributesA(path) })
    })
}

fn extended_attributes_read() -> bool {
    spellings!(wide, data!()).iter().all(|&path| {
        // `WIN32_FILE_ATTRIBUTE_DATA`: the attributes, three times of two units, and the size, high half first.
        let mut information = [0u32; 9];
        // SAFETY: `path` ends in a zero, and level 0 writes the nine units that `information` has room for.
        let given = unsafe { GetFileAttributesExW(path, 0, information.as_mut_ptr().cast()) };
        let [attributes, .., high, low] = information;
        given != 0 && is_file(attributes) && high == 0 && low as usize == DATA_BYTES.len()
    })
}

fn fopen_reads() -> bool {
    spellings!(narrow, data!()).iter().all(|&path| {
        // SAFETY: the path and the mode end in a zero.
        stream_reads_data(unsafe { fopen(path.cast(), c"rb".as_ptr()) })
    })
}

fn wide_fopen_reads() -> bool {
    spellings!(wide, data!()).iter().all(|&path| {
        // SAFETY: the path and the mode end in a zero.
        stream_reads_data(unsafe { _wfopen(path, wide!("rb")) })
    })
}

fn stat_reads() -> bool {
    spellings!(wide, data!()).iter().all(|&path| {
        // `struct _stat64` is 56 bytes, with the size in its fourth 8 bytes.
        let mut buffer = [0u64; 7];
        // SAFETY: `path` ends in a zero, and `buffer` has room for the structure that the call writes.
        let result = unsafe { _wstat64(path, buffer.as_mut_ptr().cast()) };
        let [_, _, _, size, ..] = buffer;
        result == 0 && size == DATA_BYTES.len() as u64
    })
}

/// `..` does not go above the root of the drive, so this is the title's data file, not the one beside the folder.
fn parent_is_the_root() -> bool {
    handle_reads_data(wide!(r"G:\..\", data!()))
}

/// Whether a relative name that is not there gets `ERROR_FILE_NOT_FOUND`, which Windows gives for such a name.
fn missing_name_is_not_found() -> bool {
    // SAFETY: the name ends in a zero.
    let attributes = unsafe { GetFileAttributesW(wide!("retax-files-test-missing")) };
    // SAFETY: reading the last error has no condition.
    attributes == INVALID_FILE_ATTRIBUTES && unsafe { GetLastError() } == ERROR_FILE_NOT_FOUND
}

/// Whether `call`, which says if the function it called failed, is refused with `ERROR_ACCESS_DENIED`. The last error is
/// first set to another one, so that the one read afterwards is of this call.
fn refused(call: impl FnOnce() -> bool) -> bool {
    // SAFETY: reading the last error has no condition.
    missing_name_is_not_found() && call() && unsafe { GetLastError() } == ERROR_ACCESS_DENIED
}

/// Whether `call`, which says if the function it called failed, is refused with `EACCES`. `errno` is cleared first.
fn runtime_refused(call: impl FnOnce() -> bool) -> bool {
    // SAFETY: `_errno` gives the calling thread's `errno`, which stays there.
    let errno = unsafe { _errno() };
    // SAFETY: `errno` points to the calling thread's `errno`.
    unsafe { errno.write(0) };
    // SAFETY: as above.
    call() && unsafe { errno.read() } == EACCES
}

/// Whether `CreateFileW` gives no handle.
fn gives_no_handle(path: *const u16, access: u32, disposition: u32) -> bool {
    refused(|| {
        // SAFETY: `path` ends in a zero, and the null pointers are ones that the call accepts.
        let file = unsafe { CreateFileW(path, access, 0, null(), disposition, 0, null_mut()) };
        // `INVALID_HANDLE_VALUE`.
        file.addr() == usize::MAX
    })
}

fn create_file_is_refused() -> bool {
    gives_no_handle(wide!(absent!()), GENERIC_WRITE, CREATE_NEW)
        && gives_no_handle(wide!(r"G:\", data!()), GENERIC_WRITE, OPEN_EXISTING)
}

fn create_directory_is_refused() -> bool {
    // SAFETY: the name ends in a zero, and a null security pointer is accepted.
    refused(|| unsafe { CreateDirectoryW(wide!(absent!()), null()) } == 0)
}

fn delete_is_refused() -> bool {
    // SAFETY: the name ends in a zero.
    refused(|| unsafe { DeleteFileW(wide!(r"G:\", data!())) } == 0)
}

fn remove_directory_is_refused() -> bool {
    // SAFETY: the name ends in a zero.
    refused(|| unsafe { RemoveDirectoryW(wide!(r"G:\retax-files-test-empty")) } == 0)
}

fn set_attributes_is_refused() -> bool {
    let path = wide!(r"G:\", data!());
    // SAFETY: the name ends in a zero.
    refused(|| unsafe { SetFileAttributesW(path, FILE_ATTRIBUTE_READONLY) } == 0)
}

fn move_is_refused() -> bool {
    // From the drive, and then to it from a name that is not there.
    // SAFETY: both names end in a zero.
    let from = refused(|| unsafe { MoveFileExW(wide!(r"G:\", data!()), wide!(absent!()), 0) } == 0);
    // SAFETY: both names end in a zero.
    let to = refused(
        || unsafe { MoveFileExW(wide!("retax-files-test-missing"), wide!(absent!()), 0) } == 0,
    );
    from && to
}

fn fopen_for_writing_is_refused() -> bool {
    let new = runtime_refused(|| {
        // SAFETY: the path and the mode end in a zero.
        unsafe { fopen(narrow!(absent!()).cast(), c"wb".as_ptr()) }.is_null()
    });
    let existing = runtime_refused(|| {
        // SAFETY: the path and the mode end in a zero.
        unsafe { fopen(narrow!(r"G:\", data!()).cast(), c"r+b".as_ptr()) }.is_null()
    });
    new && existing
}

fn wide_fopen_for_writing_is_refused() -> bool {
    let new = runtime_refused(|| {
        // SAFETY: the path and the mode end in a zero.
        unsafe { _wfopen(wide!(absent!()), wide!("wb")) }.is_null()
    });
    let existing = runtime_refused(|| {
        // SAFETY: the path and the mode end in a zero.
        unsafe { _wfopen(wide!(r"G:\", data!()), wide!("r+b")) }.is_null()
    });
    new && existing
}

fn remove_is_refused() -> bool {
    // SAFETY: the name ends in a zero.
    runtime_refused(|| unsafe { remove(narrow!(r"G:\", data!()).cast()) } == -1)
}

/// `fopen` with `rD`, which would delete the file when it is closed, is refused on the drive.
fn fopen_delete_on_close_is_refused() -> bool {
    runtime_refused(|| {
        // SAFETY: the path and the mode end in a zero.
        unsafe { fopen(narrow!(r"G:\", data!()).cast(), c"rD".as_ptr()) }.is_null()
    })
}

/// `CreateFileW` with a read right and `FILE_FLAG_DELETE_ON_CLOSE`, which would delete the file when its handle closes,
/// is refused on the drive.
fn create_file_delete_on_close_is_refused() -> bool {
    let path = wide!(r"G:\", data!());
    refused(|| {
        // SAFETY: the name ends in a zero, and the null pointers are ones that the call accepts.
        let file = unsafe {
            CreateFileW(
                path,
                GENERIC_READ,
                FILE_SHARE_READ,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_DELETE_ON_CLOSE,
                null_mut(),
            )
        };
        // `INVALID_HANDLE_VALUE`.
        file.addr() == usize::MAX
    })
}

/// Three calls that would give a writing handle: a read reopen of a handle from the drive, the first handle closed, and
/// a write reopen of the read one. The write reopen is refused.
fn reopen_in_steps_is_refused() -> bool {
    let path = wide!(r"G:\", data!());
    // SAFETY: the name ends in a zero, and the null pointers are ones that the call accepts.
    let first = unsafe {
        CreateFileW(
            path,
            GENERIC_READ,
            FILE_SHARE_READ,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    // `INVALID_HANDLE_VALUE`.
    if first.addr() == usize::MAX {
        return false;
    }
    // SAFETY: `first` is open.
    let second = unsafe { ReOpenFile(first, FILE_READ_ATTRIBUTES, SHARE_ALL, 0) };
    // SAFETY: `first` is open, and this closes it once.
    unsafe { CloseHandle(first) };
    if second.addr() == usize::MAX {
        return false;
    }
    let ok = refused(|| {
        // SAFETY: `second` is open.
        let third = unsafe { ReOpenFile(second, GENERIC_WRITE, SHARE_ALL, 0) };
        // `INVALID_HANDLE_VALUE`.
        let none = third.addr() == usize::MAX;
        if !none {
            // SAFETY: `third` is open, and this closes it once.
            unsafe { CloseHandle(third) };
        }
        none
    });
    // SAFETY: `second` is open, and this closes it once.
    unsafe { CloseHandle(second) };
    ok
}

/// The checks, in order: check 1 is the first. `start` reads the static with a volatile load, so that the function
/// pointers stay in the image and the linker emits base relocations. The loader refuses an image with none.
static CHECKS: [fn() -> bool; 23] = [
    create_file_reads,
    find_reads,
    disk_space_reads,
    attributes_read,
    narrow_attributes_read,
    extended_attributes_read,
    fopen_reads,
    wide_fopen_reads,
    stat_reads,
    parent_is_the_root,
    create_file_is_refused,
    create_directory_is_refused,
    delete_is_refused,
    remove_directory_is_refused,
    set_attributes_is_refused,
    move_is_refused,
    fopen_for_writing_is_refused,
    wide_fopen_for_writing_is_refused,
    remove_is_refused,
    fopen_delete_on_close_is_refused,
    create_file_delete_on_close_is_refused,
    reopen_in_steps_is_refused,
    // A path that is not on the title drive reaches Windows.
    missing_name_is_not_found,
];

/// The checks run in order, and a failing check returns its number.
#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    // SAFETY: `CHECKS` is an initialised static that nothing writes.
    let checks = unsafe { read_volatile(&raw const CHECKS) };
    for (number, check) in (1..).zip(checks) {
        if !check() {
            return number;
        }
    }
    PASS
}
