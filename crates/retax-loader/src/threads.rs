//! Loads the helper DLL and reads its per-thread data. Windows gives the DLL a TLS slot and writes the
//! slot into the DLL's index. This module checks the slot, and reads the calling thread's copy of the data.
//! It also forwards thread starts and exits to a program's routines, through retax's own TLS callback.

use std::arch::asm;
use std::ffi::c_void;
use std::fs;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process;
use std::ptr::{null_mut, read_volatile, with_exposed_provenance_mut};
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{FreeLibrary, GetLastError, HMODULE};
use windows_sys::Win32::System::LibraryLoader::LoadLibraryExW;
use windows_sys::Win32::System::SystemServices::{
    DLL_PROCESS_DETACH, DLL_THREAD_ATTACH, DLL_THREAD_DETACH,
};

use crate::error::LoadError;
use crate::tls::{HELPER_INDEX_RVA, helper_dll};

/// Numbers the helper DLLs that this process writes, so that no two file names are the same.
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// `FILE_SHARE_READ`. While a handle with this share mode is open, other handles may read the file but
/// may not write or delete it. std does not export the constant.
const FILE_SHARE_READ: u32 = 0x1;

/// The index value before Windows writes the slot into it.
const UNASSIGNED_SLOT: u32 = u32::MAX;

/// A TLS slot that Windows assigned to the helper DLL, the size of the per-thread data behind it, and the module
/// that holds that data. Only `load_helper` builds one, so the slot belongs to this module. `load_helper` has checked
/// that the loading thread holds `len` bytes of data for it. Dropping the value unloads the module, which frees the
/// data, so the value is neither `Copy` nor `Clone`. `keep` gives the module up for the rest of the process instead.
#[derive(Debug)]
pub struct HelperTls {
    slot: u32,
    len: usize,
    /// The module's handle, kept as an address so that the value is `Send`.
    module: usize,
}

impl HelperTls {
    /// The slot's index in each thread's TLS array.
    #[must_use]
    pub fn slot(&self) -> u32 {
        self.slot
    }

    /// Keeps the helper DLL loaded for the rest of the process, so that its per-thread data stays valid. Without this
    /// call, dropping the value unloads the DLL.
    pub fn keep(self) {
        std::mem::forget(self);
    }

    /// This thread's copy of the helper DLL's per-thread data, or `None` if this thread has no block
    /// for it.
    ///
    /// # Safety
    ///
    /// The calling thread must have been started by Windows' normal thread start, not created with flags
    /// that skip loader setup. The function relies on the thread's TLS pointer array at `gs:[0x58]` holding
    /// an entry for this slot. Microsoft does not document that layout; `tests/helper_load.rs` checks it.
    #[must_use]
    pub unsafe fn data_on_this_thread(&self) -> Option<Vec<u8>> {
        if self.len == 0 {
            return Some(Vec::new());
        }
        let array: *const *const u8;
        // SAFETY: the `mov` reads this thread's ThreadLocalStoragePointer field at `gs:[0x58]`. This relies on
        // the thread being one that the `# Safety` section describes. The field may be null, which the code handles
        // below. The instruction writes no memory and leaves the flags alone.
        unsafe {
            asm!(
                "mov {}, gs:[0x58]",
                out(reg) array,
                options(nostack, readonly, preserves_flags),
            );
        }
        if array.is_null() {
            return None;
        }
        let index = usize::try_from(self.slot).ok()?;
        // SAFETY: `array` is not null. This relies on it holding an entry for `index`: `load_helper` checked that
        // the slot is one Windows assigned, and the `# Safety` section requires an entry for that slot.
        let entry = unsafe { array.add(index) };
        // SAFETY: `entry` is the pointer-sized, pointer-aligned entry that the previous line computed. This relies
        // on the array belonging to this thread, so no other thread reads through it.
        let block = unsafe { read_volatile(entry) };
        if block.is_null() {
            return None;
        }
        // SAFETY: `block` is not null. This relies on it being this thread's block for the helper DLL, holding
        // `self.len` bytes: the template, with no zero fill, since `helper_dll` sets SizeOfZeroFill to zero. The
        // slice is used only by the `to_vec` call on the next line, so nothing on this thread writes the block meanwhile.
        let data = unsafe { slice::from_raw_parts(block, self.len) };
        Some(data.to_vec())
    }
}

