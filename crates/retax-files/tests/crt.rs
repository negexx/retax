//! The C runtime stand-ins. A path on the title drive is only read, from the title folder, and a call that could write
//! there fails with `EACCES` and leaves the folder as it was. Any other path is answered as the function of the System32
//! `ucrtbase.dll` answers it, with the same `errno` and last error.
//!
//! A check that broke would reach the title folder of the test or a real `G:` drive, so every path on the drive names a
//! test file.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "the helpers of these tests fail the test with a panic when a setup step fails"
)]

mod common;

use std::env;
use std::ffi::{CStr, c_char, c_void};
use std::fs;
use std::io::ErrorKind;
use std::mem::transmute;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use retax_files::{fopen, remove, wfopen, wstat64};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SHARING_VIOLATION, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, SetLastError,
};
use windows_sys::Win32::Globalization::{CP_ACP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_APPEND_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, ReOpenFile,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

use crate::common::{ACCENTED, ACCENTED_BYTES, DATA, DATA_BYTES, EMPTY, INNER, snapshot, title};

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const ENOENT: i32 = 2;
const EACCES: i32 = 13;
/// Values that no function sets, for `errno` and for the last error.
const ERRNO_BEFORE: i32 = 0x5EED;
const ERROR_BEFORE: u32 = 0xDEAD;
/// A file that no test makes, in a folder that the title folder does not have.
const NEW: &str = r"G:\retax-files-test-absent\retax-files-test-new";

type Fopen = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void;
type Wfopen = unsafe extern "C" fn(*const u16, *const u16) -> *mut c_void;
type Wstat = unsafe extern "C" fn(*const u16, *mut c_void) -> i32;
type Remove = unsafe extern "C" fn(*const c_char) -> i32;
type InvalidParameter = unsafe extern "C" fn(*const u16, *const u16, *const u16, u32, usize) -> ();
type SetHandler = unsafe extern "C" fn(Option<InvalidParameter>) -> Option<InvalidParameter>;
type Errno = unsafe extern "C" fn() -> *mut i32;
type Fread = unsafe extern "C" fn(*mut c_void, usize, usize, *mut c_void) -> usize;
/// The shape of `fclose` and of `_fileno`.
type OfStream = unsafe extern "C" fn(*mut c_void) -> i32;
type OsHandle = unsafe extern "C" fn(i32) -> HANDLE;

/// The functions of the System32 `ucrtbase.dll`, which is the runtime that the stand-ins call.
struct Ucrt {
    fopen: Fopen,
    wfopen: Wfopen,
    wstat64: Wstat,
    remove: Remove,
    errno: Errno,
    fread: Fread,
    fclose: OfStream,
    fileno: OfStream,
    get_osfhandle: OsHandle,
    set_handler: SetHandler,
}

fn ucrt() -> &'static Ucrt {
    static UCRT: OnceLock<Ucrt> = OnceLock::new();
    UCRT.get_or_init(|| {
        let library = wide("ucrtbase.dll");
        // SAFETY: `library` ends with a NUL, and the reserved handle is null.
        let module =
            unsafe { LoadLibraryExW(library.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        assert!(!module.is_null());
        let symbol = |name: &CStr| {
            // SAFETY: `module` is loaded, and `name` ends with a NUL.
            unsafe { GetProcAddress(module, name.as_ptr().cast()) }.expect("ucrtbase has it")
        };
        macro_rules! function {
            ($name:literal, $type:ty) => {{
                let address = symbol($name);
                // SAFETY: `$type` is the signature of the function of this name, and x64 has one calling convention.
                unsafe { transmute::<unsafe extern "system" fn() -> isize, $type>(address) }
            }};
        }
        Ucrt {
            fopen: function!(c"fopen", Fopen),
            wfopen: function!(c"_wfopen", Wfopen),
            wstat64: function!(c"_wstat64", Wstat),
            remove: function!(c"remove", Remove),
            errno: function!(c"_errno", Errno),
            fread: function!(c"fread", Fread),
            fclose: function!(c"fclose", OfStream),
            fileno: function!(c"_fileno", OfStream),
            get_osfhandle: function!(c"_get_osfhandle", OsHandle),
            set_handler: function!(c"_set_thread_local_invalid_parameter_handler", SetHandler),
        }
    })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// `text` with its NUL in the ANSI code page, which is how a narrow function reads a name. The text must be in that page.
fn narrow(text: &str) -> Vec<c_char> {
    let units = wide(text);
    let length = i32::try_from(units.len()).expect("a short name");
    let mut used_default = 0;
    // SAFETY: `units` has `length` units and ends with a NUL, and a null buffer of length 0 asks for the size.
    let size = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            WC_NO_BEST_FIT_CHARS,
            units.as_ptr(),
            length,
            null_mut(),
            0,
            null(),
            null_mut(),
        )
    };
    let mut bytes = vec![0u8; usize::try_from(size).expect("a size")];
    // SAFETY: `units` is as above, and `bytes` has the `size` bytes that the call writes.
    let written = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            WC_NO_BEST_FIT_CHARS,
            units.as_ptr(),
            length,
            bytes.as_mut_ptr(),
            size,
            null(),
            &raw mut used_default,
        )
    };
    assert_ne!(written, 0, "{text:?}");
    assert_eq!(
        used_default, 0,
        "{text:?} has a character that the ANSI code page does not have"
    );
    bytes
        .into_iter()
        .map(|byte| c_char::from_ne_bytes([byte]))
        .collect()
}

