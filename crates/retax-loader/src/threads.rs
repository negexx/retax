//! Loads the helper DLL and reads its per-thread data. Windows gives the DLL a TLS slot and writes the
//! slot into the DLL's index. This module checks the slot, and reads the calling thread's copy of the data.
//! It also checks that slot 0 holds a program's data, for a program that a host program loads, and forwards thread
//! starts and exits to every module's routines, through retax's own TLS callback.

use std::arch::asm;
use std::cell::Cell;
use std::ffi::c_void;
use std::fs;
use std::io::{self, Read, Write};
use std::mem::replace;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process;
use std::ptr::{null, null_mut, read_volatile, with_exposed_provenance_mut};
use std::slice;
use std::sync::atomic::{AtomicPtr, AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{FreeLibrary, GetLastError, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryExW};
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

/// The bytes of an image that hold its headers, and that `check_slot_zero` reads them from.
const FIRST_PAGE: usize = 0x1000;

/// The bytes of the NT headers from the PE signature: the signature, the file header, and the optional header with its 16
/// data directories.
const NT_HEADERS_LEN: usize = 0x108;

/// The bytes of an `IMAGE_TLS_DIRECTORY64`.
const TLS_DIRECTORY_LEN: usize = 40;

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
        // SAFETY: the caller meets the thread requirement (see `# Safety`). `load_helper` built this value from a slot
        // that Windows assigned to the helper DLL, which stays loaded while `self` lives. `self.len` is the length of
        // the DLL's per-thread data: the template, with no zero fill, since `helper_dll` sets SizeOfZeroFill to zero.
        unsafe { slot_data(self.slot, self.len) }
    }
}

/// This thread's first `len` bytes of per-thread data in the TLS slot `slot`, or `None` if this thread has no block for
/// it.
///
/// # Safety
///
/// The calling thread must have been started by Windows' normal thread start, not created with flags that skip loader
/// setup. `slot` must be the slot of a module that is loaded in this process, and that module's per-thread data must be
/// at least `len` bytes long. The function relies on the thread's TLS pointer array at `gs:[0x58]` holding an entry for
/// the slot. Microsoft does not document that layout; `tests/helper_load.rs` checks it.
unsafe fn slot_data(slot: u32, len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    let array: *const *const u8;
    // SAFETY: the `mov` reads this thread's ThreadLocalStoragePointer field at `gs:[0x58]`. This relies on the thread
    // being one that the `# Safety` section describes. The field may be null, which the code handles below. The
    // instruction writes no memory and leaves the flags alone.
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
    let index = usize::try_from(slot).ok()?;
    // SAFETY: `array` is not null. This relies on it holding an entry for `index`: the `# Safety` section requires
    // `slot` to be the slot of a loaded module.
    let entry = unsafe { array.add(index) };
    // SAFETY: `entry` is the pointer-sized, pointer-aligned entry that the previous line computed. This relies on the
    // array belonging to this thread, so no other thread reads through it.
    let block = unsafe { read_volatile(entry) };
    if block.is_null() {
        return None;
    }
    // SAFETY: `block` is not null. This relies on it being this thread's block for the module in `slot`, which holds at
    // least `len` bytes (see `# Safety`). The slice is used only by the `to_vec` call on the next line, so nothing on
    // this thread writes the block meanwhile.
    let data = unsafe { slice::from_raw_parts(block, len) };
    Some(data.to_vec())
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

/// Checks that slot 0 on this thread holds `template`, the per-thread data of the program, and that it is there for this
/// process's executable. The executable is a host program whose own per-thread data is the program's, so that the program
/// finds it in slot 0. The checks are made in this order: the executable's headers, that it has per-thread data, that
/// Windows gave it slot 0, and then the data. The slot number comes before the data: with another slot number, slot 0
/// holds another module's block, which may be shorter than `template`.
///
/// The calling thread must have been started by Windows' normal thread start, as for `load_helper`.
///
/// The executable must be an image that Windows loaded. The directory and the index are read only where they lie below
/// `SizeOfImage`, which the checks enforce. `SizeOfImage` does not promise that every page in it is mapped, and this
/// function does not check that. The reads are sound because Windows itself reads the executable's TLS directory and writes
/// its TLS index when it starts the process, so both are mapped. The first page holds the headers, which Windows reads when
/// it loads the image. The block that Windows makes for each thread is End - Start plus the zero fill long. With the zero
/// fill checked to be 0, that block is `template.len()` bytes long, and only unsafe code could change those pages afterwards.
///
/// # Errors
///
/// Returns `Refused` if the executable's headers cannot be read, if it has no per-thread data, if its per-thread data has
/// a zero fill, if Windows did not give it slot 0, or if slot 0 does not hold `template`.
pub(crate) fn check_slot_zero(template: &[u8]) -> Result<(), LoadError> {
    // SAFETY: a null name asks for the handle of this process's executable. GetModuleHandleW takes the name of a module, and
    // a null name gives the executable's handle. The call reads no memory through the name.
    let module = unsafe { GetModuleHandleW(null()) };
    let base = module.cast::<u8>().cast_const();
    if base.is_null() {
        return Err(unreadable_host());
    }
    // SAFETY: `base` is the executable's image, which stays mapped for the life of the process. The first page holds the
    // headers, which Windows reads when it loads the image, so the page is mapped and readable. Nothing in retax writes them.
    let first_page = unsafe { slice::from_raw_parts(base, FIRST_PAGE) };
    let directory_at = tls_directory_at(first_page)?;
    // SAFETY: the directory's 40 bytes lie below `SizeOfImage` (`tls_directory_at` checked them), so they are inside the
    // image. Windows reads this directory when it starts the process, so its pages are mapped. An array of bytes needs no
    // alignment.
    let directory = unsafe {
        read_volatile(image_address(base, directory_at.rva)?.cast::<[u8; TLS_DIRECTORY_LEN]>())
    };
    let index_rva = index_at(&directory, base.addr() as u64, directory_at.size_of_image)?;
    // SAFETY: the four bytes lie below `SizeOfImage` (`index_at` checked them), so they are inside the image. Windows
    // writes this index when it starts the process, so its page is mapped. An array of bytes needs no alignment.
    let index = unsafe { read_volatile(image_address(base, index_rva)?.cast::<[u8; 4]>()) };
    // The index is confirmed to be 0 here, before slot 0 is read.
    check_directory_and_index(&directory, u32::from_le_bytes(index), template.len())?;
    // SAFETY: the calling thread was started the normal way, as this function requires. Slot 0 is the executable's, as
    // its index says (checked above). Windows makes each thread's block for the executable as End - Start plus the zero
    // fill long. `template.len()` is End - Start of the directory and the zero fill is 0 (both checked above), so the
    // block is `template.len()` bytes and the read stays inside it. Only unsafe code could change those pages afterwards.
    if unsafe { slot_data(0, template.len()) }.as_deref() != Some(template) {
        return Err(wrong_data());
    }
    Ok(())
}

/// Where the executable's TLS directory is, and `SizeOfImage`, which bounds every read of the executable's image.
#[derive(Debug, PartialEq, Eq)]
struct DirectoryAt {
    /// The directory's RVA. Its `TLS_DIRECTORY_LEN` bytes lie inside the image.
    rva: u32,
    /// `SizeOfImage`.
    size_of_image: u32,
}

/// Reads the executable's headers from `first_page`, the first page of its image, and returns where its TLS directory is.
/// Nothing here reads the image itself.
///
/// # Errors
///
/// Returns `Refused` if the headers do not lie in the page or are not a PE32+ header with at least ten data directories,
/// if the executable has no TLS directory, or if the directory does not lie inside the image.
fn tls_directory_at(first_page: &[u8]) -> Result<DirectoryAt, LoadError> {
    let e_lfanew = u32::from_le_bytes(field(first_page, 0x3C)?);
    // All of the headers that are read must lie in the first page, so `e_lfanew` is at most 0x1000 - 0x108.
    let headers: &[u8; NT_HEADERS_LEN] = usize::try_from(e_lfanew)
        .ok()
        .and_then(|at| first_page.get(at..))
        .and_then(<[u8]>::first_chunk)
        .ok_or_else(unreadable_host)?;
    let magic = u16::from_le_bytes(field(headers, 0x18)?);
    let directories = u32::from_le_bytes(field(headers, 0x84)?);
    if magic != 0x20B || directories < 10 {
        return Err(unreadable_host());
    }
    let size_of_image = u32::from_le_bytes(field(headers, 0x50)?);
    // Data directory 9 is the TLS directory.
    let tls_rva = u32::from_le_bytes(field(headers, 0xD0)?);
    if tls_rva == 0 {
        return Err(LoadError::Refused(
            "the host has no per-thread data".to_string(),
        ));
    }
    let end = u64::from(tls_rva)
        .checked_add(TLS_DIRECTORY_LEN as u64)
        .ok_or_else(unreadable_host)?;
    if end > u64::from(size_of_image) {
        return Err(unreadable_host());
    }
    Ok(DirectoryAt {
        rva: tls_rva,
        size_of_image,
    })
}

/// The RVA of the TLS index, which the directory gives as a VA. The index's four bytes must lie inside the image, which is
/// `size_of_image` bytes long from `base`, and the VA must not be below `base`.
///
/// # Errors
///
/// Returns `Refused` if the index is below `base` or its four bytes do not lie inside the image.
fn index_at(
    directory: &[u8; TLS_DIRECTORY_LEN],
    base: u64,
    size_of_image: u32,
) -> Result<u32, LoadError> {
    let index_va = u64::from_le_bytes(field(directory, 16)?);
    let rva = index_va.checked_sub(base).ok_or_else(unreadable_host)?;
    let end = rva.checked_add(4).ok_or_else(unreadable_host)?;
    if end > u64::from(size_of_image) {
        return Err(unreadable_host());
    }
    u32::try_from(rva).map_err(|_| unreadable_host())
}

/// Checks the executable's TLS index and its data. The index must be 0, the slot that Windows gave the executable. The
/// directory's zero fill must be 0, and its data, End - Start bytes, must be `template_len` bytes long.
///
/// # Errors
///
/// Returns `Refused` if the index is not 0, if the zero fill is not 0, or if the length of the data differs from
/// `template_len`.
fn check_directory_and_index(
    directory: &[u8; TLS_DIRECTORY_LEN],
    index: u32,
    template_len: usize,
) -> Result<(), LoadError> {
    if index != 0 {
        return Err(LoadError::Refused(
            "Windows did not give the host slot 0".to_string(),
        ));
    }
    // The zero fill would make the block longer than End - Start, which the length check below does not cover. Retax's
    // host has none, so a host that has one is refused.
    let zero_fill = u32::from_le_bytes(field(directory, 32)?);
    if zero_fill != 0 {
        return Err(LoadError::Refused(
            "the host's per-thread data has a zero fill, which the check cannot compare"
                .to_string(),
        ));
    }
    let start = u64::from_le_bytes(field(directory, 0)?);
    let end = u64::from_le_bytes(field(directory, 8)?);
    let len = end.checked_sub(start);
    if len != u64::try_from(template_len).ok() {
        return Err(wrong_data());
    }
    Ok(())
}

/// The address of the byte `rva` bytes above `base`, the executable's image base. The caller checks that the bytes it reads
/// lie inside the image.
fn image_address(base: *const u8, rva: u32) -> Result<*const u8, LoadError> {
    let offset = usize::try_from(rva).map_err(|_| unreadable_host())?;
    Ok(base.wrapping_add(offset))
}

/// The `N` bytes at `at` in `bytes`, a part of the executable's headers or of its TLS directory.
fn field<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], LoadError> {
    bytes
        .get(at..)
        .and_then(<[u8]>::first_chunk)
        .copied()
        .ok_or_else(unreadable_host)
}