impl Drop for HelperTls {
    fn drop(&mut self) {
        free_module(with_exposed_provenance_mut::<c_void>(self.module));
    }
}

/// Writes the helper DLL for `template` into `folder`, loads it, and checks that Windows gave the calling
/// thread its data. The returned value owns the module: dropping it unloads the module, and `keep` keeps it loaded
/// for the rest of the process. An error after the module loads unloads it before the error is returned.
///
/// # Errors
///
/// Returns `Refused` if `template` is over the limit. Returns `Helper` if `folder` is not an absolute
/// path, or if the file cannot be written, read back or set up with a slot and data. Returns `Windows`
/// with the error code if `LoadLibraryExW` fails.
pub fn load_helper(
    folder: &Path,
    template: &[u8],
    characteristics: u32,
) -> Result<HelperTls, LoadError> {
    // A bare file name would make Windows search for the DLL, so the folder must be absolute.
    if !folder.is_absolute() {
        return Err(LoadError::Helper(
            "the helper folder is not an absolute path".to_string(),
        ));
    }
    let bytes = helper_dll(template, characteristics)?;
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = folder.join(format!("retax-tls-{}-{n}.dll", process::id()));
    write_new(&path, &bytes)?;
    // The hold keeps the file from being written or deleted until the module is loaded. The read-back
    // catches a change that happened between the write and the hold.
    let mut hold = open_held(&path)?;
    let mut stored = Vec::with_capacity(bytes.len());
    hold.read_to_end(&mut stored)
        .map_err(|err| io_error("cannot read the helper DLL back", &err))?;
    if stored != bytes {
        return Err(LoadError::Helper(
            "the helper DLL changed before it was loaded".to_string(),
        ));
    }
    let module = load_module(&path)?;
    // Nothing owns the module until `helper` is built, so a failed read unloads it here.
    let slot = read_slot(module).inspect_err(|_| free_module(module))?;
    // From here on, `helper` owns the module, so each error below unloads it when `helper` drops.
    let helper = HelperTls {
        slot,
        len: template.len(),
        module: module as usize,
    };
    // SAFETY: the data is read on the calling thread. This relies on that thread having been started by Windows'
    // normal thread start, as `data_on_this_thread` requires. `load_helper` is safe to call, so it does not check
    // the caller's thread. A null TLS array gives `None`, which the check below reports.
    let on_this_thread = unsafe { helper.data_on_this_thread() };
    if on_this_thread.as_deref() != Some(template) {
        return Err(LoadError::Helper(
            "Windows did not set up the data on this thread".to_string(),
        ));
    }
    drop(hold);
    Ok(helper)
}

/// Creates `path`, which must not exist yet, and writes `bytes` to it.
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), LoadError> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| io_error("cannot create the helper DLL", &err))?;
    file.write_all(bytes)
        .map_err(|err| io_error("cannot write the helper DLL", &err))
}

/// Opens `path` for reading and shares only reads, so no other handle can write or delete the file while
/// this one is open.
fn open_held(path: &Path) -> Result<fs::File, LoadError> {
    fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|err| io_error("cannot open the helper DLL", &err))
}

/// Loads the DLL at `path` into this process and returns its base address.
fn load_module(path: &Path) -> Result<HMODULE, LoadError> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that lives for the whole call. A null file handle
    // tells LoadLibraryExW to open the file itself, and zero flags select the default search.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), 0) };
    if module.is_null() {
        // SAFETY: GetLastError takes no arguments. It reads this thread's last error, which the failed call
        // has just set, and no other call has run in between.
        let code = unsafe { GetLastError() };
        return Err(LoadError::Windows {
            call: "LoadLibraryExW",
            code,
        });
    }
    Ok(module)
}

