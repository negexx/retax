//! The memory that a program is loaded into. `Reservation` takes committed, read-write, zeroed memory from Windows, at an
//! address that Windows picks or at one that the loader names. The loader writes the image into it, and `protect` then
//! gives each part of it its page protection. Once `protect` has succeeded, the memory is kept until the process ends,
//! because the program's code may be called at any time. Until then, a reservation that is dropped gives its memory back,
//! so a load that fails leaves nothing allocated.

use std::ffi::c_void;
use std::ptr::{null, with_exposed_provenance};
use std::slice;

use windows_sys::Win32::Foundation::{ERROR_INVALID_ADDRESS, GetLastError};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::error::LoadError;
use crate::image::Protection;

/// The granularity of Windows' reservations. `VirtualAlloc` rounds an address that it is given down to a multiple of it.
const RESERVATION_GRANULARITY: usize = 0x1_0000;

/// A block of committed memory that holds one program image, or the stand-ins of a load. `new` and `at` return it
/// read-write and zeroed. `protect` consumes it, so no slice of it can be used after the page protections have changed.
/// Dropping it releases the memory, unless `protect` has kept the memory for the program.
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
        // SAFETY: a null address lets Windows choose the place. `len` is an image's `SizeOfImage`, which
        // `check_supported` has checked to be nonzero and at most `MAX_IMAGE_SIZE`, or the length of a `StubBlock`, which
        // is at least 16 and fits in 32 bits. MEM_RESERVE and MEM_COMMIT with PAGE_READWRITE return memory that is
        // committed, read-write and zeroed, which is what the loader writes into.
        let base = unsafe { VirtualAlloc(null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        if base.is_null() {
            return Err(LoadError::Windows {
                call: "VirtualAlloc",
                code: last_error(),
            });
        }
        Ok(Self { base, len })
    }

    /// Reserves and commits `len` bytes of zeroed, read-write memory at `address`.
    ///
    /// # Errors
    ///
    /// Returns `Refused`, with the address in its text, if `address` is zero, which Windows would take as a request for
    /// any place. Returns `Refused` if `address` is not a multiple of 64 KiB, which Windows would round down, or if the
    /// memory at `address` is already in use, or if Windows gives a block at another address. Returns `Windows` with
    /// `VirtualAlloc` and its error code if Windows refuses for any other reason. Nothing stays reserved.
    pub fn at(address: usize, len: usize) -> Result<Self, LoadError> {
        // Zero is the null address, which `VirtualAlloc` takes as a request for any place. It is refused before Windows
        // is asked.
        if address == 0 {
            return Err(LoadError::Refused(
                "the program's address 0x0 is null, so the image cannot be placed there"
                    .to_string(),
            ));
        }
        // Windows reserves on a multiple of 64 KiB and rounds any other address down. An address that is not one is
        // refused before Windows is asked, so no block is reserved at the address that Windows would round it to.
        if !address.is_multiple_of(RESERVATION_GRANULARITY) {
            return Err(LoadError::Refused(format!(
                "the program's address {address:#x} is not a multiple of 64 KiB"
            )));
        }
        // SAFETY: MEM_RESERVE takes free address space only: if any part of the range is already reserved, the call
        // fails and changes nothing. So no memory in use is touched, whatever `address` and `len` are. The memory it
        // gives is committed, read-write and zeroed, which is what the loader writes into.
        let base = unsafe {
            VirtualAlloc(
                with_exposed_provenance(address),
                len,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
        };
        if base.is_null() {
            let code = last_error();
            // A range that is already reserved or committed fails with ERROR_INVALID_ADDRESS. Any other code is not about
            // the address being in use.
            return Err(if code == ERROR_INVALID_ADDRESS {
                LoadError::Refused(format!("the program's address {address:#x} is not free"))
            } else {
                LoadError::Windows {
                    call: "VirtualAlloc",
                    code,
                }
            });
        }
        Self::placed_at(address, base, len)
    }

    /// Keeps the block that Windows gave at `base` for a request for `address`. If the block is at another address, the
    /// value is dropped on the way out, which releases the block, and the refusal is given.
    fn placed_at(address: usize, base: *mut c_void, len: usize) -> Result<Self, LoadError> {
        let reservation = Self { base, len };
        if reservation.address() == address {
            Ok(reservation)
        } else {
            Err(LoadError::Refused(format!(
                "the program's address {address:#x} is not free"
            )))
        }
    }

    /// The address of the first byte, which is the program's base address.
    #[must_use]
    pub fn address(&self) -> usize {
        self.base.expose_provenance()
    }

    /// The whole memory as one slice, for writing the image in place.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `base` starts `len` bytes that `new` or `at` committed as read-write and zeroed, and only this value
        // owns them. The slice borrows `self` mutably, so no other reference to the memory exists while it lives.
        // `protect` takes `self` by value, so no slice can outlive a change of protection. `self` releases the memory only
        // when it is dropped, and the borrow ends before that, so the slice stays valid for as long as it lives.
        unsafe { slice::from_raw_parts_mut(self.base.cast::<u8>(), self.len) }
    }

    /// Gives each range of `plan` its protection, then flushes the instruction cache over the whole image. The
    /// reservation is consumed, so the slice from `bytes_mut` cannot be used afterwards. Returns the base address.
    /// On success the memory is kept for the rest of the process. On failure the reservation is dropped on the way
    /// out, so its memory is released.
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
        let base = self.address();
        // The memory now holds the program, so it is kept. Forgetting the reservation stops its Drop from releasing it.
        std::mem::forget(self);
        Ok(base)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // SAFETY: `base` is the address that `VirtualAlloc` returned for this reservation, and nothing else frees it. A
        // value is dropped only before `protect` has succeeded, so nothing has registered or run the image, and the helper
        // DLL is a separate module that holds no pointer into this block. MEM_RELEASE with a size of zero frees the whole
        // reservation. The result is ignored: a release that fails leaves the memory allocated and unused.
        let _released = unsafe { VirtualFree(self.base, 0, MEM_RELEASE) };
    }
}

