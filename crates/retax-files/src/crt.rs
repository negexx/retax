//! The stand-ins of the C runtime file functions. The program uses the runtime in `ucrtbase.dll`, while the runtime of
//! this library is linked into it and has its own `errno` and streams. So each stand-in calls the function of the
//! System32 `ucrtbase.dll`, through a pointer that `install` resolves. A call with a path that is not on the title drive
//! is that function: nothing runs between the call and the return, so the result, `errno` and the last error are the
//! ones it left. A call with a path on the drive reads the title folder, or is refused with `EACCES`.

use std::ffi::{CStr, c_char, c_void};
use std::io::Write as _;
use std::mem::transmute;
use std::ptr::null_mut;
use std::sync::OnceLock;

use windows_sys::Win32::Globalization::CP_ACP;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

use crate::call_mapped;
use crate::kernel::{map, units, widen_in};
use crate::path::{on_title_drive, on_title_drive_narrow};

/// `EACCES`, the `errno` of a refused call.
const EACCES: i32 = 13;
/// `_SH_DENYWR`, the share flag of `_wfsopen` that lets no one else write to the file.
const SH_DENYWR: i32 = 0x20;

type Fopen = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void;
type Wfopen = unsafe extern "C" fn(*const u16, *const u16) -> *mut c_void;
type Wfsopen = unsafe extern "C" fn(*const u16, *const u16, i32) -> *mut c_void;
type Wstat64 = unsafe extern "C" fn(*const u16, *mut c_void) -> i32;
type Remove = unsafe extern "C" fn(*const c_char) -> i32;
type Errno = unsafe extern "C" fn() -> *mut i32;

/// The functions of the System32 `ucrtbase.dll` that the stand-ins call.
struct Ucrt {
    fopen: Fopen,
    wfopen: Wfopen,
    wfsopen: Wfsopen,
    wstat64: Wstat64,
    remove: Remove,
    errno: Errno,
}

static UCRT: OnceLock<Ucrt> = OnceLock::new();

/// Resolves the functions that the stand-ins call.
///
/// # Errors
///
/// If Windows cannot load `ucrtbase.dll` from System32, or it lacks one of the functions.
pub(crate) fn load() -> Result<(), String> {
    let library: Vec<u16> = "ucrtbase.dll\0".encode_utf16().collect();
    // SAFETY: `library` ends with a NUL, and the reserved handle is null. The flag limits the search to System32.
    let module =
        unsafe { LoadLibraryExW(library.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        return Err("cannot load ucrtbase.dll".to_string());
    }
    let symbol = |name: &CStr| {
        // SAFETY: `module` is loaded and stays so, and `name` ends with a NUL.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            .ok_or_else(|| format!("ucrtbase.dll has no function {name:?}"))
    };
    macro_rules! function {
        ($name:literal, $type:ty) => {{
            let address = symbol($name)?;
            // SAFETY: `$type` is the signature of the function of this name, and x64 has one calling convention.
            unsafe { transmute::<unsafe extern "system" fn() -> isize, $type>(address) }
        }};
    }
    let ucrt = Ucrt {
        fopen: function!(c"fopen", Fopen),
        wfopen: function!(c"_wfopen", Wfopen),
        wfsopen: function!(c"_wfsopen", Wfsopen),
        wstat64: function!(c"_wstat64", Wstat64),
        remove: function!(c"remove", Remove),
        errno: function!(c"_errno", Errno),
    };
    // A set that fails means that an earlier call already resolved the same functions.
    _ = UCRT.set(ucrt);
    Ok(())
}

/// The functions that `load` resolved. A stand-in cannot answer without them, so before that the process stops.
fn ucrt() -> &'static Ucrt {
    let Some(ucrt) = UCRT.get() else {
        // The process stops whether or not the line can be written.
        _ = writeln!(
            std::io::stderr(),
            "retax: a C runtime stand-in was called before the title drive was set up"
        );
        std::process::abort();
    };
    ucrt
}

