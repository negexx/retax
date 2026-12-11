//! `OpenFile`, called through the factory's table, with a folder named for the title drive. The tests run in parallel,
//! so no two of them open the same file.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "the helpers of these tests fail the test with a panic when a setup step fails"
)]

use std::collections::BTreeSet;
use std::ffi::{OsString, c_void};
use std::fs::{self, OpenOptions};
use std::mem;
use std::os::windows::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::ptr::{dangling_mut, null, null_mut};
use std::sync::OnceLock;

use retax_dstorage::dstorage_get_factory;
use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

const SHARE: &str = "retax-dstorage-test-share.bin";
const FOLDER: &str = "retax-dstorage-test-folder.bin";
const OUTSIDE: &str = "retax-dstorage-test-outside.bin";
const OUTSIDE_SHARE: &str = "retax-dstorage-test-outside-share.bin";
const ABSENT: &str = "retax-dstorage-test-absent.bin";

const BYTES: &[u8] = b"the bytes of a test file";

/// The title folder of this test process, and what it held when it was written.
struct Title {
    folder: PathBuf,
    /// A file beside the folder, so not on the title drive.
    outside: PathBuf,
    /// A file beside the folder that only the sharing test opens, so not on the title drive.
    outside_share: PathBuf,
    folder_file: Vec<u8>,
    entries: BTreeSet<OsString>,
}

/// The title folder, with the title drive installed on it.
fn title() -> &'static Title {
    static TITLE: OnceLock<Title> = OnceLock::new();
    TITLE.get_or_init(|| {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("retax-dstorage/open-file");
        // The leftovers of an earlier run are removed first, so a name that a test expects to be absent is absent.
        let _ = fs::remove_dir_all(&root);
        let folder = root.join("title");
        fs::create_dir_all(&folder).expect("create the title folder");
        fs::write(folder.join(SHARE), BYTES).expect("write the file of the sharing test");
        fs::write(folder.join(FOLDER), BYTES).expect("write the file of the folder test");
        let outside = root.join(OUTSIDE);
        fs::write(&outside, BYTES).expect("write the file beside the title folder");
        let outside_share = root.join(OUTSIDE_SHARE);
        fs::write(&outside_share, BYTES).expect("write the file of the off-drive sharing test");
        let title = Title {
            folder_file: fs::read(folder.join(FOLDER)).expect("read the file of the folder test"),
            entries: entries(&folder),
            folder,
            outside,
            outside_share,
        };
        retax_files::install(&title.folder).expect("install the title drive");
        title
    })
}

/// The names in `folder`.
fn entries(folder: &Path) -> BTreeSet<OsString> {
    fs::read_dir(folder)
        .expect("list the folder")
        .map(|entry| entry.expect("read an entry").file_name())
        .collect()
}

/// The method at `position` of the table of `object`.
///
/// # Safety
///
/// `object` must be a live object of retax, and `position` below the 64 entries of its table.
unsafe fn method(object: *mut c_void, position: usize) -> *const () {
    // SAFETY: the caller gives a live object, which begins with the pointer to its table.
    let table = unsafe { object.cast::<*const *const ()>().read() };
    // SAFETY: the caller gives a position inside the table.
    unsafe { table.wrapping_add(position).read() }
}

/// Calls `OpenFile` of the factory with `path`, and a result already set. Gives the `HRESULT` and the result.
fn open(path: impl AsRef<Path>) -> (i32, *mut c_void) {
    let path: Vec<u16> = path.as_ref().as_os_str().encode_wide().chain([0]).collect();
    let mut factory = null_mut();
    // SAFETY: `factory` is a local, so its address is valid for writing a pointer.
    assert_eq!(unsafe { dstorage_get_factory(null(), &raw mut factory) }, 0);
    // SAFETY: `factory` is the factory, and 4 is inside its table.
    let method = unsafe { method(factory, 4) };
    // SAFETY: position 4 is `OpenFile`, which takes the object, the path, the interface id and the result pointer.
    let open_file = unsafe {
        mem::transmute::<
            *const (),
            unsafe extern "system" fn(
                *mut c_void,
                *const u16,
                *const c_void,
                *mut *mut c_void,
            ) -> i32,
        >(method)
    };
    let mut file = dangling_mut();
    // SAFETY: `factory` is the factory, `path` ends with a NUL, and `file` is a local.
    let result = unsafe { open_file(factory, path.as_ptr(), null(), &raw mut file) };
    (result, file)
}