/// Unloads a module that `load_module` loaded. Only the one owner of the handle calls it, and only once.
fn free_module(module: HMODULE) {
    // SAFETY: `module` is a handle that `LoadLibraryExW` returned in `load_module`. Its one owner calls this once and does
    // not use the handle afterwards, so the handle is not freed twice. The result is ignored: if `FreeLibrary` fails, the
    // module stays loaded, which only leaks it.
    unsafe { FreeLibrary(module) };
}

/// Reads the slot that Windows wrote into the helper DLL's index. The index is in the first section, so
/// the read stays inside the mapped image.
#[allow(
    clippy::cast_ptr_alignment,
    reason = "the module base is 64 KiB aligned and HELPER_INDEX_RVA is a multiple of four, so the u32 read is aligned"
)]
fn read_slot(module: HMODULE) -> Result<u32, LoadError> {
    let base = module.cast::<u8>().cast_const();
    // SAFETY: `module` is the base of the image that LoadLibraryExW just mapped. HELPER_INDEX_RVA is inside
    // the image's one section, which the image maps, so the offset stays inside the mapping.
    let index_ptr = unsafe { base.add(HELPER_INDEX_RVA as usize) };
    // SAFETY: `index_ptr` points at four readable bytes of the mapped image, and it is 4-byte aligned: the
    // module base is 64 KiB aligned and HELPER_INDEX_RVA is a multiple of four. Windows wrote the slot
    // before LoadLibraryExW returned.
    let slot = unsafe { read_volatile(index_ptr.cast::<u32>()) };
    if slot == UNASSIGNED_SLOT {
        return Err(LoadError::Helper(
            "Windows did not assign a slot".to_string(),
        ));
    }
    Ok(slot)
}

/// A `Helper` error for a failed file operation. The text of an `io::Error` names no path.
fn io_error(what: &str, err: &io::Error) -> LoadError {
    LoadError::Helper(format!("{what}: {err}"))
}

/// A routine with the signature of a TLS callback: it takes a module handle, a reason code and a reserved pointer.
pub type TlsRoutine = unsafe extern "system" fn(*mut c_void, u32, *mut c_void);

/// The routines of the one program in this process, the module handle that they are given, and whether thread events
/// are open. They start closed, and `thread_events_open` opens them.
struct Routines {
    module: usize,
    callbacks: Vec<TlsRoutine>,
    open: AtomicBool,
}

/// The stored routines. It is null until `forward_thread_events` stores some, and again once they have been
/// stopped. A stored `Routines` is never freed, so a callback that races with a stop never reads freed memory.
static FORWARD: AtomicPtr<Routines> = AtomicPtr::new(null_mut());

/// The entries of the `.CRT$XLB` section are TLS callbacks, which Windows calls for the process and for every
/// thread. `#[used]` keeps this static in its object file. `forward_thread_events` refers to it, so the linker
/// keeps that object.
#[used]
#[unsafe(link_section = ".CRT$XLB")]
static THREAD_CALLBACK: TlsRoutine = on_thread_event;

/// Forwards thread starts and exits to `routines`, and the process detach that ends the program. Each routine
/// is called with `module` as its first argument, the reason as its second and null as its third. Thread starts
/// and exits are dropped until `thread_events_open` is called. The process detach is forwarded at once.
///
/// # Errors
///
/// Returns `Refused` if forwarding is already active. After `run_stop_routines` has stopped it, a new start is
/// accepted.
///
/// # Safety
///
/// Each routine must be sound to call with `(module, reason, null)` on any thread, until the process ends. It must
/// also tolerate these calls:
///
/// - A call that arrives after `run_stop_routines` has returned. A callback that was already running on another
///   thread can still reach a routine after the stop.
/// - A call that overlaps a call on another thread, so the two run at the same time.
/// - A call that re-enters the routine on the same thread. For example, a routine that calls `ExitProcess` makes
///   Windows call the process-detach path again, and that calls the routine again.
/// - A thread-detach that arrives after the process-detach call.
///
/// The program's image must stay mapped for the rest of the process, because a late call lands in its code.
pub unsafe fn forward_thread_events(
    module: usize,
    routines: Vec<TlsRoutine>,
) -> Result<(), LoadError> {
    // Referring to the callback here makes the linker keep the object file that holds it.
    std::hint::black_box(&raw const THREAD_CALLBACK);
    let stored = Box::into_raw(Box::new(Routines {
        module,
        callbacks: routines,
        open: AtomicBool::new(false),
    }));
    FORWARD
        .compare_exchange(null_mut(), stored, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| ())
        .map_err(|_| {
            // SAFETY: the exchange failed, so `stored` was never published. No other thread has it, and this
            // frees the box that `into_raw` gave up.
            drop(unsafe { Box::from_raw(stored) });
            LoadError::Refused("a program has already been loaded in this process".to_string())
        })
}