/// The pointer to `text`, or null for none.
fn pointer<T>(text: Option<&Vec<T>>) -> *const T {
    text.map_or(null(), Vec::as_ptr)
}

/// What `call` returns, the `errno` and the last error it leaves.
fn with_errors<T>(call: impl FnOnce() -> T) -> (T, i32, u32) {
    // SAFETY: `_errno` gives the calling thread's `errno`.
    let errno = unsafe { (ucrt().errno)() };
    // SAFETY: `errno` points to the calling thread's `errno`.
    unsafe { errno.write(ERRNO_BEFORE) };
    // SAFETY: SetLastError writes the calling thread's error.
    unsafe { SetLastError(ERROR_BEFORE) };
    let result = call();
    // SAFETY: GetLastError reads the calling thread's error.
    let error = unsafe { GetLastError() };
    // SAFETY: `errno` points to the calling thread's `errno`.
    let number = unsafe { errno.read() };
    (result, number, error)
}

/// Lets a call with a bad argument fail, where the C runtime would stop the process.
fn allow_bad_arguments() {
    unsafe extern "C" fn ignore(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}
    // SAFETY: the handler has the signature that the function takes, and is for this thread only.
    unsafe { (ucrt().set_handler)(Some(ignore)) };
}

/// Opens `path` with `fopen` of `function`. A null for none.
fn open_narrow(function: Fopen, path: Option<&str>, mode: Option<&str>) -> (*mut c_void, i32, u32) {
    let (path, mode) = (path.map(narrow), mode.map(narrow));
    // SAFETY: each pointer is null or ends with a NUL.
    with_errors(|| unsafe { function(pointer(path.as_ref()), pointer(mode.as_ref())) })
}

/// Opens `path` with `_wfopen` of `function`. A null for none.
fn open_wide(function: Wfopen, path: Option<&str>, mode: Option<&str>) -> (*mut c_void, i32, u32) {
    let (path, mode) = (path.map(wide), mode.map(wide));
    // SAFETY: each pointer is null or ends with a NUL.
    with_errors(|| unsafe { function(pointer(path.as_ref()), pointer(mode.as_ref())) })
}

fn close(file: *mut c_void) {
    // SAFETY: `file` is an open stream of ucrtbase, and this closes it once.
    assert_eq!(unsafe { (ucrt().fclose)(file) }, 0);
}

/// The bytes read from `file`, which is closed then.
fn read_all(file: *mut c_void) -> Vec<u8> {
    let mut bytes = vec![0; 256];
    // SAFETY: `file` is an open stream, and `bytes` has the room that the call is told of.
    let count = unsafe { (ucrt().fread)(bytes.as_mut_ptr().cast(), 1, bytes.len(), file) };
    close(file);
    bytes.truncate(count);
    bytes
}

/// The handle under the open stream `file`.
fn handle_of(file: *mut c_void) -> HANDLE {
    // SAFETY: `file` is an open stream.
    let number = unsafe { (ucrt().fileno)(file) };
    // SAFETY: `number` is the open file of the stream.
    unsafe { (ucrt().get_osfhandle)(number) }
}

