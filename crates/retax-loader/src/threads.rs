//! Loads the helper DLL and reads its per-thread data. Windows gives the DLL a TLS slot and writes the
//! slot into the DLL's index. This module checks the slot, and reads the calling thread's copy of the data.

use std::arch::asm;
use std::fs;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process;
use std::ptr::{null_mut, read_volatile};
use std::slice;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{GetLastError, HMODULE};
use windows_sys::Win32::System::LibraryLoader::LoadLibraryExW;

use crate::error::LoadError;
use crate::tls::{HELPER_INDEX_RVA, helper_dll};

/// Numbers the helper DLLs that this process writes, so that no two file names are the same.
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// `FILE_SHARE_READ`. While a handle with this share mode is open, other handles may read the file but
/// may not write or delete it. std does not export the constant.
const FILE_SHARE_READ: u32 = 0x1;

/// The index value before Windows writes the slot into it.
const UNASSIGNED_SLOT: u32 = u32::MAX;

/// A TLS slot that Windows assigned to the helper DLL, and the size of the per-thread data behind it.
/// Only `load_helper` builds one, so the slot belongs to this module. `load_helper` has checked that the
/// loading thread holds `len` bytes of data for it.
#[derive(Clone, Copy, Debug)]
pub struct HelperTls {
    slot: u32,
    len: usize,
}

impl HelperTls {
    /// The slot's index in each thread's TLS array.
    #[must_use]
    pub fn slot(&self) -> u32 {
        self.slot
    }

    /// This thread's copy of the helper DLL's per-thread data, or `None` if this thread has no block
    /// for it.
    #[must_use]
    pub fn data_on_this_thread(&self) -> Option<Vec<u8>> {
        if self.len == 0 {
            return Some(Vec::new());
        }
        let array: *const *const u8;
        // SAFETY: the `mov` reads this thread's ThreadLocalStoragePointer field from its TEB. Windows keeps
        // that field valid for the life of the thread. The instruction writes no memory and leaves the flags alone.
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
        // SAFETY: `array` is this thread's TLS array. Windows sizes it to hold every TLS slot the process
        // has, and `load_helper` checked that this slot is one Windows assigned, so `index` is inside it.
        let entry = unsafe { array.add(index) };
        // SAFETY: `entry` is a pointer-sized, pointer-aligned entry of the array. Only this thread reads it.
        let block = unsafe { read_volatile(entry) };
        if block.is_null() {
            return None;
        }
        // SAFETY: `block` is this thread's block for the helper DLL, which Windows sized to `len` bytes, the
        // template and no zero fill. Only this thread can reach it, and nothing writes it while the slice is used.
        let data = unsafe { slice::from_raw_parts(block, self.len) };
        Some(data.to_vec())
    }
}

/// Writes the helper DLL for `template` into `folder`, loads it, and checks that Windows gave the calling
/// thread its data. The module is never freed, so the data stays valid until the process ends.
///
/// # Errors
///
/// Returns `Refused` if `template` is over the limit. Returns `Helper` if the file cannot be written, read
/// back or set up with a slot and data. Returns `Windows` with the error code if `LoadLibraryExW` fails.
pub fn load_helper(
    folder: &Path,
    template: &[u8],
    characteristics: u32,
) -> Result<HelperTls, LoadError> {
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
    let slot = read_slot(module)?;
    let helper = HelperTls {
        slot,
        len: template.len(),
    };
    if helper.data_on_this_thread().as_deref() != Some(template) {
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
