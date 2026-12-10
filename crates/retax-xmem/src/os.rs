//! The Windows calls of the console memory functions: the default blocks, the large-page blocks, the plain requests that
//! go to `VirtualAlloc` and `VirtualFree` as they are, and `WindowsOs`, which makes the calls of the page records on the
//! one section and its placeholders.

use std::ffi::c_void;
use std::ptr::{
    null, null_mut, with_exposed_provenance, with_exposed_provenance_mut, without_provenance_mut,
};

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_ADDRESS, ERROR_INVALID_PARAMETER, GetLastError, INVALID_HANDLE_VALUE,
    SetLastError,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_WRITE, MEM_ADDRESS_REQUIREMENTS, MEM_COMMIT,
    MEM_EXTENDED_PARAMETER, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER,
    MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    MapViewOfFile3, MemExtendedParameterAddressRequirements, PAGE_NOACCESS, PAGE_READWRITE,
    SEC_RESERVE, UnmapViewOfFile2, VirtualAlloc, VirtualAlloc2, VirtualFree,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::checks::{LARGE_BOUNDARY, MEM_TOP_DOWN};
use crate::pages::Os;
use crate::{PAGE, SECTION_PAGES, WINDOWS_PAGE};

/// The `VirtualFree` flag that merges adjacent placeholders. `windows-sys` gives it only under
/// `Win32_System_SystemServices`, which this crate does not enable.
const MEM_COALESCE_PLACEHOLDERS: u32 = 0x1;
/// The size of the one section: 16 GiB.
const SECTION_BYTES: u64 = SECTION_PAGES as u64 * PAGE as u64;