/// What `ReOpenFile` of `handle` for `access` gives: whether it opens, and the last error.
fn reopens(handle: HANDLE, access: u32) -> (bool, u32) {
    // SAFETY: SetLastError writes the calling thread's error.
    unsafe { SetLastError(ERROR_BEFORE) };
    // SAFETY: `handle` is an open file.
    let again = unsafe { ReOpenFile(handle, access, SHARE_ALL, 0) };
    // SAFETY: GetLastError reads the calling thread's error.
    let error = unsafe { GetLastError() };
    let opened = again != INVALID_HANDLE_VALUE;
    if opened {
        // SAFETY: `again` is open, and this closes it once.
        assert_ne!(unsafe { CloseHandle(again) }, 0);
    }
    (opened, error)
}

/// `struct _stat64`.
#[derive(Debug, Default, PartialEq)]
#[repr(C)]
struct Stat {
    dev: u32,
    ino: u16,
    mode: u16,
    nlink: i16,
    uid: i16,
    gid: i16,
    rdev: u32,
    size: i64,
    accessed: i64,
    modified: i64,
    created: i64,
}

/// What `_wstat64` of `function` returns for `path`, what it writes, and the errors.
fn stat(function: Wstat, path: Option<&str>) -> ((i32, Stat), i32, u32) {
    let path = path.map(wide);
    let mut data = Stat::default();
    // SAFETY: the path is null or ends with a NUL, and `data` is a `_stat64`.
    let (result, errno, error) =
        with_errors(|| unsafe { function(pointer(path.as_ref()), (&raw mut data).cast()) });
    // The time of the last read may change between two calls.
    data.accessed = 0;
    ((result, data), errno, error)
}

fn remove_with(function: Remove, path: Option<&str>) -> (i32, i32, u32) {
    let path = path.map(narrow);
    // SAFETY: the path is null or ends with a NUL.
    with_errors(|| unsafe { function(pointer(path.as_ref())) })
}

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

#[test]
fn fopen_and_wfopen_read_the_title_through_the_drive() {
    let before = snapshot(title());
    for path in data_spellings() {
        for mode in ["rb", "r", "rt", "rbc", "rbn", "rbN", "rbS", "rbR", "  rb"] {
            let (file, _, _) = open_narrow(fopen, Some(&path), Some(mode));
            assert!(!file.is_null(), "fopen {path} {mode}");
            assert_eq!(read_all(file), DATA_BYTES, "fopen {path} {mode}");
            let (file, _, _) = open_wide(wfopen, Some(&path), Some(mode));
            assert!(!file.is_null(), "_wfopen {path} {mode}");
            assert_eq!(read_all(file), DATA_BYTES, "_wfopen {path} {mode}");
        }
    }
    // A mode with an encoding reads text of another width, so only the open is checked.
    let path = format!(r"G:\{DATA}");
    for mode in ["r,ccs=UTF-8", "rt, ccs=UNICODE", "r,  ccs=UTF-16LE"] {
        let (file, _, _) = open_narrow(fopen, Some(&path), Some(mode));
        assert!(!file.is_null(), "fopen {mode}");
        close(file);
        let (file, _, _) = open_wide(wfopen, Some(&path), Some(mode));
        assert!(!file.is_null(), "_wfopen {mode}");
        close(file);
    }
    assert_eq!(snapshot(title()), before);
}

/// The bytes that `function` reads from the file that it opens for `path`, a narrow name.
fn read_narrow(function: Fopen, path: &str) -> Vec<u8> {
    let (file, _, _) = open_narrow(function, Some(path), Some("rb"));
    assert!(!file.is_null(), "{path}");
    read_all(file)
}