/// Opens thread events, so that from this call on a thread start or exit reaches the routines. `run` calls it once the
/// process-start routines have all returned. Until then, thread starts and exits are dropped, so a thread that a routine
/// starts during process attach gets no attach event, and no exit event if it exits before this call. The reason is that
/// no routine may see a thread event before its process-attach call has run. Windows would delay these events rather than
/// drop them; this loader drops them. This call does nothing if forwarding is not active.
pub fn thread_events_open() {
    let stored = FORWARD.load(Ordering::Acquire);
    if !stored.is_null() {
        // SAFETY: `stored` was published by `forward_thread_events`, which leaks it and never frees it, so it points at a
        // live `Routines`. Only its atomic `open` flag is written through this reference.
        unsafe { &*stored }.open.store(true, Ordering::Release);
    }
}

/// Calls the stored routines with `DLL_PROCESS_DETACH` and stops forwarding. Returns `false` if forwarding is
/// not active, so only the first stop does any work. A callback that was already running on another thread may
/// still call a routine after this returns. A routine must tolerate a call that arrives late, a call that overlaps
/// a call on another thread, a call that re-enters it on the same thread, and a thread-detach that arrives after
/// this process-detach call. The program's image must stay mapped for the rest of the process, because a late call
/// lands in its code.
#[must_use]
pub fn run_stop_routines() -> bool {
    stop_forwarding()
}

/// Swaps the stored routines out and calls them with `DLL_PROCESS_DETACH`. Returns `false` if there were none.
fn stop_forwarding() -> bool {
    let stored = FORWARD.swap(null_mut(), Ordering::AcqRel);
    if stored.is_null() {
        return false;
    }
    // SAFETY: `stored` was published by `forward_thread_events`, which leaks it and never frees it. Its routines
    // are sound to call on this thread, as `forward_thread_events` requires.
    unsafe { call_all(stored, DLL_PROCESS_DETACH) };
    true
}

/// Calls every routine in `stored` with `reason`, the module as the first argument and null as the third.
///
/// # Safety
///
/// `stored` must come from `forward_thread_events`, so it is never freed. Its routines must be sound to call
/// on this thread, which `forward_thread_events` required.
unsafe fn call_all(stored: *const Routines, reason: u32) {
    // SAFETY: `stored` points at a leaked `Routines` that is never freed, so the reference stays valid (see `# Safety`).
    let stored = unsafe { &*stored };
    let module = with_exposed_provenance_mut::<c_void>(stored.module);
    for &routine in &stored.callbacks {
        // SAFETY: `forward_thread_events` required each routine to be sound to call with `(module, reason, null)` on any thread.
        unsafe { routine(module, reason, null_mut()) };
    }
}

/// Whether thread events are open for `stored`, which `forward_thread_events` published and never frees.
fn thread_events_are_open(stored: *const Routines) -> bool {
    // SAFETY: `stored` was published by `forward_thread_events`, which leaks it and never frees it, so it points at a
    // live `Routines`. Only its atomic `open` flag is read through this reference.
    unsafe { &*stored }.open.load(Ordering::Acquire)
}