/// The calling thread's last Windows error. It is read right after a Windows call has failed, before anything
/// else runs.
fn last_error() -> u32 {
    // SAFETY: GetLastError takes no arguments and reads only this thread's last-error value. The call that failed
    // set it, and the caller reads it before any other code runs on this thread.
    unsafe { GetLastError() }
}

/// Held by each unit test in this binary that reserves memory. A test that frees a reservation and then checks the
/// address holds it, so that no other test's reservation takes the address in between.
#[cfg(test)]
pub(crate) static RESERVING: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use std::mem::size_of;
    use std::sync::{MutexGuard, PoisonError};

    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_FREE, MEMORY_BASIC_INFORMATION, PAGE_READONLY, VirtualQuery,
    };

    use super::*;

    /// Takes `RESERVING` for a test that reserves memory. A test that frees an address and then looks at it holds the
    /// lock, so no other test in this binary can reserve memory at that address in between.
    fn reserving() -> MutexGuard<'static, ()> {
        RESERVING.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The region that holds `address`, as `VirtualQuery` describes it.
    fn region_at(address: usize) -> MEMORY_BASIC_INFORMATION {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `info` is the structure that `VirtualQuery` fills, and it lives until the call returns. The query reads
        // none of the bytes at `address`, so the address may be free.
        let written = unsafe {
            VirtualQuery(
                with_exposed_provenance(address),
                &raw mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        assert_ne!(written, 0, "VirtualQuery describes the address");
        info
    }

    #[test]
    fn a_reservation_is_zeroed_and_as_long_as_it_was_asked_to_be() {
        let _reserving = reserving();
        let mut reservation = Reservation::new(0x2000).expect("Windows reserves two pages");
        let bytes = reservation.bytes_mut();
        assert_eq!(bytes.len(), 0x2000);
        assert!(
            bytes.iter().all(|&byte| byte == 0),
            "the memory starts zeroed"
        );
    }

    /// The refusal of `at` for `address`.
    fn not_free(address: usize) -> LoadError {
        LoadError::Refused(format!("the program's address {address:#x} is not free"))
    }

    #[test]
    fn an_address_that_another_reservation_holds_is_refused_by_name() {
        let _reserving = reserving();
        let held = Reservation::new(0x1000).expect("Windows reserves a page");
        let address = held.address();
        assert_eq!(
            Reservation::at(address, 0x1000).err(),
            Some(not_free(address))
        );
    }

    #[test]
    fn a_free_address_is_the_address_of_the_reservation() {
        let _reserving = reserving();
        let first = Reservation::new(0x2000).expect("Windows reserves two pages");
        let address = first.address();
        drop(first);
        let again = Reservation::at(address, 0x2000).expect("the address is free again");
        assert_eq!(again.address(), address);
    }

    #[test]
    fn an_address_that_is_not_a_multiple_of_64_kib_is_refused_by_name_and_nothing_stays_reserved() {
        let _reserving = reserving();
        // Windows reserves on a multiple of 64 KiB, so it would round this address down to 0x1_4000_0000. The address is
        // refused before Windows is asked, so that block is not reserved either.
        assert_eq!(
            Reservation::at(0x1_4000_8000, 0x1000).err(),
            Some(LoadError::Refused(
                "the program's address 0x140008000 is not a multiple of 64 KiB".to_string()
            ))
        );
        assert_eq!(
            region_at(0x1_4000_0000).State,
            MEM_FREE,
            "the rounded block is not reserved"
        );
    }

    #[test]
    fn an_address_of_zero_is_refused_by_name_before_windows_is_asked() {
        let _reserving = reserving();
        // Windows would take a null address as a request for any place, so the address is refused here.
        assert_eq!(
            Reservation::at(0, 0x1000).err(),
            Some(LoadError::Refused(
                "the program's address 0x0 is null, so the image cannot be placed there"
                    .to_string()
            ))
        );
    }

    #[test]
    fn a_block_that_windows_gives_at_another_address_is_released_and_refused() {
        let _reserving = reserving();
        // A block that Windows reserved at `base`, which a request for another address must not keep.
        // SAFETY: MEM_RESERVE with MEM_COMMIT takes free address space, and a null address lets Windows choose it.
        // The block is committed and read-write, and this test owns it until it is handed to `placed_at`.
        let base =
            unsafe { VirtualAlloc(null(), 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        assert!(!base.is_null(), "Windows reserves a page");
        let asked = base.addr() + RESERVATION_GRANULARITY;
        assert_eq!(
            Reservation::placed_at(asked, base, 0x1000).err(),
            Some(not_free(asked))
        );
        assert_eq!(
            region_at(base.addr()).State,
            MEM_FREE,
            "the block at the other address is released"
        );
    }

    #[test]
    fn an_address_that_windows_cannot_reserve_is_a_windows_error_and_not_a_refusal() {
        let _reserving = reserving();
        // 0x8000_0000_0000 is past the user address space, so Windows refuses the address itself. No range is in use there,
        // so the failure is not that the address is taken.
        let error = Reservation::at(0x8000_0000_0000, 0x1000).err();
        assert!(
            matches!(
                error,
                Some(LoadError::Windows {
                    call: "VirtualAlloc",
                    ..
                })
            ),
            "{error:?} is a VirtualAlloc error"
        );
    }

    #[test]
    fn a_protection_past_the_reservation_is_refused_before_any_is_changed() {
        let _reserving = reserving();
        let reservation = Reservation::new(0x2000).expect("Windows reserves two pages");
        // The first range has flags of 0, which VirtualProtect refuses. If the first range reached VirtualProtect, the
        // refusal would be a Windows error. OutOfBounds shows that every range is checked before any call is made.
        let plan = [
            Protection {
                rva: 0,
                size: 0x1000,
                flags: 0,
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
    }

    #[test]
    fn a_reservation_dropped_before_protect_releases_its_memory() {
        let _reserving = reserving();
        let reservation = Reservation::new(0x1000).expect("Windows reserves a page");
        let base = reservation.address();
        assert_eq!(
            region_at(base).State,
            MEM_COMMIT,
            "the reservation is committed"
        );
        drop(reservation);
        assert_eq!(
            region_at(base).State,
            MEM_FREE,
            "dropping the reservation releases its memory"
        );
    }

    #[test]
    fn a_protect_that_fails_releases_the_reservation() {
        let _reserving = reserving();
        let reservation = Reservation::new(0x1000).expect("Windows reserves a page");
        let base = reservation.address();
        // Protection 0 is not one that VirtualProtect accepts, so the call fails and the reservation goes with it.
        let plan = [Protection {
            rva: 0,
            size: 0x1000,
            flags: 0,
        }];
        assert!(
            matches!(
                reservation.protect(&plan),
                Err(LoadError::Windows {
                    call: "VirtualProtect",
                    ..
                })
            ),
            "VirtualProtect refuses protection 0"
        );
        assert_eq!(
            region_at(base).State,
            MEM_FREE,
            "a protect that fails releases the memory"
        );
    }

    #[test]
    fn a_protect_that_succeeds_keeps_the_memory_with_the_protection_of_its_range() {
        let _reserving = reserving();
        let reservation = Reservation::new(0x1000).expect("Windows reserves a page");
        let base = reservation.address();
        let plan = [Protection {
            rva: 0,
            size: 0x1000,
            flags: PAGE_READONLY,
        }];
        assert_eq!(reservation.protect(&plan), Ok(base));
        // The memory is kept, so this test leaves it to the end of the process, as a loaded program's memory is.
        let region = region_at(base);
        assert_eq!(region.State, MEM_COMMIT, "the memory is kept");
        assert_eq!(
            region.Protect, PAGE_READONLY,
            "the page has the protection of its range"
        );
    }
}