/// The refusal for an executable whose headers do not lie where a PE image has them.
fn unreadable_host() -> LoadError {
    LoadError::Refused("the host's headers cannot be read".to_string())
}

/// The refusal for an executable whose slot 0 does not hold the program's per-thread data.
fn wrong_data() -> LoadError {
    LoadError::Refused("slot 0 does not hold the program's per-thread data".to_string())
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

/// A DLL's entry point, `DllMain`: it takes the module handle, a reason code and a reserved pointer, and returns whether it
/// succeeded. The result matters only for the process attach, which `Loaded::run` calls itself.
pub type DllEntry = unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> i32;

/// The routines of one module: the handle that they are given (the module's base address), its thread routines in order,
/// and its entry point, if it has one. The program has no entry point here, because `run` calls the program's own.
#[derive(Clone)]
pub(crate) struct ModuleRoutines {
    pub(crate) module: usize,
    pub(crate) tls: Vec<TlsRoutine>,
    pub(crate) entry: Option<DllEntry>,
}

/// Thread events of a `Routines`: not open yet, open, or closed by a stop, which is for good.
const EVENTS_NOT_OPEN: u8 = 0;
const EVENTS_OPEN: u8 = 1;
const EVENTS_CLOSED: u8 = 2;

/// The routines of the modules in this process, the DLLs in start order and the program last, how many of them have
/// started, and whether thread events are open. They start not open, with none started, `thread_events_open` opens them,
/// and a manual stop closes them. `for_each_call` reads the three lists that follow `modules`, which `new` derives from
/// it once, so that the callback has nothing to build.
struct Routines {
    modules: Vec<ModuleRoutines>,
    /// How many thread routines each module has.
    tls_counts: Vec<usize>,
    /// Whether each module has an entry point.
    has_entry: Vec<bool>,
    /// The indices of the DLLs in the order in which Windows maps them, which is the order of a thread attach.
    attach_order: Vec<usize>,
    /// How many modules have finished their process attach, counted in start order. The program counts only once all
    /// the others do. Only a process detach and a thread event read it, to leave out the modules that never started.
    started: AtomicUsize,
    /// The address that an entry point gets as its reserved argument at a process detach. Zero is null.
    detach_reserved: usize,
    /// One of `EVENTS_NOT_OPEN`, `EVENTS_OPEN` and `EVENTS_CLOSED`.
    events: AtomicU8,
}

impl Routines {
    /// The routines of `modules`, with `started` of them started. `started` is cut to the number of modules.
    fn new(
        modules: Vec<ModuleRoutines>,
        attach_order: Vec<usize>,
        detach_reserved: usize,
        started: usize,
    ) -> Self {
        let started = started.min(modules.len());
        Self {
            tls_counts: modules.iter().map(|module| module.tls.len()).collect(),
            has_entry: modules
                .iter()
                .map(|module| module.entry.is_some())
                .collect(),
            modules,
            attach_order,
            started: AtomicUsize::new(started),
            detach_reserved,
            events: AtomicU8::new(EVENTS_NOT_OPEN),
        }
    }

    /// Records that `count` modules have started. The count only grows, and it stops at the number of modules.
    fn mark_started(&self, count: usize) {
        self.started
            .fetch_max(count.min(self.modules.len()), Ordering::AcqRel);
    }
}

/// Whether `order` lists each of the DLLs once, for `module_count` modules of which the program is the last. A DLL's index
/// is below the program's, so a list that is the right length and holds only such indices, each once, is a complete order.
fn attach_order_is_valid(module_count: usize, order: &[usize]) -> bool {
    let dlls = module_count.saturating_sub(1);
    if order.len() != dlls {
        return false;
    }
    let mut seen = vec![false; dlls];
    order.iter().all(|&module| {
        seen.get_mut(module)
            .is_some_and(|slot| !replace(slot, true))
    })
}

/// The stored routines. It is null until `publish` stores some, and again once they have been
/// stopped. A stored `Routines` is never freed, so a callback that races with a stop never reads freed memory.
static FORWARD: AtomicPtr<Routines> = AtomicPtr::new(null_mut());

/// How many thread starts and exits the TLS callback is handling now. `run_stop_routines` waits for them.
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// How much of `IN_FLIGHT` is this thread's. A routine may call `run_stop_routines` from inside a notification, and
    /// that stop must not wait for itself. The value is constant at the start and has no destructor, so reading and
    /// writing it in the TLS callback allocates nothing, takes no lock and cannot panic.
    static OWN_IN_FLIGHT: Cell<usize> = const { Cell::new(0) };
}