/// A narrow name with a letter that is not ASCII is read in the ANSI code page: on the drive, `fopen` reads the file that
/// ucrt reads, and outside the drive the stand-in is ucrt's function.
#[test]
fn fopen_reads_a_non_ascii_name_as_ucrt_does() {
    let on_drive = format!(r"G:\{ACCENTED}");
    let real = at(title(), ACCENTED);
    assert_eq!(read_narrow(fopen, &on_drive), ACCENTED_BYTES);
    assert_eq!(read_narrow(ucrt().fopen, &real), ACCENTED_BYTES);
    let folder = scratch("accented");
    fs::write(folder.join(ACCENTED), ACCENTED_BYTES).expect("write the accented file");
    let outside = at(&folder, ACCENTED);
    assert_eq!(read_narrow(fopen, &outside), ACCENTED_BYTES);
    assert_eq!(read_narrow(ucrt().fopen, &outside), ACCENTED_BYTES);
}

#[test]
fn what_the_title_does_not_have_is_not_found_on_the_drive() {
    title();
    let path = r"G:\retax-files-test-absent";
    let (file, errno, _) = open_narrow(fopen, Some(path), Some("rb"));
    assert_eq!((file.is_null(), errno), (true, ENOENT));
    let (file, errno, _) = open_wide(wfopen, Some(path), Some("rb"));
    assert_eq!((file.is_null(), errno), (true, ENOENT));
    let ((result, _), errno, _) = stat(wstat64, Some(path));
    assert_eq!((result, errno), (-1, ENOENT));
}

#[test]
fn wstat64_gives_the_size_of_a_file_of_the_title() {
    title();
    let size = i64::try_from(DATA_BYTES.len()).unwrap();
    for path in data_spellings() {
        let ((result, data), _, _) = stat(wstat64, Some(&path));
        assert_eq!((result, data.size), (0, size), "{path}");
    }
    for path in [r"G:\", r"G:\sub", "g:/sub/"] {
        let ((result, data), _, _) = stat(wstat64, Some(path));
        // `_S_IFDIR`.
        assert_eq!((result, data.mode & 0x4000), (0, 0x4000), "{path}");
    }
}

#[test]
fn a_mode_that_could_write_is_refused_on_the_drive() {
    let before = snapshot(title());
    let modes = [
        "w",
        "a",
        "r+",
        "rb+",
        "w+",
        "a+",
        "rD",
        "rbD",
        "rT",
        "rx",
        "wx",
        " w",
        "r D",
        "r,D",
        "r,ccs=UTF-8+",
        "r,ccs=UTF-8,D",
        "r,",
        "br",
        "R",
        "",
        "rz",
    ];
    let mut paths = data_spellings().to_vec();
    paths.push(NEW.to_string());
    for path in &paths {
        for mode in modes.map(Some).into_iter().chain([None]) {
            let refused = (null_mut(), EACCES, ERROR_BEFORE);
            assert_eq!(
                open_narrow(fopen, Some(path), mode),
                refused,
                "fopen {path} {mode:?}"
            );
            assert_eq!(
                open_wide(wfopen, Some(path), mode),
                refused,
                "_wfopen {path} {mode:?}"
            );
        }
    }
    assert_eq!(snapshot(title()), before);
}

#[test]
fn remove_is_refused_on_the_drive() {
    let before = snapshot(title());
    let mut paths = data_spellings().to_vec();
    paths.extend([
        format!(r"G:\sub\{INNER}"),
        format!(r"G:\{EMPTY}"),
        NEW.to_string(),
    ]);
    for path in paths {
        assert_eq!(
            remove_with(remove, Some(&path)),
            (-1, EACCES, ERROR_BEFORE),
            "{path}"
        );
    }
    assert_eq!(snapshot(title()), before);
}

#[test]
fn a_path_on_the_drive_that_cannot_be_mapped_is_refused() {
    title();
    let path = r"G:\NUL";
    let (file, errno, _) = open_narrow(fopen, Some(path), Some("rb"));
    assert_eq!((file.is_null(), errno), (true, EACCES));
    let (file, errno, _) = open_wide(wfopen, Some(path), Some("rb"));
    assert_eq!((file.is_null(), errno), (true, EACCES));
    let ((result, _), errno, _) = stat(wstat64, Some(path));
    assert_eq!((result, errno), (-1, EACCES));
}