/// A new block of `size` bytes of zeroed, read-write memory, which starts on the allocation granularity of Windows,
/// 64 KB. Gives null if Windows refuses, as it does for a size of 0 or one that does not fit in memory.
pub(crate) fn allocate_block(size: usize) -> *mut c_void {
    // SAFETY: a null address lets Windows choose the place, so the call reserves and commits memory that nothing uses
    // yet and changes no other memory. Windows judges the size and returns null if it cannot give it.
    unsafe { VirtualAlloc(null(), size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }
}

/// Gives a block of `allocate_block` back to Windows, for `XMemFreeDefault`. A program's `VirtualFree` of a block does not
/// come here: `virtual_free` calls Windows itself, and then forgets the record of a block that Windows released. The
/// error is the Windows error code.
///
/// # Safety
///
/// `address` is one that `allocate_block` returned, and the caller took its record out under the lock of the records,
/// so that no call has given the block back since. Nothing in retax uses the block any more. Memory that other code
/// allocated must not be at `address`.
pub(crate) unsafe fn release_block(address: usize) -> Result<(), u32> {
    let block = std::ptr::with_exposed_provenance_mut(address);
    // SAFETY: the caller says that `address` is a block of `allocate_block`. MEM_RELEASE with a size of zero releases
    // the whole allocation that starts there, and Windows refuses an address that starts none.
    let released = unsafe { VirtualFree(block, 0, MEM_RELEASE) };
    if released == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// `VirtualAlloc` with the program's own arguments. The error is the Windows error code.
///
/// # Safety
///
/// `address` is 0 or a place whose memory the program may change: a commit of memory that is already committed can
/// change its protection.
pub(crate) unsafe fn virtual_alloc(
    address: usize,
    size: usize,
    allocation_type: u32,
    protect: u32,
) -> Result<*mut c_void, u32> {
    let at = with_exposed_provenance::<c_void>(address);
    // SAFETY: the caller says that the program may change the memory at `address`. An address of 0 is null, which lets
    // Windows choose memory that nothing uses. Windows judges the other arguments and returns null if it refuses.
    let block = unsafe { VirtualAlloc(at, size, allocation_type, protect) };
    if block.is_null() {
        return Err(last_error());
    }
    Ok(block)
}

/// `size` rounded up to a page of Windows, or `None` when the rounded size does not fit in a `usize`.
fn round_up_to_page(size: usize) -> Option<usize> {
    size.div_ceil(WINDOWS_PAGE).checked_mul(WINDOWS_PAGE)
}

/// A new block of `size` bytes, rounded up to a page of Windows, of committed memory with the protection `protect`,
/// which starts on a boundary of `LARGE_BOUNDARY` bytes. It is one ordinary Windows allocation, which `VirtualFree`
/// with `MEM_RELEASE` gives back. The error is the Windows error code.
pub(crate) fn allocate_aligned(size: usize, protect: u32) -> Result<*mut c_void, u32> {
    // VirtualAlloc2 takes a size that is a multiple of the page size. A size that does not round up goes to Windows
    // as it is, and Windows refuses it.
    let size = round_up_to_page(size).unwrap_or(size);
    let mut requirements = MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: null_mut(),
        HighestEndingAddress: null_mut(),
        Alignment: LARGE_BOUNDARY,
    };
    let mut parameter = MEM_EXTENDED_PARAMETER::default();
    // The type of the parameter is in the low 8 bits of this field.
    parameter.Anonymous1._bitfield =
        u64::from(MemExtendedParameterAddressRequirements.cast_unsigned());
    parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
    // SAFETY: a null address lets Windows choose the place, so the call takes memory that nothing uses and changes no
    // other memory. A null process is this one. `parameter` is the one extended parameter that the count says, and it
    // and the `requirements` that it points to live until the call returns. Windows judges the size and the protection
    // and returns null if it refuses.
    let block = unsafe {
        VirtualAlloc2(
            null_mut(),
            null(),
            size,
            MEM_RESERVE | MEM_COMMIT,
            protect,
            &raw mut parameter,
            1,
        )
    };
    if block.is_null() {
        return Err(last_error());
    }
    Ok(block)
}

/// `VirtualFree` with the program's own arguments. The error is the Windows error code.
///
/// # Safety
///
/// What the call frees is memory that the program may free: nothing in retax uses it, and it is not in a mappable
/// reservation.
pub(crate) unsafe fn virtual_free(
    address: *mut c_void,
    size: usize,
    free_type: u32,
) -> Result<(), u32> {
    // SAFETY: the caller says that the program may free this memory. Windows refuses arguments that fit no allocation.
    let freed = unsafe { VirtualFree(address, size, free_type) };
    if freed == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// Sets this thread's Windows error code, which the program reads with `GetLastError`.
pub(crate) fn set_last_error(code: u32) {
    // SAFETY: SetLastError writes only this thread's last-error value.
    unsafe { SetLastError(code) };
}

/// The Windows error code of the call that just failed on this thread.
fn last_error() -> u32 {
    // SAFETY: GetLastError takes no arguments and reads only this thread's last-error value.
    unsafe { GetLastError() }
}

/// Checks where `MapViewOfFile3` put the view that it mapped for `address`. A view anywhere else is unmapped with
/// `unmap`, before the error `ERROR_INVALID_ADDRESS` is given, so that it does not stay mapped. A failed unmapping gives
/// its own error.
fn check_placed(
    view: usize,
    address: usize,
    unmap: impl FnOnce(usize) -> Result<(), u32>,
) -> Result<(), u32> {
    if view == address {
        return Ok(());
    }
    unmap(view)?;
    Err(ERROR_INVALID_ADDRESS)
}

/// The distance of slot `slot` from the start of the section, in bytes, or `None` for a slot outside it.
fn slot_offset(slot: u32) -> Option<usize> {
    if slot >= SECTION_PAGES {
        return None;
    }
    usize::try_from(slot).ok()?.checked_mul(PAGE)
}

/// `VirtualFree` on placeholders: a split, a merge or a release, as `free_type` says.
///
/// # Safety
///
/// The `len` bytes from `address` are what `free_type` acts on in a placeholder reservation that `WindowsOs` made, and
/// no view is mapped there. With `MEM_RELEASE` alone, `len` is 0 and the whole reservation at `address` goes.
unsafe fn free_placeholders(address: usize, len: usize, free_type: u32) -> Result<(), u32> {
    let at = with_exposed_provenance_mut(address);
    // SAFETY: the caller says that the call acts only on placeholders of retax, which hold no memory that anything
    // uses. Windows refuses a range that does not fit them.
    let done = unsafe { VirtualFree(at, len, free_type) };
    if done == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// The Windows calls of the page records: the one section, one view of the whole section, and the placeholders. The
/// handle and the address are kept as numbers, so that the records can be shared between threads. Both are made at the
/// first page allocation.
///
/// `Pages` is the only caller. The addresses that it passes are those of reservations and mappings that it made through
/// this value and recorded, which is what makes the calls on them sound.
#[derive(Default)]
pub(crate) struct WindowsOs {
    /// The handle of the section, or 0 before it is made.
    section: usize,
    /// The address of the view of the whole section, or 0 before it is mapped.
    view: usize,
}

impl WindowsOs {
    /// The address of the view of the whole section. The section and the view are made on the first call.
    fn view(&mut self) -> Result<usize, u32> {
        if self.section == 0 {
            // The size is passed in two halves.
            let high = u32::try_from(SECTION_BYTES >> 32).map_err(|_| ERROR_INVALID_PARAMETER)?;
            let low = u32::try_from(SECTION_BYTES & u64::from(u32::MAX))
                .map_err(|_| ERROR_INVALID_PARAMETER)?;
            // SAFETY: INVALID_HANDLE_VALUE asks for a section backed by the paging file, with no name and the default
            // security. SEC_RESERVE commits none of it. The call changes no existing memory.
            let section = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    null(),
                    PAGE_READWRITE | SEC_RESERVE,
                    high,
                    low,
                    null(),
                )
            };
            if section.is_null() {
                return Err(last_error());
            }
            self.section = section.addr();
        }
        if self.view == 0 {
            // SAFETY: `self.section` is the handle made above, which is never closed. Windows chooses the place of
            // the view, so it covers no memory that is in use.
            let view = unsafe {
                MapViewOfFile(
                    without_provenance_mut(self.section),
                    FILE_MAP_WRITE,
                    0,
                    0,
                    0,
                )
            };
            if view.Value.is_null() {
                return Err(last_error());
            }
            self.view = view.Value.expose_provenance();
        }
        Ok(self.view)
    }
}

impl Os for WindowsOs {
    fn commit(&mut self, first_slot: u32, count: u32) -> Result<(), u32> {
        // The pages must lie in the section, or the commit would reach past the view of it.
        if first_slot
            .checked_add(count)
            .is_none_or(|end| end > SECTION_PAGES)
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let view = self.view()?;
        let offset = slot_offset(first_slot).ok_or(ERROR_INVALID_PARAMETER)?;
        let len = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(PAGE))
            .ok_or(ERROR_INVALID_PARAMETER)?;
        let address = with_exposed_provenance::<c_void>(view).wrapping_byte_add(offset);
        // SAFETY: the address is in the view, which stays mapped. Committing gives memory to reserved pages of the
        // section and leaves the bytes of committed ones as they are. Windows refuses a range that leaves the view's
        // reservation.
        let committed = unsafe { VirtualAlloc(address, len, MEM_COMMIT, PAGE_READWRITE) };
        if committed.is_null() {
            return Err(last_error());
        }
        Ok(())
    }

    fn zero(&mut self, slot: u32) -> Result<(), u32> {
        let offset = slot_offset(slot).ok_or(ERROR_INVALID_PARAMETER)?;
        let page = with_exposed_provenance_mut::<u8>(self.view()?).wrapping_add(offset);
        // SAFETY: `slot_offset` keeps the `PAGE` bytes inside the view of the whole section, which stays mapped and
        // writable, and no Rust reference points into it. A slot that was never committed faults, which ends the
        // process without changing memory; the records zero only pages that they committed.
        unsafe { page.write_bytes(0, PAGE) };
        Ok(())
    }

    fn reserve_placeholder(
        &mut self,
        address: usize,
        len: usize,
        top_down: bool,
    ) -> Result<usize, u32> {
        // Windows takes MEM_TOP_DOWN with an address too, and then places the reservation at the address.
        let top_down = if top_down { MEM_TOP_DOWN } else { 0 };
        // SAFETY: a placeholder reservation takes only address space that is free, so it changes no memory. An address
        // of 0 is null, which lets Windows choose the place. No extended parameters are passed.
        let base = unsafe {
            VirtualAlloc2(
                null_mut(),
                with_exposed_provenance(address),
                len,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER | top_down,
                PAGE_NOACCESS,
                null_mut(),
                0,
            )
        };
        if base.is_null() {
            return Err(last_error());
        }
        Ok(base.expose_provenance())
    }

    fn split(&mut self, address: usize, len: usize) -> Result<(), u32> {
        // SAFETY: `Pages` splits only inside a placeholder that it reserved and has not mapped.
        unsafe { free_placeholders(address, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) }
    }

    fn map(&mut self, address: usize, slot: u32, protect: u32) -> Result<(), u32> {
        let offset = slot_offset(slot)
            .and_then(|offset| u64::try_from(offset).ok())
            .ok_or(ERROR_INVALID_PARAMETER)?;
        // SAFETY: MEM_REPLACE_PLACEHOLDER maps only where a placeholder has exactly this address and size, so the view
        // covers no memory that is in use. A section handle that is not made yet is refused. No extended parameters
        // are passed.
        let view = unsafe {
            MapViewOfFile3(
                without_provenance_mut(self.section),
                null_mut(),
                with_exposed_provenance(address),
                offset,
                PAGE,
                MEM_REPLACE_PLACEHOLDER,
                protect,
                null_mut(),
                0,
            )
        };
        if view.Value.is_null() {
            return Err(last_error());
        }
        // The program uses the address that it asked for, so a view anywhere else is a failure, and it is unmapped first.
        check_placed(view.Value.addr(), address, |at| self.unmap(at))
    }

    fn unmap(&mut self, address: usize) -> Result<(), u32> {
        let view = MEMORY_MAPPED_VIEW_ADDRESS {
            Value: with_exposed_provenance_mut(address),
        };
        // SAFETY: GetCurrentProcess takes no arguments and gives a handle that needs no closing.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: `address` is a view that `map` mapped over a placeholder, and nothing uses its memory: `Pages` unmaps
        // only the views that it records, and `map` unmaps a view that Windows placed elsewhere. The view becomes a
        // placeholder again, and the section keeps its bytes.
        let unmapped = unsafe { UnmapViewOfFile2(process, view, MEM_PRESERVE_PLACEHOLDER) };
        if unmapped == 0 {
            return Err(last_error());
        }
        Ok(())
    }

    fn merge(&mut self, base: usize, len: usize) -> Result<(), u32> {
        // SAFETY: `Pages` passes the base and the whole length of a reservation whose views it has unmapped, so the range
        // is its placeholders and nothing else.
        unsafe { free_placeholders(base, len, MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS) }
    }

    fn release_placeholders(&mut self, base: usize) -> Result<(), u32> {
        // SAFETY: `base` is a reservation that `Pages` made and has unmapped, and it is one placeholder: `merge` made it
        // one first, if it was split.
        unsafe { free_placeholders(base, 0, MEM_RELEASE) }
    }
}