/// The longest that `run_stop_routines` waits for the notifications that are running, so that one that never returns
/// cannot hang the stop.
const STOP_WAIT: Duration = Duration::from_secs(5);

/// One thread start or exit that the TLS callback is handling. It is counted from `enter` until it is dropped.
struct Notification;

impl Notification {
    fn enter() -> Self {
        OWN_IN_FLIGHT.set(OWN_IN_FLIGHT.get().saturating_add(1));
        // SeqCst: see `on_thread_event`.
        IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Notification {
    fn drop(&mut self) {
        // SeqCst: the stop that reads the lower count also sees everything that the routines wrote.
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        OWN_IN_FLIGHT.set(OWN_IN_FLIGHT.get().saturating_sub(1));
    }
}

/// Waits until `in_flight` is no more than `own`, the caller's part of it, or until `limit` has passed.
fn wait_for_others(in_flight: &AtomicUsize, own: usize, limit: Duration) {
    let start = Instant::now();
    // SeqCst: see `on_thread_event`.
    while in_flight.load(Ordering::SeqCst) > own && start.elapsed() < limit {
        thread::sleep(Duration::from_millis(1));
    }
}

/// The entries of the `.CRT$XLB` section are TLS callbacks, which Windows calls for the process and for every
/// thread. `#[used]` keeps this static in its object file. `publish` refers to it, so the linker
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
///   thread, and that outlived the stop's wait, can still reach a routine after the stop.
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
    // One module, which is the program, with no entry point, already started: its process detach is forwarded at once, as
    // it always has been. Its routines get a null reserved argument, as always.
    publish(
        vec![ModuleRoutines {
            module,
            tls: routines,
            entry: None,
        }],
        Vec::new(),
        0,
        1,
    )
}

/// Forwards thread starts and exits, and the process detach, to the routines of several modules: DLLs in start order and
/// the program last. `attach_order` holds the indices of the DLLs in the order in which Windows maps them, which is the order
/// of a thread attach, and it must list each DLL once. The calls start with no module started, so a process detach reaches
/// nothing until `mark_started` says that modules have started. Thread starts and exits are dropped until
/// `thread_events_open` is called. Each module's routines are called with the module's `module` value as their first
/// argument, the reason as the second, and null as the third, except that an entry point gets `detach_reserved` as the third
/// at a process detach. That is the address of a block that stands for the reserved argument that Windows gives a DLL's
/// entry point when the process ends; zero is null. The order of the calls is `for_each_call`'s, which is the order that
/// Windows was seen to use.
///
/// # Errors
///
/// Returns `Refused` if forwarding is already active (after `run_stop_routines` has stopped it, a new start is accepted), or
/// if `attach_order` does not list each DLL once.
///
/// # Safety
///
/// Each routine must be sound to call with `(module, reason, null)` on any thread, until the process ends, and each entry
/// point with `(module, reason, null or detach_reserved)`. Each must also tolerate these calls:
///
/// - A call that arrives after `run_stop_routines` has returned. A callback that was already running on another
///   thread, and that outlived the stop's wait, can still reach a routine after the stop.
/// - A call that overlaps a call on another thread, so the two run at the same time.
/// - A call that re-enters the routine on the same thread. For example, a routine that calls `ExitProcess` makes
///   Windows call the process-detach path again, and that calls the routine again.
/// - A thread-detach that arrives after the process-detach call.
///
/// The images of all the modules must stay mapped for the rest of the process, because a late call lands in their code.
/// `detach_reserved` must be zero or the address of a block that stays valid for the rest of the process.
pub(crate) unsafe fn forward_modules(
    modules: Vec<ModuleRoutines>,
    attach_order: Vec<usize>,
    detach_reserved: usize,
) -> Result<(), LoadError> {
    publish(modules, attach_order, detach_reserved, 0)
}

/// Stores the routines for the callback, with `started` of the modules started, once the attach order has been checked. The
/// callers' `# Safety` sections are what make the stored routines sound to call.
fn publish(
    modules: Vec<ModuleRoutines>,
    attach_order: Vec<usize>,
    detach_reserved: usize,
    started: usize,
) -> Result<(), LoadError> {
    if !attach_order_is_valid(modules.len(), &attach_order) {
        return Err(LoadError::Refused(
            "the attach order does not list each DLL once".to_string(),
        ));
    }
    // Referring to the callback here makes the linker keep the object file that holds it.
    std::hint::black_box(&raw const THREAD_CALLBACK);
    let stored = Box::into_raw(Box::new(Routines::new(
        modules,
        attach_order,
        detach_reserved,
        started,
    )));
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
/// drop them; this loader drops them. This call does nothing if forwarding is not active, or once `run_stop_routines`
/// has begun to stop it.
pub fn thread_events_open() {
    let stored = FORWARD.load(Ordering::Acquire);
    if !stored.is_null() {
        // SAFETY: `stored` was published by `publish`, which leaks it and never frees it, so it points at a
        // live `Routines`. Only its atomic `events` value is written through this reference.
        let events = &unsafe { &*stored }.events;
        // The routines stay stored while a stop waits, so this must not reopen what the stop closed. The exchange
        // fails unless the events were never open. SeqCst: see `on_thread_event`.
        let _already_open_or_closed = events.compare_exchange(
            EVENTS_NOT_OPEN,
            EVENTS_OPEN,
            Ordering::SeqCst,
            Ordering::Acquire,
        );
    }
}

/// Records that the first `count` modules have finished their process attach, in start order, so that a process detach and
/// the thread events reach them. The program, the last module, counts only when all the modules do, so `count` equal to the
/// number of modules includes it. The count only grows and stops at the number of modules. This does nothing if forwarding
/// is not active.
///
/// Only `Loaded::run` may call this, because it alone knows which modules have finished their process attach, and a call
/// that is early would let a process detach reach a module that never started.
pub(crate) fn mark_started(count: usize) {
    let stored = FORWARD.load(Ordering::Acquire);
    if !stored.is_null() {
        // SAFETY: `stored` was published by `publish`, which leaks it and never frees it, so it points at a live
        // `Routines`. Only its atomic `started` count is written through this reference.
        unsafe { &*stored }.mark_started(count);
    }
}

/// Stops forwarding and calls the stored routines with `DLL_PROCESS_DETACH`. Returns `true` if this call made those
/// calls. Returns `false` if forwarding is not active, or if they were taken from this call while it waited (see below),
/// so they are made only once.
///
/// From the start of the stop, no new thread start or exit reaches a routine. Before the process-detach calls, the stop
/// waits for those that are running on other threads, so that a module does not get both at once. The wait ends after
/// five seconds: then the calls are made anyway, and a notification that is still running overlaps them and may call a
/// routine after this returns. So a caller must not hold a lock that a routine takes in a thread start or exit.
///
/// The routines stay stored during the wait. If `ExitProcess` is called then, from a thread start or by another
/// thread, the process detach that it causes makes the calls at once and this does not return, so the started
/// modules are still stopped. A thread that ends inside a notification stays counted, so a later stop waits the full
/// five seconds. Once this call has taken the routines, an `ExitProcess` on another thread can end this one
/// before every call is made. Inside a thread exit, `ExitProcess` was seen to end the process in Windows itself, before
/// any process detach, with or without a stop (build 26300, ADR 0004).
///
/// A routine may call this from inside a thread start or exit. The stop does not wait for that notification, whose
/// remaining calls are made after this returns. If another stop is waiting for that notification, this one makes the
/// process-detach calls and the other returns `false`.
///
/// A routine must tolerate a call that arrives late, a call that overlaps a call on another thread, a call that
/// re-enters it on the same thread, and a thread-detach that arrives after this process-detach call. The program's image
/// must stay mapped for the rest of the process, because a late call lands in its code.
#[must_use]
pub fn run_stop_routines() -> bool {
    stop_forwarding(|| wait_for_others(&IN_FLIGHT, OWN_IN_FLIGHT.get(), STOP_WAIT))
}

/// The manual stop. Closes thread events for the stored routines, calls `wait`, and then takes the routines and calls
/// them with `DLL_PROCESS_DETACH`. The routines stay stored during `wait`, so that a process detach from the callback
/// still finds them. Returns `false` if there were none, and does not call `wait`. Returns `false` too if they were
/// taken during `wait`, by that process detach or by another stop, which then makes the calls.
fn stop_forwarding(wait: impl FnOnce()) -> bool {
    let stored = FORWARD.load(Ordering::Acquire);
    if stored.is_null() {
        return false;
    }
    // SAFETY: `stored` was published by `publish`, which leaks it and never frees it, so it points at a live
    // `Routines`. Only its atomic `events` value is written through this reference.
    // SeqCst: see `on_thread_event`.
    unsafe { &*stored }
        .events
        .store(EVENTS_CLOSED, Ordering::SeqCst);
    wait();
    // Only the routines that were closed above are taken, not a set that was published during `wait`. A stored
    // `Routines` is never freed, so no later set has the same address.
    if FORWARD
        .compare_exchange(stored, null_mut(), Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    // SAFETY: `stored` was published by `publish`, which leaks it and never frees it. Its routines and entry points
    // are sound to call on this thread, as the callers of `publish`, `forward_thread_events` and `forward_modules`,
    // require.
    unsafe { call_all(stored, DLL_PROCESS_DETACH) };
    true
}

/// Calls the routines of the modules that have started, in the order of `for_each_call`, with `reason`, the module's handle
/// as the first argument and null as the third. An entry point gets `detach_reserved` as the third at a process detach.
/// This runs inside the TLS callback under the loader lock, so it allocates nothing and does not panic.
///
/// # Safety
///
/// `stored` must come from `publish`, so it is never freed, or point at a `Routines` that lives through the call. Its
/// routines and entry points must be sound to call on this thread, which `forward_thread_events` and `forward_modules`
/// required.
unsafe fn call_all(stored: *const Routines, reason: u32) {
    // SAFETY: `stored` points at a `Routines` that is never freed or that outlives the call, so the reference stays valid
    // (see `# Safety`).
    let stored = unsafe { &*stored };
    let started = stored.started.load(Ordering::Acquire);
    let entry_reserved = if reason == DLL_PROCESS_DETACH {
        with_exposed_provenance_mut::<c_void>(stored.detach_reserved)
    } else {
        null_mut()
    };
    for_each_call(
        &stored.tls_counts,
        &stored.has_entry,
        &stored.attach_order,
        started,
        reason,
        |call| match call {
            Call::Tls(module, index) => {
                let found = stored
                    .modules
                    .get(module)
                    .and_then(|routines| Some((routines.module, *routines.tls.get(index)?)));
                if let Some((handle, routine)) = found {
                    let handle = with_exposed_provenance_mut::<c_void>(handle);
                    // SAFETY: the routine is sound to call with `(module, reason, null)` on any thread, as the `# Safety`
                    // section of `forward_thread_events` and `forward_modules` requires.
                    unsafe { routine(handle, reason, null_mut()) };
                }
            }
            Call::Entry(module) => {
                let found = stored
                    .modules
                    .get(module)
                    .and_then(|routines| Some((routines.module, routines.entry?)));
                if let Some((handle, entry)) = found {
                    let handle = with_exposed_provenance_mut::<c_void>(handle);
                    // SAFETY: the entry point is sound to call with `(module, reason, null or the detach reserved
                    // argument)` on any thread, as the `# Safety` section of `forward_modules` requires. Its result only
                    // matters for a process attach, which this function never makes.
                    unsafe { entry(handle, reason, entry_reserved) };
                }
            }
        },
    );
}

/// One call that a thread event or a process detach makes: a thread routine of a module (by its index in the module's
/// list), or the module's entry point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Tls(usize, usize),
    Entry(usize),
}

/// Gives `visit` each call that `reason` makes, in the order that Windows was seen to use (ADR 0004, from the order test).
/// There are `tls_counts.len()` modules: the DLLs in start order, and the program last, as the module with the highest
/// index. `tls_counts` and `has_entry` give each module's thread routines and whether it has an entry point; a module past
/// the end of `has_entry` has none. `attach_order` holds the indices of the DLLs in the order Windows mapped them; it must
/// list each DLL once, and an index that is not a DLL's is skipped. `started` is how many modules have finished their
/// process attach, counted in start order, so the program counts only once all of them have.
///
/// - Thread attach: the started DLLs in `attach_order`, then the program. Process attach is not made here, because `run`
///   makes it in dependency order.
/// - Thread detach and process detach: the started DLLs in reverse start order, then the program.
/// - Any other reason: no call.
///
/// Within a module the thread routines come first, in order, then the entry point.
///
/// The order of a thread attach was observed for two DLLs only. It is not proven for three or more: Windows may map a
/// larger graph in another way than `attach_order` records.
///
/// This runs inside the TLS callback, under the loader lock, so it allocates nothing and does not panic.
fn for_each_call(
    tls_counts: &[usize],
    has_entry: &[bool],
    attach_order: &[usize],
    started: usize,
    reason: u32,
    mut visit: impl FnMut(Call),
) {
    let count = tls_counts.len();
    // The program is the last module, and the DLLs before it are the ones with an index below `dlls`.
    let dlls = count.saturating_sub(1);
    let started_dlls = started.min(dlls);
    let program_started = count > 0 && started == count;
    match reason {
        DLL_THREAD_ATTACH => {
            for &module in attach_order {
                if module < started_dlls {
                    visit_module(module, tls_counts, has_entry, &mut visit);
                }
            }
        }
        DLL_THREAD_DETACH | DLL_PROCESS_DETACH => {
            for module in (0..started_dlls).rev() {
                visit_module(module, tls_counts, has_entry, &mut visit);
            }
        }
        _ => return,
    }
    if program_started {
        visit_module(dlls, tls_counts, has_entry, &mut visit);
    }
}

/// Gives `visit` the calls of one module: its thread routines in order, then its entry point if it has one.
fn visit_module(
    module: usize,
    tls_counts: &[usize],
    has_entry: &[bool],
    visit: &mut impl FnMut(Call),
) {
    for index in 0..tls_counts.get(module).copied().unwrap_or(0) {
        visit(Call::Tls(module, index));
    }
    if has_entry.get(module).copied().unwrap_or(false) {
        visit(Call::Entry(module));
    }
}

/// Whether thread events are open for `stored`, which `publish` published and never frees.
fn thread_events_are_open(stored: *const Routines) -> bool {
    // SAFETY: `stored` was published by `publish`, which leaks it and never frees it, so it points at a
    // live `Routines`. Only its atomic `events` value is read through this reference.
    // SeqCst: see `on_thread_event`.
    unsafe { &*stored }.events.load(Ordering::SeqCst) == EVENTS_OPEN
}

/// The TLS callback for the process and for every thread. Windows calls it under the loader lock. retax's own code
/// here does not panic, allocate or block. It forwards thread starts and exits once they are open, and the process
/// detach. Every module's routines run inside this call, so they must not block under the loader lock either.
///
/// A thread start or exit is counted in `IN_FLIGHT` from before it looks whether thread events are open until its calls
/// have returned. `run_stop_routines` runs outside the loader lock, so it can run at the same time: it closes the events
/// and then reads the count. The add and the load of the events here, and the store that closes them and the read of the
/// count there, are all `SeqCst`, so they have one order that every thread agrees on. If the load here finds the events
/// open, it comes before the store in that order, so the add does too, and the stop's read of the count includes this
/// call until it is taken off. Otherwise the load finds them not open, and no routine is called.
///
/// The process detach here takes the routines at once, even while a stop is waiting, and never waits itself. Windows
/// holds the loader lock, which a running notification may need, and a thread that ended inside a notification leaves
/// the count above zero for good.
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
            // Counted until the end of this arm.
            let _running = Notification::enter();
            let stored = FORWARD.load(Ordering::Acquire);
            if !stored.is_null() && thread_events_are_open(stored) {
                // SAFETY: `stored` was published by `publish`, is never freed, and its routines are
                // sound to call on this thread.
                unsafe { call_all(stored, reason) };
            }
        }
        DLL_PROCESS_DETACH => {
            let stored = FORWARD.swap(null_mut(), Ordering::AcqRel);
            if !stored.is_null() {
                // SAFETY: `stored` was published by `publish`, is never freed, and its routines and entry points
                // are sound to call on this thread.
                unsafe { call_all(stored, DLL_PROCESS_DETACH) };
            }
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
    fn a_stop_does_not_wait_for_its_own_notifications() {
        let in_flight = AtomicUsize::new(1);
        let start = Instant::now();
        wait_for_others(&in_flight, 1, Duration::from_secs(10));
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_stop_gives_up_on_a_notification_that_does_not_return() {
        let in_flight = AtomicUsize::new(1);
        let limit = Duration::from_millis(50);
        let start = Instant::now();
        wait_for_others(&in_flight, 0, limit);
        assert!(start.elapsed() >= limit);
    }

    /// The bytes of per-thread data that each thread of this test binary has, as its file on disk says.
    fn own_template_len() -> usize {
        let path = std::env::current_exe().expect("the test binary has a path");
        let file = fs::read(path).expect("the test binary can be read");
        let pe = retax_pe::parse(&file).expect("the test binary is a PE image");
        let tls = pe.tls.expect("the test binary has per-thread data");
        let data = tls
            .raw_data_end_va
            .checked_sub(tls.raw_data_start_va)
            .and_then(|data| data.checked_add(u64::from(tls.size_of_zero_fill)))
            .expect("the data ends after it starts");
        usize::try_from(data).expect("the data fits in memory")
    }

    /// The TLS index that Windows wrote for the test binary, read from its image in memory. The index's address comes
    /// from the file, as `own_template_len` reads it, as an RVA below the preferred base.
    fn own_index() -> u32 {
        let path = std::env::current_exe().expect("the test binary has a path");
        let file = fs::read(path).expect("the test binary can be read");
        let pe = retax_pe::parse(&file).expect("the test binary is a PE image");
        let tls = pe.tls.expect("the test binary has per-thread data");
        let rva = tls
            .address_of_index_va
            .checked_sub(pe.image_base)
            .and_then(|rva| usize::try_from(rva).ok())
            .expect("the index lies in the image");
        // SAFETY: a null name gives the handle of this process's executable, and the call reads no memory through the name.
        let base = unsafe { GetModuleHandleW(null()) }
            .cast::<u8>()
            .cast_const();
        // SAFETY: the test binary's index is four bytes inside its image, which stays mapped, and Windows wrote it when it
        // started the process. An array of bytes needs no alignment.
        let index = unsafe { read_volatile(base.wrapping_add(rva).cast::<[u8; 4]>()) };
        u32::from_le_bytes(index)
    }

    #[test]
    fn slot_zero_passes_the_check_for_what_it_holds_and_not_with_one_byte_changed() {
        // Slot 0 is the test binary's own only if its index is 0. That is checked before slot 0 is read, since another
        // index would name another module's block.
        assert_eq!(own_index(), 0, "the test binary's TLS index");
        let len = own_template_len();
        // SAFETY: the test harness started this thread the normal way. Slot 0 is the test binary's, and `len` is the
        // length of its per-thread data.
        let mut held = unsafe { slot_data(0, len) }.expect("this thread has a block");
        assert_eq!(check_slot_zero(&held), Ok(()));

        *held
            .last_mut()
            .expect("the test binary has per-thread data") ^= 1;
        assert_eq!(
            check_slot_zero(&held),
            Err(LoadError::Refused(
                "slot 0 does not hold the program's per-thread data".to_string()
            ))
        );
    }

    /// Writes `value` at `at` in `bytes`. The test's synthetic headers and directories are built with it.
    fn put(bytes: &mut [u8], at: usize, value: &[u8]) {
        bytes[at..][..value.len()].copy_from_slice(value);
    }

    /// The first page of a PE32+ image: `e_lfanew` is `e_lfanew`, the NT headers there have `magic`, `directories` data
    /// directories and `size_of_image`, and data directory 9 is at `tls_rva` with a size of 40.
    fn header_page(
        e_lfanew: u32,
        magic: u16,
        directories: u32,
        size_of_image: u32,
        tls_rva: u32,
    ) -> Vec<u8> {
        let mut page = vec![0u8; FIRST_PAGE];
        put(&mut page, 0x3C, &e_lfanew.to_le_bytes());
        let nt = usize::try_from(e_lfanew).expect("an offset fits in memory");
        // The field at `offset` from the PE signature.
        let at = |offset: usize| nt.checked_add(offset).expect("the field is in the page");
        put(&mut page, nt, b"PE\0\0");
        put(&mut page, at(0x18), &magic.to_le_bytes());
        put(&mut page, at(0x50), &size_of_image.to_le_bytes());
        put(&mut page, at(0x84), &directories.to_le_bytes());
        put(&mut page, at(0xD0), &tls_rva.to_le_bytes());
        put(&mut page, at(0xD4), &40u32.to_le_bytes());
        page
    }

    /// A TLS directory with the given fields, as its 40 bytes.
    fn directory(start: u64, end: u64, index_va: u64, zero_fill: u32) -> [u8; TLS_DIRECTORY_LEN] {
        let mut bytes = [0u8; TLS_DIRECTORY_LEN];
        put(&mut bytes, 0, &start.to_le_bytes());
        put(&mut bytes, 8, &end.to_le_bytes());
        put(&mut bytes, 16, &index_va.to_le_bytes());
        put(&mut bytes, 32, &zero_fill.to_le_bytes());
        bytes
    }

    const BASE: u64 = 0x1_4000_0000;

    #[test]
    fn the_nt_headers_must_fit_in_the_first_page() {
        // The NT headers are 0x108 bytes, so they end at the end of the page when `e_lfanew` is 0xEF8.
        assert!(tls_directory_at(&header_page(0xEF8, 0x20B, 16, 0x3000, 0x2000)).is_ok());
        assert_eq!(
            tls_directory_at(&header_page(0xEF9, 0x20B, 16, 0x3000, 0x2000)).err(),
            Some(unreadable_host())
        );
    }

    #[test]
    fn a_header_that_is_not_pe32_plus_or_has_fewer_than_ten_directories_is_refused() {
        assert_eq!(
            tls_directory_at(&header_page(0x40, 0x10B, 16, 0x3000, 0x2000)).err(),
            Some(unreadable_host())
        );
        assert_eq!(
            tls_directory_at(&header_page(0x40, 0x20B, 9, 0x3000, 0x2000)).err(),
            Some(unreadable_host())
        );
        assert!(tls_directory_at(&header_page(0x40, 0x20B, 10, 0x3000, 0x2000)).is_ok());
    }

    #[test]
    fn a_host_without_a_tls_directory_is_refused() {
        assert_eq!(
            tls_directory_at(&header_page(0x40, 0x20B, 16, 0x3000, 0)).err(),
            Some(LoadError::Refused(
                "the host has no per-thread data".to_string()
            ))
        );
    }

    #[test]
    fn a_tls_directory_may_end_exactly_at_size_of_image_and_not_one_byte_past_it() {
        let exact = header_page(0x40, 0x20B, 16, 0x3000, 0x3000 - 40);
        assert_eq!(tls_directory_at(&exact).map(|at| at.rva), Ok(0x3000 - 40));
        let one_past = header_page(0x40, 0x20B, 16, 0x3000, 0x3000 - 39);
        assert_eq!(tls_directory_at(&one_past).err(), Some(unreadable_host()));
    }

    #[test]
    fn the_index_must_lie_inside_the_image_and_at_or_above_the_base() {
        let at = |index_va: u64| index_at(&directory(0, 0, index_va, 0), BASE, 0x3000);
        assert_eq!(at(BASE + 0x2FFC), Ok(0x2FFC), "the last four bytes fit");
        assert_eq!(at(BASE + 0x2FFD).err(), Some(unreadable_host()));
        assert_eq!(at(BASE).ok(), Some(0));
        assert_eq!(at(BASE - 1).err(), Some(unreadable_host()));
    }

    #[test]
    fn a_nonzero_index_is_refused_as_not_slot_zero() {
        let dir = directory(0x1000, 0x1010, BASE + 0x2000, 0);
        assert_eq!(
            check_directory_and_index(&dir, 1, 16),
            Err(LoadError::Refused(
                "Windows did not give the host slot 0".to_string()
            ))
        );
        assert_eq!(check_directory_and_index(&dir, 0, 16), Ok(()));
    }

    #[test]
    fn a_data_length_that_differs_from_the_template_is_refused() {
        let dir = directory(0x1000, 0x1010, BASE + 0x2000, 0);
        let wrong_data =
            LoadError::Refused("slot 0 does not hold the program's per-thread data".to_string());
        assert_eq!(
            check_directory_and_index(&dir, 0, 15),
            Err(wrong_data.clone())
        );
        assert_eq!(check_directory_and_index(&dir, 0, 17), Err(wrong_data));
        assert_eq!(check_directory_and_index(&dir, 0, 16), Ok(()));
    }

    #[test]
    fn a_host_with_a_zero_fill_is_refused_with_its_own_message_whatever_the_length() {
        // The data is 16 bytes long, and the zero fill is 8. The length is compared with End - Start alone, so a template
        // of 24 bytes does not pass, and neither does one of 16.
        let dir = directory(0x1000, 0x1010, BASE + 0x2000, 8);
        let zero_fill = LoadError::Refused(
            "the host's per-thread data has a zero fill, which the check cannot compare"
                .to_string(),
        );
        assert_eq!(
            check_directory_and_index(&dir, 0, 24),
            Err(zero_fill.clone())
        );
        assert_eq!(check_directory_and_index(&dir, 0, 16), Err(zero_fill));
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
        assert_eq!(
            OWN_IN_FLIGHT.get(),
            0,
            "every thread event has been taken off the count"
        );

        // The count stands for a notification on a thread that Windows ended inside it. The process detach from the
        // callback does not wait for it.
        IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        let start = Instant::now();
        deliver(DLL_PROCESS_DETACH);
        let took = start.elapsed();
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        assert!(
            took < STOP_WAIT,
            "the process detach from the callback does not wait: {took:?}"
        );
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

        check_what_happens_while_a_manual_stop_waits();
    }

    /// The part of the test above that looks inside a manual stop's wait. It starts with forwarding stopped.
    fn check_what_happens_while_a_manual_stop_waits() {
        // While a manual stop waits, thread events are closed, and `thread_events_open` cannot open them again.
        // SAFETY: the same routine and contract as above.
        unsafe { forward_thread_events(0x1234, vec![record as TlsRoutine]) }
            .expect("forwarding restarts after the stop");
        thread_events_open();
        CURSOR.store(0, Ordering::Release);
        assert!(stop_forwarding(|| {
            thread_events_open();
            deliver(DLL_THREAD_ATTACH);
        }));
        assert_eq!(
            recorded(),
            [DLL_PROCESS_DETACH],
            "a thread start during the wait reaches no routine"
        );

        // A process detach that comes while a manual stop waits, as `ExitProcess` makes, finds the routines and makes
        // the calls. The stop then makes none.
        // SAFETY: the same routine and contract as above.
        unsafe { forward_thread_events(0x1234, vec![record as TlsRoutine]) }
            .expect("forwarding restarts after the stop");
        CURSOR.store(0, Ordering::Release);
        assert!(!stop_forwarding(|| {
            deliver(DLL_PROCESS_DETACH);
            assert_eq!(recorded(), [DLL_PROCESS_DETACH], "made during the wait");
        }));
        assert_eq!(recorded(), [DLL_PROCESS_DETACH], "made once");

        // The stop takes only the routines that it closed. Routines that are published during its wait stay.
        // SAFETY: the same routine and contract as above.
        unsafe { forward_thread_events(0x1234, vec![record as TlsRoutine]) }
            .expect("forwarding restarts after the stop");
        CURSOR.store(0, Ordering::Release);
        assert!(!stop_forwarding(|| {
            deliver(DLL_PROCESS_DETACH);
            // SAFETY: the same routine and contract as above.
            unsafe { forward_thread_events(0x1234, vec![record as TlsRoutine]) }
                .expect("forwarding restarts once the routines have been taken");
        }));
        assert_eq!(
            recorded(),
            [DLL_PROCESS_DETACH],
            "the new set is not called"
        );
        assert!(stop_forwarding(|| {}), "the new set is still there");
    }
}

/// Tests the order of the calls, which `for_each_call` gives as a pure function of the module list.
#[cfg(test)]
mod order_tests {
    use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

    use super::Call::{Entry, Tls};
    use super::*;

    /// Four modules: the DLLs 0, 1 and 2 in start order, and the program as module 3. Module 0 has two thread routines
    /// and an entry point, module 1 an entry point only, module 2 one thread routine only, and the program three thread
    /// routines and no entry point, as `run` gives it.
    const TLS_COUNTS: [usize; 4] = [2, 0, 1, 3];
    const HAS_ENTRY: [bool; 4] = [true, true, false, false];

    /// The order in which Windows mapped the DLLs, which differs from the start order.
    const ATTACH_ORDER: [usize; 3] = [2, 0, 1];

    /// The calls that `for_each_call` makes for the four modules above.
    fn calls(started: usize, reason: u32) -> Vec<Call> {
        let mut seen = Vec::new();
        for_each_call(
            &TLS_COUNTS,
            &HAS_ENTRY,
            &ATTACH_ORDER,
            started,
            reason,
            |call| seen.push(call),
        );
        seen
    }

    #[test]
    fn a_thread_attach_goes_in_the_order_the_dlls_were_mapped_then_the_program() {
        assert_eq!(
            calls(4, DLL_THREAD_ATTACH),
            [
                Tls(2, 0),
                Tls(0, 0),
                Tls(0, 1),
                Entry(0),
                Entry(1),
                Tls(3, 0),
                Tls(3, 1),
                Tls(3, 2)
            ],
            "every module has started"
        );
        assert_eq!(
            calls(3, DLL_THREAD_ATTACH),
            [Tls(2, 0), Tls(0, 0), Tls(0, 1), Entry(0), Entry(1)],
            "the program has not started yet, so it gets nothing"
        );
        assert_eq!(
            calls(2, DLL_THREAD_ATTACH),
            [Tls(0, 0), Tls(0, 1), Entry(0), Entry(1)],
            "module 2 has not started, so it is skipped, and the others keep their order"
        );
        assert_eq!(
            calls(1, DLL_THREAD_ATTACH),
            [Tls(0, 0), Tls(0, 1), Entry(0)],
            "only module 0 has started"
        );
        assert_eq!(calls(0, DLL_THREAD_ATTACH), [], "nothing has started");
    }

    #[test]
    fn a_thread_detach_and_a_process_detach_go_in_reverse_start_order_then_the_program() {
        for reason in [DLL_THREAD_DETACH, DLL_PROCESS_DETACH] {
            assert_eq!(
                calls(4, reason),
                [
                    Tls(2, 0),
                    Entry(1),
                    Tls(0, 0),
                    Tls(0, 1),
                    Entry(0),
                    Tls(3, 0),
                    Tls(3, 1),
                    Tls(3, 2)
                ],
                "every module has started, reason {reason}"
            );
            assert_eq!(
                calls(3, reason),
                [Tls(2, 0), Entry(1), Tls(0, 0), Tls(0, 1), Entry(0)],
                "the program has not started yet, reason {reason}"
            );
            assert_eq!(
                calls(2, reason),
                [Entry(1), Tls(0, 0), Tls(0, 1), Entry(0)],
                "module 2 has not started, reason {reason}"
            );
            assert_eq!(
                calls(1, reason),
                [Tls(0, 0), Tls(0, 1), Entry(0)],
                "only module 0 has started, reason {reason}"
            );
            assert_eq!(calls(0, reason), [], "nothing has started, reason {reason}");
        }
    }

    #[test]
    fn the_started_count_decides_who_is_called() {
        // Two started and four started differ, for every event that makes calls. A mutation that ignored `started` would
        // give both the same list and fail here.
        for reason in [DLL_THREAD_ATTACH, DLL_THREAD_DETACH, DLL_PROCESS_DETACH] {
            let two = calls(2, reason);
            let four = calls(4, reason);
            assert_ne!(two, four, "reason {reason}");
            assert!(
                two.iter()
                    .all(|call| matches!(call, Tls(0 | 1, _) | Entry(0 | 1))),
                "modules 2 and 3 have not started, so they get no call, reason {reason}: {two:?}"
            );
            assert!(
                four.iter().any(|call| matches!(call, Tls(3, _))),
                "the program is called once all four have started, reason {reason}"
            );
        }
    }

    #[test]
    fn a_process_attach_and_other_reasons_make_no_call_here() {
        // `run` makes the process-attach calls itself, in dependency order.
        for reason in [DLL_PROCESS_ATTACH, 4, 99] {
            assert_eq!(calls(4, reason), [], "reason {reason}");
        }
    }

    #[test]
    fn a_program_with_an_entry_point_gets_it_after_its_thread_routines() {
        let calls = |reason| {
            let mut seen = Vec::new();
            for_each_call(&[1, 1], &[true, true], &[0], 2, reason, |call| {
                seen.push(call);
            });
            seen
        };
        for reason in [DLL_THREAD_ATTACH, DLL_THREAD_DETACH, DLL_PROCESS_DETACH] {
            assert_eq!(
                calls(reason),
                [Tls(0, 0), Entry(0), Tls(1, 0), Entry(1)],
                "reason {reason}"
            );
        }
    }

    #[test]
    fn one_module_is_the_program_and_is_called_once_it_has_started() {
        let calls = |started, reason| {
            let mut seen = Vec::new();
            for_each_call(&[2], &[false], &[], started, reason, |call| seen.push(call));
            seen
        };
        for reason in [DLL_THREAD_ATTACH, DLL_THREAD_DETACH, DLL_PROCESS_DETACH] {
            assert_eq!(calls(1, reason), [Tls(0, 0), Tls(0, 1)], "reason {reason}");
            assert_eq!(calls(0, reason), [], "not started, reason {reason}");
        }
    }

    /// The order that `tests/windows_order.rs` pins for Windows itself. The modules are `lower` (index 0, one thread
    /// routine and a start routine), which `upper` imports; `upper` (index 1, a start routine only); and the program
    /// (index 2, one thread routine). `lower` starts first. Only a thread attach depends on which DLL was mapped first.
    #[test]
    fn two_dlls_and_the_program_are_called_in_the_order_that_windows_was_seen_to_use() {
        let calls = |attach_order: &[usize], reason| {
            let mut seen = Vec::new();
            for_each_call(
                &[1, 0, 1],
                &[true, true, false],
                attach_order,
                3,
                reason,
                |call| seen.push(call),
            );
            seen
        };
        let upper_mapped_first = [1, 0];
        let lower_mapped_first = [0, 1];
        assert_eq!(
            calls(&upper_mapped_first, DLL_THREAD_ATTACH),
            [Entry(1), Tls(0, 0), Entry(0), Tls(2, 0)]
        );
        assert_eq!(
            calls(&lower_mapped_first, DLL_THREAD_ATTACH),
            [Tls(0, 0), Entry(0), Entry(1), Tls(2, 0)]
        );
        for attach_order in [upper_mapped_first, lower_mapped_first] {
            for reason in [DLL_THREAD_DETACH, DLL_PROCESS_DETACH] {
                assert_eq!(
                    calls(&attach_order, reason),
                    [Entry(1), Tls(0, 0), Entry(0), Tls(2, 0)],
                    "mapped {attach_order:?}, reason {reason}"
                );
            }
        }
    }

    #[test]
    fn no_module_means_no_call() {
        let mut seen = Vec::new();
        for_each_call(&[], &[], &[], 0, DLL_PROCESS_DETACH, |call| seen.push(call));
        assert_eq!(seen, []);
    }

    #[test]
    fn a_dll_index_in_the_attach_order_that_is_not_a_started_dll_is_skipped() {
        // The program's own index and an index past the end are never called through the attach order.
        let mut seen = Vec::new();
        for_each_call(
            &[1, 1, 1],
            &[false, false, false],
            &[1, 2, 7, 0],
            3,
            DLL_THREAD_ATTACH,
            |call| seen.push(call),
        );
        assert_eq!(seen, [Tls(1, 0), Tls(0, 0), Tls(2, 0)]);
    }
}

/// Tests the calls that `call_all` makes and their arguments, on a `Routines` that lives in the test, so that these tests
/// do not touch the process-wide forwarder that `callback_tests` uses.
#[cfg(test)]
mod forward_tests {
    use std::sync::{Mutex, PoisonError};

    use super::*;

    /// A call that a routine recorded: the module handle, which routine, the reason and the reserved argument.
    type Record = (usize, char, u32, usize);

    /// What the routines below recorded. Only `call_all_gives_each_routine_its_arguments` uses it.
    static LOG: Mutex<Vec<Record>> = Mutex::new(Vec::new());

    fn note(handle: *mut c_void, tag: char, reason: u32, reserved: *mut c_void) {
        LOG.lock().unwrap_or_else(PoisonError::into_inner).push((
            handle.expose_provenance(),
            tag,
            reason,
            reserved.expose_provenance(),
        ));
    }

    /// A thread routine that records itself as `'a'`.
    unsafe extern "system" fn tls_a(handle: *mut c_void, reason: u32, reserved: *mut c_void) {
        note(handle, 'a', reason, reserved);
    }

    /// A thread routine that records itself as `'b'`.
    unsafe extern "system" fn tls_b(handle: *mut c_void, reason: u32, reserved: *mut c_void) {
        note(handle, 'b', reason, reserved);
    }

    /// An entry point that records itself as `'e'` and reports success.
    unsafe extern "system" fn entry(
        handle: *mut c_void,
        reason: u32,
        reserved: *mut c_void,
    ) -> i32 {
        note(handle, 'e', reason, reserved);
        1
    }

    const RESERVED: usize = 0xD00D;

    /// Two DLLs and the program. DLL 0 (handle 0x1000) has `tls_a`, `tls_b` and an entry point, DLL 1 (0x2000) has `tls_a`
    /// and an entry point, and the program (0x3000) has `tls_b` and no entry point. Windows mapped DLL 1 first.
    fn routines() -> Routines {
        let module = |handle, tls: Vec<TlsRoutine>, entry| ModuleRoutines {
            module: handle,
            tls,
            entry,
        };
        Routines::new(
            vec![
                module(0x1000, vec![tls_a, tls_b], Some(entry as DllEntry)),
                module(0x2000, vec![tls_a], Some(entry as DllEntry)),
                module(0x3000, vec![tls_b], None),
            ],
            vec![1, 0],
            RESERVED,
            0,
        )
    }

    /// Makes the calls of `reason` and gives what the routines recorded.
    fn recorded(routines: &Routines, reason: u32) -> Vec<Record> {
        LOG.lock().unwrap_or_else(PoisonError::into_inner).clear();
        // SAFETY: `routines` lives through the call, and every routine in it only records its arguments, which is sound on
        // any thread. It reads neither pointer.
        unsafe { call_all(routines, reason) };
        LOG.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    #[test]
    fn call_all_gives_each_routine_its_arguments() {
        let routines = routines();
        assert_eq!(recorded(&routines, DLL_THREAD_ATTACH), [], "none started");

        routines.mark_started(2);
        assert_eq!(
            recorded(&routines, DLL_THREAD_ATTACH),
            [
                (0x2000, 'a', DLL_THREAD_ATTACH, 0),
                (0x2000, 'e', DLL_THREAD_ATTACH, 0),
                (0x1000, 'a', DLL_THREAD_ATTACH, 0),
                (0x1000, 'b', DLL_THREAD_ATTACH, 0),
                (0x1000, 'e', DLL_THREAD_ATTACH, 0),
            ],
            "both DLLs started, the program not: attach in mapping order, null reserved for every call"
        );

        routines.mark_started(3);
        assert_eq!(
            recorded(&routines, DLL_THREAD_DETACH),
            [
                (0x2000, 'a', DLL_THREAD_DETACH, 0),
                (0x2000, 'e', DLL_THREAD_DETACH, 0),
                (0x1000, 'a', DLL_THREAD_DETACH, 0),
                (0x1000, 'b', DLL_THREAD_DETACH, 0),
                (0x1000, 'e', DLL_THREAD_DETACH, 0),
                (0x3000, 'b', DLL_THREAD_DETACH, 0),
            ],
            "a thread detach: reverse start order, the program last, null reserved even for the entry points"
        );
        assert_eq!(
            recorded(&routines, DLL_PROCESS_DETACH),
            [
                (0x2000, 'a', DLL_PROCESS_DETACH, 0),
                (0x2000, 'e', DLL_PROCESS_DETACH, RESERVED),
                (0x1000, 'a', DLL_PROCESS_DETACH, 0),
                (0x1000, 'b', DLL_PROCESS_DETACH, 0),
                (0x1000, 'e', DLL_PROCESS_DETACH, RESERVED),
                (0x3000, 'b', DLL_PROCESS_DETACH, 0),
            ],
            "a process detach: the thread routines get null, the entry points get the detach reserved argument"
        );
    }

    /// How many calls `counting` has had. Only the test below uses it, so that it does not share `LOG`.
    static CALLS_AFTER_FAILURE: AtomicUsize = AtomicUsize::new(0);

    /// A thread routine that counts its calls.
    unsafe extern "system" fn counting(_handle: *mut c_void, _reason: u32, _reserved: *mut c_void) {
        CALLS_AFTER_FAILURE.fetch_add(1, Ordering::SeqCst);
    }

    /// An entry point that reports failure, whatever the reason.
    unsafe extern "system" fn failing_entry(
        _handle: *mut c_void,
        _reason: u32,
        _reserved: *mut c_void,
    ) -> i32 {
        0
    }

    #[test]
    fn an_entry_point_that_returns_zero_for_a_thread_attach_does_not_stop_the_later_calls() {
        let module = |handle, tls: Vec<TlsRoutine>, entry| ModuleRoutines {
            module: handle,
            tls,
            entry,
        };
        let routines = Routines::new(
            vec![
                module(0x1000, Vec::new(), Some(failing_entry as DllEntry)),
                module(0x2000, vec![counting], None),
                module(0x3000, vec![counting], None),
            ],
            vec![0, 1],
            0,
            3,
        );
        // SAFETY: `routines` lives through the call, and its routines only count a call or return, which is sound on any
        // thread. They read neither pointer.
        unsafe { call_all(&raw const routines, DLL_THREAD_ATTACH) };
        assert_eq!(
            CALLS_AFTER_FAILURE.load(Ordering::SeqCst),
            2,
            "the next DLL and the program are still called"
        );
    }

    #[test]
    fn the_started_count_only_grows_and_stops_at_the_module_count() {
        let routines = routines();
        routines.mark_started(2);
        routines.mark_started(1);
        assert_eq!(routines.started.load(Ordering::Acquire), 2, "never lower");
        routines.mark_started(99);
        assert_eq!(
            routines.started.load(Ordering::Acquire),
            3,
            "never past the modules"
        );
    }

    #[test]
    fn the_attach_order_must_list_each_dll_once() {
        assert!(attach_order_is_valid(4, &[2, 0, 1]));
        assert!(attach_order_is_valid(1, &[]), "a program alone");
        assert!(attach_order_is_valid(0, &[]), "no module");
        assert!(!attach_order_is_valid(4, &[0, 1]), "a DLL is missing");
        assert!(!attach_order_is_valid(4, &[0, 1, 1]), "a DLL twice");
        assert!(!attach_order_is_valid(4, &[0, 1, 3]), "the program's index");
        assert!(
            !attach_order_is_valid(4, &[0, 1, 9]),
            "an index past the end"
        );
        assert!(!attach_order_is_valid(4, &[0, 1, 2, 2]), "too many");
    }

    #[test]
    fn a_bad_attach_order_gives_the_refusal_error() {
        // SAFETY: there are no modules, so there is no routine that the call could ever make reachable.
        let refused = unsafe { forward_modules(Vec::new(), vec![0], 0) };
        assert_eq!(
            refused,
            Err(LoadError::Refused(
                "the attach order does not list each DLL once".to_string()
            ))
        );
    }
}