/// No other test opens the inner file, so no other handle explains a refused `ReOpenFile`.
#[test]
fn a_file_from_the_drive_cannot_be_reopened_to_write() {
    let real = title().join("sub").join(INNER);
    let path = format!(r"G:\sub\{INNER}");
    let files = [
        open_narrow(fopen, Some(&path), Some("rb")).0,
        open_wide(wfopen, Some(&path), Some("rb")).0,
    ];
    for file in files {
        assert!(!file.is_null());
        for access in [GENERIC_WRITE, FILE_APPEND_DATA, DELETE] {
            assert_eq!(
                reopens(handle_of(file), access),
                (false, ERROR_SHARING_VIOLATION),
                "{access:#x}"
            );
        }
        close(file);
    }
    // The same file, opened outside the drive, can be reopened to write.
    let real = real.to_str().expect("test paths are UTF-8");
    let (file, _, _) = open_wide(wfopen, Some(real), Some("rb"));
    assert!(reopens(handle_of(file), GENERIC_WRITE).0);
    close(file);
}

/// Whether the stream was opened, and the errors. The stream itself differs between two calls.
fn opened((file, errno, error): (*mut c_void, i32, u32)) -> (bool, i32, u32) {
    if !file.is_null() {
        close(file);
    }
    (!file.is_null(), errno, error)
}

/// Calls `attempt` again while another handle blocks the open, for about five seconds in all. Any other result is
/// returned at once. After the last try, its result is returned as it is, so a lasting block still fails the comparison.
fn unblocked(mut attempt: impl FnMut() -> (bool, i32, u32)) -> (bool, i32, u32) {
    const TRIES: u32 = 50;
    const PAUSE: Duration = Duration::from_millis(100);
    let mut result = attempt();
    for _ in 1..TRIES {
        let (is_open, _, error) = result;
        if is_open || error != ERROR_SHARING_VIOLATION {
            break;
        }
        thread::sleep(PAUSE);
        result = attempt();
    }
    result
}

/// A new folder that holds the file `file`, outside the title folder.
fn scratch(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("crt-scratch-{name}"));
    if let Err(err) = fs::remove_dir_all(&folder) {
        assert_eq!(err.kind(), ErrorKind::NotFound, "remove {name}: {err}");
    }
    fs::create_dir_all(folder.join("folder")).expect("create the scratch folder");
    fs::write(folder.join("file"), "text").expect("write the scratch file");
    folder
}

fn at(folder: &Path, name: &str) -> String {
    folder
        .join(name)
        .to_str()
        .expect("test paths are UTF-8")
        .to_string()
}

#[test]
fn fopen_and_wfopen_outside_the_drive_are_the_ucrt_functions() {
    title();
    allow_bad_arguments();
    let cases = [
        (Some("file"), Some("rb")),
        (Some("file"), Some("r+")),
        (Some("absent"), Some("rb")),
        (Some("folder"), Some("rb")),
        (Some("file"), Some("rz")),
        (Some("file"), Some("")),
        (Some("file"), None),
        (None, Some("rb")),
        (Some("new"), Some("w")),
        (Some("new"), Some("wx")),
        (Some("new"), Some("a")),
        (Some("new"), Some("rD")),
        (Some("new"), Some("rb")),
    ];
    // Each function writes in its own folder, so that the two see the same files.
    let folders = [
        "open-narrow-real",
        "open-narrow",
        "open-wide-real",
        "open-wide",
    ]
    .map(scratch);
    let [narrow_real, narrow_ours, wide_real, wide_ours] = &folders;
    // Each open is tried again on its own, because a successful `rD` open deletes its file when it is closed.
    for (name, mode) in cases {
        let path = |folder: &Path| name.map(|name| at(folder, name));
        assert_eq!(
            unblocked(|| opened(open_narrow(fopen, path(narrow_ours).as_deref(), mode))),
            unblocked(|| opened(open_narrow(
                ucrt().fopen,
                path(narrow_real).as_deref(),
                mode
            ))),
            "fopen {name:?} {mode:?}"
        );
        assert_eq!(
            unblocked(|| opened(open_wide(wfopen, path(wide_ours).as_deref(), mode))),
            unblocked(|| opened(open_wide(ucrt().wfopen, path(wide_real).as_deref(), mode))),
            "_wfopen {name:?} {mode:?}"
        );
    }
    assert_eq!(snapshot(narrow_ours), snapshot(narrow_real));
    assert_eq!(snapshot(wide_ours), snapshot(wide_real));
}