#[cfg(test)]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "the tests add page offsets to the addresses that Windows gave"
)]
mod tests {
    use std::mem::size_of;
    use std::ptr::with_exposed_provenance;

    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};

    use super::*;

    /// What Windows says about the memory at `address`. The query reads none of the bytes there.
    fn region_at(address: usize) -> MEMORY_BASIC_INFORMATION {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `info` is the structure that `VirtualQuery` fills, and it lives until the call returns. The query reads
        // none of the bytes at `address`, so the address may be uncommitted.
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
    fn a_section_page_is_reserved_until_it_is_committed() {
        // The section is made with SEC_RESERVE, so a page takes no memory until a commit gives it some.
        let mut os = WindowsOs::default();
        assert_eq!(os.commit(0, 1), Ok(()));
        assert_eq!(region_at(os.view).State, MEM_COMMIT);
        assert_eq!(
            region_at(os.view + PAGE).State,
            MEM_RESERVE,
            "slot 1 was never committed"
        );
    }

    #[test]
    fn a_commit_that_reaches_past_the_section_is_refused_before_windows_is_asked() {
        let mut os = WindowsOs::default();
        assert_eq!(
            os.commit(SECTION_PAGES - 1, 2),
            Err(ERROR_INVALID_PARAMETER)
        );
        assert_eq!(os.commit(u32::MAX, 2), Err(ERROR_INVALID_PARAMETER));
        // The last page of the section is the last one that a commit can give.
        assert_eq!(os.commit(SECTION_PAGES - 1, 1), Ok(()));
    }

    #[test]
    fn a_view_that_windows_placed_elsewhere_is_unmapped_and_refused() {
        let mut unmapped = Vec::new();
        assert_eq!(
            check_placed(0x2000, 0x1000, |at| {
                unmapped.push(at);
                Ok(())
            }),
            Err(ERROR_INVALID_ADDRESS)
        );
        assert_eq!(unmapped, [0x2000], "the view that was placed elsewhere");

        let mut unmapped = Vec::new();
        assert_eq!(
            check_placed(0x1000, 0x1000, |at| {
                unmapped.push(at);
                Ok(())
            }),
            Ok(())
        );
        assert!(unmapped.is_empty(), "a view where it was asked stays");
        assert_eq!(check_placed(0x2000, 0x1000, |_| Err(5)), Err(5));
    }

    #[test]
    fn committing_committed_pages_succeeds_and_keeps_their_bytes() {
        let mut os = WindowsOs::default();
        assert_eq!(os.commit(0, 2), Ok(()));
        let first = std::ptr::with_exposed_provenance_mut::<u8>(os.view);
        // SAFETY: the first byte of the view is in slot 0, which was committed above, and only this test uses it.
        unsafe { first.write(0x5A) };
        // The same slots and one more, as after an allocation that failed once its pages were committed.
        assert_eq!(os.commit(0, 3), Ok(()));
        // SAFETY: as above.
        assert_eq!(unsafe { first.read() }, 0x5A);
    }

    #[test]
    fn a_slot_outside_the_section_is_refused() {
        let mut os = WindowsOs::default();
        assert_eq!(os.zero(SECTION_PAGES), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(os.zero(u32::MAX), Err(ERROR_INVALID_PARAMETER));
    }

    #[test]
    fn a_size_of_one_byte_gives_a_block() {
        let block = allocate_aligned(1, PAGE_READWRITE).expect("Windows gives a block of one byte");
        assert!(!block.is_null());
        // SAFETY: `block` is the block that `allocate_aligned` gave, released here once, and nothing else refers to it.
        assert_eq!(unsafe { virtual_free(block, 0, MEM_RELEASE) }, Ok(()));
    }

    #[test]
    fn a_size_is_rounded_up_to_a_page_of_windows() {
        assert_eq!(round_up_to_page(0), Some(0));
        assert_eq!(round_up_to_page(1), Some(0x1000));
        assert_eq!(round_up_to_page(0x1000), Some(0x1000));
        assert_eq!(round_up_to_page(0x1001), Some(0x2000));
        // A size that does not round up gives None, and `allocate_aligned` passes that size to Windows unchanged.
        assert_eq!(round_up_to_page(usize::MAX), None);
    }

    #[test]
    fn a_size_that_does_not_round_up_is_refused_by_windows() {
        assert!(
            allocate_aligned(usize::MAX, PAGE_READWRITE).is_err(),
            "Windows refuses the size"
        );
    }
}
