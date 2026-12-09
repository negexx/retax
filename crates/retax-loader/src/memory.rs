//! The memory that a program is loaded into. `Reservation` takes committed, read-write, zeroed memory from Windows, the
//! loader writes the image into it, and `protect` then gives each part of it its page protection. The memory is never
//! freed, because the program's code may be called at any time until the process ends.

use std::ffi::c_void;
use std::ptr::null;
use std::slice;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::error::LoadError;
use crate::image::Protection;

/// A block of committed memory that holds one program image. `new` returns it read-write and zeroed. It is never freed.
/// `protect` consumes it, so no slice of it can be used after the page protections have changed.
pub struct Reservation {
    base: *mut c_void,
    len: usize,
}

impl Reservation {
    /// Reserves and commits `len` bytes of zeroed, read-write memory at an address that Windows picks.
    ///
    /// # Errors
    ///
    /// Returns `Windows` with `VirtualAlloc` and its error code if Windows refuses the request.
    pub fn new(len: usize) -> Result<Self, LoadError> {
        // SAFETY: a null address lets Windows choose the place. `len` is the image's `SizeOfImage`, which
        // `check_supported` has checked to be nonzero and at most `MAX_IMAGE_SIZE`. MEM_RESERVE and MEM_COMMIT with
        // PAGE_READWRITE return memory that is committed, read-write and zeroed, which is what the loader writes into.
        let base = unsafe { VirtualAlloc(null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        if base.is_null() {
            return Err(LoadError::Windows {
                call: "VirtualAlloc",
                code: last_error(),
            });
        }
        Ok(Self { base, len })
    }

    /// The address of the first byte, which is the program's base address.
    #[must_use]
    pub fn address(&self) -> usize {
        self.base.expose_provenance()
    }

    /// The whole memory as one slice, for writing the image in place.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `base` starts `len` bytes that `new` committed as read-write and zeroed, and only this value owns
        // them. The slice borrows `self` mutably, so no other reference to the memory exists while it lives. `protect`
        // takes `self` by value, so no slice can outlive a change of protection. The memory is never freed, so the
        // slice stays valid for as long as the borrow lasts.
        unsafe { slice::from_raw_parts_mut(self.base.cast::<u8>(), self.len) }
    }

    /// Gives each range of `plan` its protection, then flushes the instruction cache over the whole image. The
    /// reservation is consumed, so the slice from `bytes_mut` cannot be used afterwards. Returns the base address.
    ///
    /// Every range is checked before the first protection changes.
    ///
    /// # Errors
    ///
    /// Returns `OutOfBounds("protection")` if a range does not lie inside the reservation. Returns `Windows` with
    /// `VirtualProtect` or `FlushInstructionCache` and its error code if Windows refuses the call.
    pub fn protect(self, plan: &[Protection]) -> Result<usize, LoadError> {
        let mut ranges = Vec::with_capacity(plan.len());
        for range in plan {
            let offset =
                usize::try_from(range.rva).map_err(|_| LoadError::OutOfBounds("protection"))?;
            let size =
                usize::try_from(range.size).map_err(|_| LoadError::OutOfBounds("protection"))?;
            if offset.checked_add(size).is_none_or(|end| end > self.len) {
                return Err(LoadError::OutOfBounds("protection"));
            }
            ranges.push((offset, size, range.flags));
        }
        for (offset, size, flags) in ranges {
            let address = self.base.wrapping_byte_add(offset);
            let mut previous: u32 = 0;
            // SAFETY: `address` lies in the reservation, and the `size` bytes from it end inside the reservation
            // (checked above). So Windows changes the protection of committed memory that this value owns. `previous`
            // is a valid place for Windows to write the old protection.
            let changed = unsafe { VirtualProtect(address, size, flags, &raw mut previous) };
            if changed == 0 {
                return Err(LoadError::Windows {
                    call: "VirtualProtect",
                    code: last_error(),
                });
            }
        }
        // SAFETY: GetCurrentProcess takes no arguments and returns a pseudo-handle for this process, which needs
        // no closing.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: `process` is this process's handle. The range is the reservation, which is committed memory that this
        // value owns. FlushInstructionCache only invalidates processor caches for that range, so it reads and writes no
        // bytes of the program.
        let flushed = unsafe { FlushInstructionCache(process, self.base, self.len) };
        if flushed == 0 {
            return Err(LoadError::Windows {
                call: "FlushInstructionCache",
                code: last_error(),
            });
        }
        Ok(self.address())
    }
}

/// The calling thread's last Windows error. It is read right after a Windows call has failed, before anything
/// else runs.
fn last_error() -> u32 {
    // SAFETY: GetLastError takes no arguments and reads only this thread's last-error value. The call that failed
    // set it, and the caller reads it before any other code runs on this thread.
    unsafe { GetLastError() }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;
    use std::ptr::with_exposed_provenance;

    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
    };

    use super::*;

    /// The protection of the region that holds `address`, from `VirtualQuery`.
    fn protection_at(address: usize) -> u32 {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `info` is the structure that `VirtualQuery` fills, and it lives until the call returns. `address` is
        // inside a reservation that the test has not freed, and the query reads none of its bytes.
        let written = unsafe {
            VirtualQuery(
                with_exposed_provenance(address),
                &raw mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        assert_ne!(written, 0, "VirtualQuery describes the address");
        info.Protect
    }

    #[test]
    fn a_reservation_is_zeroed_and_as_long_as_it_was_asked_to_be() {
        let mut reservation = Reservation::new(0x2000).expect("Windows reserves two pages");
        let bytes = reservation.bytes_mut();
        assert_eq!(bytes.len(), 0x2000);
        assert!(
            bytes.iter().all(|&byte| byte == 0),
            "the memory starts zeroed"
        );
    }

    #[test]
    fn a_protection_past_the_reservation_is_refused_before_any_is_changed() {
        let reservation = Reservation::new(0x2000).expect("Windows reserves two pages");
        let base = reservation.address();
        let plan = [
            Protection {
                rva: 0,
                size: 0x1000,
                flags: PAGE_READONLY,
            },
            Protection {
                rva: 0x1000,
                size: 0x2000,
                flags: PAGE_READONLY,
            },
        ];
        assert_eq!(
            reservation.protect(&plan),
            Err(LoadError::OutOfBounds("protection"))
        );
        assert_eq!(
            protection_at(base),
            PAGE_READWRITE,
            "the first range keeps the read-write protection that it was given at reservation"
        );
    }
}