/// `fopen`. A path on the title drive is widened with the ANSI code page and answered as `open_on_drive` answers it.
///
/// # Safety
///
/// The arguments must be what `fopen` accepts.
#[must_use]
pub unsafe extern "C" fn fopen(name: *const c_char, mode: *const c_char) -> *mut c_void {
    let ucrt = ucrt();
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive_narrow(name.cast()) } {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { (ucrt.fopen)(name, mode) };
    }
    // The mode is checked before the name is converted, so a write is refused before any work on the name. A byte that is
    // not ASCII stays outside ASCII, where no mode that is answered has a unit. A null mode becomes an empty one, which is
    // refused as well.
    let mut wide_mode = Vec::new();
    if !mode.is_null() {
        // SAFETY: the caller gives a null mode or one that ends with a NUL.
        let mode = unsafe { CStr::from_ptr(mode) };
        wide_mode.extend(mode.to_bytes().iter().copied().map(u16::from));
    }
    if !read_only_mode(&wide_mode) {
        return ucrt.refuse(null_mut());
    }
    wide_mode.push(0);
    // SAFETY: `name` ends with a NUL, as a name on the drive does.
    let Some(name) = (unsafe { widen_in(name.cast(), CP_ACP) }) else {
        return ucrt.refuse(null_mut());
    };
    call_mapped(wide_mode, |mode| {
        // The copy of the name goes to `open_on_drive`, which refuses a copy that is not on the drive.
        // SAFETY: `name` and `mode` end with a NUL.
        call_mapped(name, |name| unsafe { open_on_drive(name, mode) })
    })
}

/// `_wfopen`. On the title drive only a mode that reads is answered, and the file is not shared for writing.
///
/// # Safety
///
/// The arguments must be what `_wfopen` accepts.
#[must_use]
pub unsafe extern "C" fn wfopen(name: *const u16, mode: *const u16) -> *mut c_void {
    let ucrt = ucrt();
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { (ucrt.wfopen)(name, mode) };
    }
    // SAFETY: the caller's arguments are those of `_wfopen`, and `name` is on the drive.
    unsafe { open_on_drive(name, mode) }
}

/// The title drive part of `_wfopen`, which `fopen` also calls with its own copy of the name. A name that is not on the
/// drive is refused, and never passed to the C runtime, because the caller may have changed the name since it was
/// checked. A mode that could write is refused too.
///
/// # Safety
///
/// `name` and `mode` must each be null or end with a NUL.
unsafe fn open_on_drive(name: *const u16, mode: *const u16) -> *mut c_void {
    let ucrt = ucrt();
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        return ucrt.refuse(null_mut());
    }
    // A copy, so that the mode that is opened is the one that was checked.
    // SAFETY: the caller gives a null mode or one that ends with a NUL.
    let mut mode = unsafe { units(mode) };
    if !read_only_mode(&mode) {
        return ucrt.refuse(null_mut());
    }
    mode.push(0);
    // SAFETY: `name` is not null, so the caller gives one that ends with a NUL.
    let Some(mapped) = (unsafe { map(name) }) else {
        return ucrt.refuse(null_mut());
    };
    call_mapped(mode, |mode| {
        // SAFETY: `mapped` and `mode` end with a NUL.
        call_mapped(mapped, |mapped| unsafe {
            (ucrt.wfsopen)(mapped, mode, SH_DENYWR)
        })
    })
}

/// `_wstat64`.
///
/// # Safety
///
/// The arguments must be what `_wstat64` accepts.
#[must_use]
pub unsafe extern "C" fn wstat64(name: *const u16, buffer: *mut c_void) -> i32 {
    let ucrt = ucrt();
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive(name) } {
        // SAFETY: the caller's arguments are what the function accepts.
        return unsafe { (ucrt.wstat64)(name, buffer) };
    }
    // SAFETY: `name` ends with a NUL, as a name on the drive does.
    let Some(mapped) = (unsafe { map(name) }) else {
        return ucrt.refuse(-1);
    };
    // SAFETY: `mapped` ends with a NUL, and `buffer` is the caller's.
    call_mapped(mapped, |mapped| unsafe { (ucrt.wstat64)(mapped, buffer) })
}

/// `remove`. No file on the title drive is removed.
///
/// # Safety
///
/// `name` must be what `remove` accepts.
#[must_use]
pub unsafe extern "C" fn remove(name: *const c_char) -> i32 {
    let ucrt = ucrt();
    // SAFETY: the caller gives a null name or one that ends with a NUL.
    if !unsafe { on_title_drive_narrow(name.cast()) } {
        // SAFETY: the caller's argument is what the function accepts.
        return unsafe { (ucrt.remove)(name) };
    }
    ucrt.refuse(-1)
}