/// Calls `Release` of a file object, and gives the new count.
///
/// # Safety
///
/// `file` must be a live file object, and the caller gives up a reference it holds.
unsafe fn release(file: *mut c_void) -> u32 {
    // SAFETY: the caller gives a live object, and 2 is inside its table.
    let method = unsafe { method(file, 2) };
    // SAFETY: position 2 is `Release`, which takes the object and gives the new count.
    let release = unsafe {
        mem::transmute::<*const (), unsafe extern "system" fn(*mut c_void) -> u32>(method)
    };
    // SAFETY: the caller gives a live object and a reference it holds.
    unsafe { release(file) }
}

#[test]
fn a_held_file_is_shared_for_reading_only() {
    let real = title().folder.join(SHARE);
    let on_drive = format!(r"G:\{SHARE}");
    let (result, first) = open(&on_drive);
    assert_eq!(result, 0);
    assert!(!first.is_null());
    let (result, second) = open(&on_drive);
    assert_eq!(result, 0);
    let error = OpenOptions::new().write(true).open(&real).unwrap_err();
    assert_eq!(
        error.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION.cast_signed())
    );
    // SAFETY: the test holds one reference to `first` and gives it up.
    assert_eq!(unsafe { release(first) }, 0);
    // SAFETY: the test holds one reference to `second` and gives it up.
    assert_eq!(unsafe { release(second) }, 0);
    assert!(OpenOptions::new().write(true).open(&real).is_ok());
}

#[test]
fn opening_a_file_of_the_title_leaves_the_folder_as_it_was() {
    let title = title();
    let (result, file) = open(format!(r"G:\{FOLDER}"));
    assert_eq!(result, 0);
    // SAFETY: the test holds one reference and gives it up.
    assert_eq!(unsafe { release(file) }, 0);
    assert_eq!(
        fs::read(title.folder.join(FOLDER)).unwrap(),
        title.folder_file
    );
    assert_eq!(entries(&title.folder), title.entries);
}

#[test]
fn a_missing_file_gets_file_not_found_and_a_null_result() {
    let outside = title().outside.with_file_name(ABSENT);
    for path in [PathBuf::from(format!(r"G:\{ABSENT}")), outside] {
        let (result, file) = open(&path);
        assert_eq!(result, 0x8007_0002_u32.cast_signed(), "{}", path.display());
        assert!(file.is_null(), "{}", path.display());
    }
}

#[test]
fn a_file_that_is_not_on_the_title_drive_opens() {
    let (result, file) = open(&title().outside);
    assert_eq!(result, 0);
    // SAFETY: the test holds one reference and gives it up.
    assert_eq!(unsafe { release(file) }, 0);
}

#[test]
fn a_file_off_the_title_drive_is_shared_for_reading_only() {
    let path = &title().outside_share;
    let (result, file) = open(path);
    assert_eq!(result, 0);
    assert!(!file.is_null());
    let error = OpenOptions::new().write(true).open(path).unwrap_err();
    assert_eq!(
        error.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION.cast_signed())
    );
    let error = fs::remove_file(path).unwrap_err();
    assert_eq!(
        error.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION.cast_signed())
    );
    // SAFETY: the test holds one reference and gives it up.
    assert_eq!(unsafe { release(file) }, 0);
    assert!(OpenOptions::new().write(true).open(path).is_ok());
}