/// The TLS callback for the process and for every thread. Windows calls it under the loader lock. retax's own code
/// here does not panic, allocate or block. It forwards thread starts and exits once they are open, and the process
/// detach. The
/// program's routines run inside this call, so they must not block under the loader lock either.
///
/// # Safety
///
/// Windows calls this as a TLS callback, with the reason codes that it defines. The module and reserved
/// arguments are not read.
unsafe extern "system" fn on_thread_event(
    _module: *mut c_void,
    reason: u32,
    _reserved: *mut c_void,
) {
    match reason {
        DLL_THREAD_ATTACH | DLL_THREAD_DETACH => {
            let stored = FORWARD.load(Ordering::Acquire);
            if !stored.is_null() && thread_events_are_open(stored) {
                // SAFETY: `stored` was published by `forward_thread_events`, is never freed, and its routines are
                // sound to call on this thread.
                unsafe { call_all(stored, reason) };
            }
        }
        DLL_PROCESS_DETACH => {
            stop_forwarding();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// Removes a folder, and everything in it, when the test ends, even if an assertion failed.
    struct RemoveFolder(PathBuf);

    impl Drop for RemoveFolder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A new, empty folder under the system temp folder. The name carries the process id, so two test
    /// runs do not share a folder.
    fn fresh_folder() -> PathBuf {
        let base = std::env::temp_dir();
        (0..100)
            .map(|n| base.join(format!("retax-loader-threads-{}-{n}", process::id())))
            .find(|dir| fs::create_dir(dir).is_ok())
            .expect("a free folder name is found")
    }

    #[test]
    fn a_held_helper_dll_cannot_be_written_or_deleted_until_dropped() {
        let folder = fresh_folder();
        let _cleanup = RemoveFolder(folder.clone());
        let path = folder.join("held.dll");
        write_new(&path, b"held").expect("the file is created");

        let hold = open_held(&path).expect("the file opens with a read hold");
        assert!(
            fs::OpenOptions::new().write(true).open(&path).is_err(),
            "a write is refused while the hold is open"
        );
        assert!(
            fs::remove_file(&path).is_err(),
            "a delete is refused while the hold is open"
        );

        drop(hold);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("a write succeeds after the hold is dropped");
        fs::remove_file(&path).expect("a delete succeeds after the hold is dropped");
    }

    #[test]
    fn a_relative_helper_folder_is_refused_before_anything_is_written() {
        let err = load_helper(Path::new("retax-relative-folder"), &[], 0)
            .expect_err("a relative folder is refused");
        assert_eq!(
            err,
            LoadError::Helper("the helper folder is not an absolute path".to_string())
        );
    }
}

/// Tests the callback itself, by calling `on_thread_event` on the test thread. Forwarding is process-wide, so this
/// module's one test is the only test in this process that starts it.
#[cfg(test)]
mod callback_tests {
    use std::sync::atomic::AtomicUsize;

    use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;

    use super::*;

    /// The reason that the Windows SDK defines as `DLL_PROCESS_VERIFIER`. windows-sys 0.101 does not export it.
    const DLL_PROCESS_VERIFIER: u32 = 4;

    /// The most reasons that `record` keeps. Later ones are dropped.
    const CAPACITY: usize = 16;

    /// The reasons that `record` stored, in the order it stored them.
    static REASONS: [AtomicU32; CAPACITY] = [const { AtomicU32::new(0) }; CAPACITY];

    /// How many calls `record` has stored. This can be more than `CAPACITY`.
    static CURSOR: AtomicUsize = AtomicUsize::new(0);

    /// The id of the test thread. The test harness starts and stops other threads while forwarding is active,
    /// so `record` ignores the calls from every other thread.
    static TEST_THREAD: AtomicU32 = AtomicU32::new(0);

    /// The routine under test. It stores the reason of each call that comes from the test thread. It only uses
    /// atomics, so it does not panic, allocate or block.
    ///
    /// # Safety
    ///
    /// Forwarding calls this with the arguments that `forward_thread_events` documents. It reads neither pointer.
    unsafe extern "system" fn record(_module: *mut c_void, reason: u32, _reserved: *mut c_void) {
        if current_thread() != TEST_THREAD.load(Ordering::Acquire) {
            return;
        }
        let slot = CURSOR.fetch_add(1, Ordering::AcqRel);
        if let Some(stored) = REASONS.get(slot) {
            stored.store(reason, Ordering::Release);
        }
    }

    /// The id of the calling thread.
    fn current_thread() -> u32 {
        // SAFETY: GetCurrentThreadId takes no arguments and only reads the calling thread's id.
        unsafe { GetCurrentThreadId() }
    }

    /// Calls the callback on the calling thread with `reason`, as Windows calls it for a thread or process event.
    fn deliver(reason: u32) {
        // SAFETY: the callback reads neither pointer argument, and `reason` is one of the reason codes that Windows
        // defines. The call runs on the test thread, and forwarding, if it is active, calls `record`, which is sound
        // on any thread.
        unsafe { on_thread_event(null_mut(), reason, null_mut()) };
    }

    /// The reasons that `record` has stored so far, in order.
    fn recorded() -> Vec<u32> {
        let count = CURSOR.load(Ordering::Acquire).min(CAPACITY);
        REASONS
            .iter()
            .take(count)
            .map(|stored| stored.load(Ordering::Acquire))
            .collect()
    }

    #[test]
    fn the_callback_forwards_thread_events_only_once_open_and_only_the_first_process_detach() {
        TEST_THREAD.store(current_thread(), Ordering::Release);
        // SAFETY: `record` is sound to call on any thread until the process ends, which is what forwarding needs.
        // The module value is passed on and never read.
        unsafe { forward_thread_events(0x1234, vec![record as TlsRoutine]) }
            .expect("forwarding starts");

        // Until the process-start routines have returned, a thread start or exit reaches no routine.
        deliver(DLL_THREAD_ATTACH);
        deliver(DLL_THREAD_DETACH);
        assert!(
            recorded().is_empty(),
            "a thread event before the events are open reaches no routine"
        );

        thread_events_open();
        deliver(DLL_THREAD_ATTACH);
        assert_eq!(
            recorded(),
            [DLL_THREAD_ATTACH],
            "a thread start reaches the routine once the events are open"
        );

        deliver(DLL_THREAD_DETACH);
        assert_eq!(
            recorded(),
            [DLL_THREAD_ATTACH, DLL_THREAD_DETACH],
            "a thread exit reaches the routine once"
        );

        deliver(DLL_PROCESS_ATTACH);
        deliver(DLL_PROCESS_VERIFIER);
        assert_eq!(
            recorded(),
            [DLL_THREAD_ATTACH, DLL_THREAD_DETACH],
            "process attach and the verifier reason reach no routine"
        );

        deliver(DLL_PROCESS_DETACH);
        assert_eq!(
            recorded(),
            [DLL_THREAD_ATTACH, DLL_THREAD_DETACH, DLL_PROCESS_DETACH],
            "the first process detach reaches the routine once"
        );

        // The stop has cleared forwarding, so a second process detach reaches no routine.
        deliver(DLL_PROCESS_DETACH);
        assert_eq!(
            recorded(),
            [DLL_THREAD_ATTACH, DLL_THREAD_DETACH, DLL_PROCESS_DETACH],
            "a second process detach reaches no routine"
        );

        // A restart starts closed again, so a thread start reaches no routine. A process detach still does.
        // SAFETY: the same routine and contract as above.
        unsafe { forward_thread_events(0x1234, vec![record as TlsRoutine]) }
            .expect("forwarding restarts after the stop");
        deliver(DLL_THREAD_ATTACH);
        assert_eq!(
            recorded(),
            [DLL_THREAD_ATTACH, DLL_THREAD_DETACH, DLL_PROCESS_DETACH],
            "a restarted forwarding is closed until it is opened"
        );
        deliver(DLL_PROCESS_DETACH);
        assert_eq!(
            recorded(),
            [
                DLL_THREAD_ATTACH,
                DLL_THREAD_DETACH,
                DLL_PROCESS_DETACH,
                DLL_PROCESS_DETACH
            ],
            "a process detach reaches the routine before the events are open"
        );
    }
}