impl Ucrt {
    /// Fails a call as a read-only drive does: `failure`, with `EACCES` as `errno`.
    fn refuse<T>(&self, failure: T) -> T {
        // SAFETY: `_errno` gives the calling thread's `errno`.
        let errno = unsafe { (self.errno)() };
        // SAFETY: `errno` points to the calling thread's `errno`.
        unsafe { errno.write(EACCES) };
        failure
    }
}

/// Whether the mode of `_wfopen`, without its NUL, only reads. ucrt also takes `+`, which writes, `D`, which deletes the
/// file when it is closed, and `T` and `x`, which only a new file has a use for. So the mode is held to a list: spaces,
/// `r`, then any of `b t c n N S R`, then optionally `,`, spaces and `ccs=` with ASCII letters, digits or `-`.
fn read_only_mode(mode: &[u16]) -> bool {
    let Ok(mode) = String::from_utf16(mode) else {
        return false;
    };
    let Some(rest) = mode.trim_start_matches(' ').strip_prefix('r') else {
        return false;
    };
    let encoding = rest.trim_start_matches(['b', 't', 'c', 'n', 'N', 'S', 'R']);
    if encoding.is_empty() {
        return true;
    }
    encoding
        .strip_prefix(',')
        .and_then(|encoding| encoding.trim_start_matches(' ').strip_prefix("ccs="))
        .is_some_and(|name| {
            name.chars()
                .all(|letter| letter.is_ascii_alphanumeric() || letter == '-')
        })
}

#[cfg(test)]
mod tests {
    use std::{env, fs};

    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// `open_on_drive` refuses a path that is not on the drive, even with a write mode, and creates no file.
    #[test]
    fn open_on_drive_refuses_a_path_off_the_drive_and_creates_no_file() {
        load().expect("the C runtime functions");
        let folder = env::temp_dir().join(format!("retax-files-crt-{}", std::process::id()));
        _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).expect("create the temporary folder");
        let file = folder.join("written.bin");
        let name = wide(
            file.to_str()
                .expect("the temporary folder has a UTF-8 path"),
        );
        let mode = wide("w");
        // SAFETY: `name` and `mode` end with a NUL.
        let stream = unsafe { open_on_drive(name.as_ptr(), mode.as_ptr()) };
        // SAFETY: `_errno` gives the calling thread's `errno`.
        let errno = unsafe { (ucrt().errno)() };
        // SAFETY: `errno` points to the calling thread's `errno`.
        let errno = unsafe { errno.read() };
        let created = file.exists();
        _ = fs::remove_dir_all(&folder);
        assert_eq!((stream.is_null(), errno, created), (true, EACCES, false));
    }

    fn read_only(mode: &str) -> bool {
        read_only_mode(&mode.encode_utf16().collect::<Vec<_>>())
    }

    /// Of all the units that can follow `r`, only the listed flags keep the mode one that reads.
    #[test]
    fn only_the_listed_flags_follow_r() {
        for unit in 1..=u16::MAX {
            let listed = "btcnNSR".encode_utf16().any(|flag| flag == unit);
            for mode in [
                vec![u16::from(b'r'), unit],
                vec![u16::from(b'r'), u16::from(b'b'), unit],
            ] {
                assert_eq!(read_only_mode(&mode), listed, "{mode:?}");
            }
        }
    }

    #[test]
    fn spaces_lead_and_an_encoding_ends_a_mode() {
        for mode in [
            "r",
            "  rb",
            "rbtcnNSR",
            "r,ccs=UTF-8",
            "rt,  ccs=UTF-16LE",
            "r,ccs=UNICODE",
        ] {
            assert!(read_only(mode), "{mode:?}");
        }
        for mode in [
            "",
            " ",
            "w",
            "a",
            "R",
            "br",
            " w",
            "r,",
            "r,ccs",
            "r, ccs =UTF-8",
            "r,CCS=UTF-8",
            "r,ccs=UTF-8+",
            "r,ccs=UTF-8 D",
            "r,ccs=UTF-8,D",
            "r ,ccs=UTF-8",
            "r+,ccs=UTF-8",
            "rD,ccs=UTF-8",
        ] {
            assert!(!read_only(mode), "{mode:?}");
        }
    }
}