/// Another handle that does not share delete blocks an `rD` open. The open succeeds once that handle is closed.
#[test]
fn an_open_that_another_handle_blocks_is_tried_again() {
    let folder = scratch("blocked");
    let path = at(&folder, "file");
    let mut blocker = Some(
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .expect("open the file that blocks"),
    );
    // One entry for each try.
    let mut tries = Vec::new();
    let (succeeded, errno, error) = unblocked(|| {
        tries.push(());
        let result = opened(open_wide(ucrt().wfopen, Some(&path), Some("rD")));
        // The blocking handle is closed after the first try.
        drop(blocker.take());
        result
    });
    assert!(succeeded, "errno {errno}, last error {error}");
    assert!(tries.len() > 1, "the open was not tried again");
}

/// Outside the drive, the file is shared for writing as `_wfopen` shares it.
#[test]
fn a_file_outside_the_drive_is_shared_as_ucrt_shares_it() {
    title();
    let folder = scratch("share");
    let path = at(&folder, "file");
    let files = [
        open_narrow(fopen, Some(&path), Some("rb")).0,
        open_wide(wfopen, Some(&path), Some("rb")).0,
    ];
    for file in files {
        assert!(!file.is_null());
        assert!(reopens(handle_of(file), GENERIC_WRITE).0);
        close(file);
    }
}

#[test]
fn wstat64_outside_the_drive_is_the_ucrt_function() {
    title();
    allow_bad_arguments();
    let folder = scratch("stat");
    let paths = ["file", "folder", "absent", "a?b"].map(|name| at(&folder, name));
    for path in paths.iter().map(|path| Some(path.as_str())).chain([None]) {
        assert_eq!(stat(wstat64, path), stat(ucrt().wstat64, path), "{path:?}");
    }
    let path = wide(&paths[0]);
    // SAFETY: `path` ends with a NUL, and a null buffer is refused by the function, not written.
    let ours = with_errors(|| unsafe { wstat64(path.as_ptr(), null_mut()) });
    // SAFETY: as above.
    let real = with_errors(|| unsafe { (ucrt().wstat64)(path.as_ptr(), null_mut()) });
    assert_eq!(ours, real);
}

#[test]
fn remove_outside_the_drive_is_the_ucrt_function() {
    title();
    allow_bad_arguments();
    let (real, ours) = (scratch("remove-real"), scratch("remove"));
    // A file is removed once, then it is not there.
    for name in [
        Some("file"),
        Some("file"),
        Some("folder"),
        Some("a?b"),
        None,
    ] {
        let path = |folder: &Path| name.map(|name| at(folder, name));
        assert_eq!(
            remove_with(remove, path(&ours).as_deref()),
            remove_with(ucrt().remove, path(&real).as_deref()),
            "{name:?}"
        );
    }
    assert_eq!(snapshot(&ours), snapshot(&real));
}

/// Names the stand-in that the child process calls.
const CHILD: &str = "RETAX_FILES_TEST_UNSET_STAND_IN";

/// Each stand-in needs the pointers that `install` resolves. The call is made in a child process, which it stops.
#[test]
fn a_stand_in_before_install_stops_the_process() {
    if let Ok(stand_in) = env::var(CHILD) {
        // A null path is on no drive, and this process has not installed one.
        match stand_in.as_str() {
            // SAFETY: the process stops before the arguments are read.
            "fopen" => drop(unsafe { fopen(null(), null()) }),
            // SAFETY: as above.
            "_wfopen" => drop(unsafe { wfopen(null(), null()) }),
            // SAFETY: as above.
            "_wstat64" => _ = unsafe { wstat64(null(), null_mut()) },
            // SAFETY: as above.
            _ => _ = unsafe { remove(null()) },
        }
        return;
    }
    let program = env::current_exe().expect("find the test program");
    for stand_in in ["fopen", "_wfopen", "_wstat64", "remove"] {
        let output = Command::new(&program)
            .args([
                "--exact",
                "a_stand_in_before_install_stops_the_process",
                "--nocapture",
            ])
            .env(CHILD, stand_in)
            .output()
            .expect("run the test program");
        assert!(!output.status.success(), "{stand_in}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            stderr.trim_end(),
            "retax: a C runtime stand-in was called before the title drive was set up",
            "{stand_in}"
        );
    }
}
