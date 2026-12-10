#![forbid(unsafe_code)]
//! The records of physical pages, and of the mappable reservations that pages are mapped into. A page has a number
//! from 1: number `n` is slot `n - 1` of the one section, and `Pages` keeps its record at index `n - 1`. This module
//! makes no Windows calls. They go through the `Os` trait, which the tests replace with a fake that records them.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use crate::checks::map_protection;
use crate::{PAGE, SECTION_PAGES, Stop};

/// The Windows calls that the records make. Each gives the Windows error code when it fails. The Windows
/// implementation makes them on the section and its placeholders.
///
/// The records make each call only with the preconditions below. The Windows implementation's SAFETY comments rely on
/// them: the addresses come from the records, the slots are slots of the one section, a committed slot is one that the
/// records allocated, and the counts are bounded by the section.
pub(crate) trait Os {
    /// Commits `count` pages of the section from slot `first_slot`, through the section's one view. The slots are
    /// below the end of the section: `first_slot + count` is at most `SECTION_PAGES`.
    fn commit(&mut self, first_slot: u32, count: u32) -> Result<(), u32>;
    /// Zeroes the page in slot `slot`. The slot is committed, because the records zero only the pages that they
    /// committed.
    fn zero(&mut self, slot: u32) -> Result<(), u32>;
    /// Reserves `len` bytes of placeholders at `address`, or anywhere if `address` is 0, and gives the base. `len` is a
    /// whole number of pages. Windows takes only free address space, so when `address` is not 0 the range overlaps no
    /// reservation that the records hold, which they check first.
    fn reserve_placeholder(
        &mut self,
        address: usize,
        len: usize,
        top_down: bool,
    ) -> Result<usize, u32>;
    /// Splits the placeholder that starts at `address`, so that its first `len` bytes are a placeholder of their own.
    /// The placeholder is one that the records reserved, and no view is mapped in the range.
    fn split(&mut self, address: usize, len: usize) -> Result<(), u32>;
    /// Maps the page in slot `slot` at the placeholder `address`, with the protection `protect`. The placeholder is one
    /// page that the records reserved and have not mapped, and the slot is a committed one of the section.
    fn map(&mut self, address: usize, slot: u32, protect: u32) -> Result<(), u32>;
    /// Unmaps the view at `address`, which `map` mapped over a placeholder, and which becomes a placeholder again. The
    /// records still hold the view, or `map` placed it elsewhere and unmaps it at once. Nothing uses its memory.
    fn unmap(&mut self, address: usize) -> Result<(), u32>;
    /// Merges the placeholders of the `len` bytes at `base` into one placeholder. The records hold the reservation there,
    /// and they have unmapped its views. Only a reservation that was split is merged, since Windows refuses to merge a
    /// single placeholder.
    fn merge(&mut self, base: usize, len: usize) -> Result<(), u32>;
    /// Releases the reservation at `base`, with its whole length. The records hold it and have unmapped its views, and
    /// it is one placeholder: `merge` made it one first, if it was split.
    fn release_placeholders(&mut self, base: usize) -> Result<(), u32>;
}

/// Why a page call failed.
#[derive(Debug, PartialEq, Eq)]
pub enum Failed {
    /// The request is refused, or Windows failed before anything changed. Nothing has changed, and the call reports
    /// failure.
    Refused,
    /// A value that is not understood. The command ends the program with its message.
    Stop(Stop),
    /// Windows refused half-way through a change. The command ends the program, naming the call and its error code.
    Windows(&'static str, u32),
}

/// The record of one page, by its slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    /// Not allocated. Its number is on the free list.
    Free,
    /// Allocated. `views` counts the places where it is mapped.
    Held { views: u32 },
    /// Freed while mapped. It keeps its bytes and is not handed out until `views` is 0.
    Released { views: u32 },
}

/// A mappable reservation: placeholders that pages are mapped into.
#[derive(Debug, PartialEq, Eq)]
struct Mappable {
    /// The number of pages in the reservation.
    pages: u32,
    /// The page index where each placeholder starts.
    starts: BTreeSet<u32>,
    /// The page number that is mapped at each mapped page index.
    mapped: BTreeMap<u32, u32>,
    /// The protection of the mapped pages. It comes from the request that made the reservation, because the map
    /// functions take no protection argument.
    protect: u32,
}

/// The page records and the mappable reservations, over the Windows calls in `os`.
#[allow(
    clippy::struct_field_names,
    reason = "`pages` is the name the plan gives the page records"
)]
pub(crate) struct Pages<O: Os> {
    os: O,
    /// One record per slot: the page with number `n` is at index `n - 1`.
    pages: Vec<Page>,
    /// The numbers of the free pages, the last freed last. The last one is handed out first.
    free: Vec<u32>,
    /// The mappable reservations, by base address.
    reservations: BTreeMap<usize, Mappable>,
}

impl<O: Os> Pages<O> {
    /// Records with no page yet, over the Windows calls of `os`.
    pub(crate) fn new(os: O) -> Self {
        Self {
            os,
            pages: Vec::new(),
            free: Vec::new(),
            reservations: BTreeMap::new(),
        }
    }

    /// The record of the page with `number`, or `None` if no page has that number: number 0, or a number past the
    /// pages made so far.
    fn record(&mut self, number: u32) -> Option<&mut Page> {
        let index = usize::try_from(number).ok()?.checked_sub(1)?;
        self.pages.get_mut(index)
    }

    /// Allocates `count` pages and gives their numbers. The last freed pages are handed out first, each zeroed;
    /// the rest are new pages, which are committed. Either all `count` pages are given or none. A refused call changes
    /// no record: the pages, the free list and the reservations are as they were before it. A count of 0 gives no
    /// numbers and makes no call.
    ///
    /// # Errors
    ///
    /// `Failed::Refused` when the pages would pass `SECTION_PAGES`, or when a commit or a zeroing fails.
    pub(crate) fn allocate(&mut self, count: usize) -> Result<Vec<u32>, Failed> {
        let reused = count.min(self.free.len());
        let fresh = count.saturating_sub(reused);
        if fresh > (SECTION_PAGES as usize).saturating_sub(self.pages.len()) {
            return Err(Failed::Refused);
        }
        let first_slot = u32::try_from(self.pages.len()).map_err(|_| Failed::Refused)?;
        let first_number = first_slot.checked_add(1).ok_or(Failed::Refused)?;
        if fresh > 0 {
            let fresh_count = u32::try_from(fresh).map_err(|_| Failed::Refused)?;
            self.os
                .commit(first_slot, fresh_count)
                .map_err(|_| Failed::Refused)?;
        }
        // The last freed pages come first, and each is zeroed before it is handed out.
        let reused_numbers: Vec<u32> = self.free.iter().rev().take(reused).copied().collect();
        for &number in &reused_numbers {
            let slot = number.checked_sub(1).ok_or(Failed::Refused)?;
            self.os.zero(slot).map_err(|_| Failed::Refused)?;
        }
        self.free.truncate(self.free.len().saturating_sub(reused));
        for &number in &reused_numbers {
            // The free list holds only the numbers of free pages, so each record exists and is `Free`.
            if let Some(record) = self.record(number) {
                *record = Page::Held { views: 0 };
            }
        }
        self.pages
            .extend(std::iter::repeat_n(Page::Held { views: 0 }, fresh));
        let mut numbers = reused_numbers;
        numbers.extend((first_number..).take(fresh));
        Ok(numbers)
    }

    /// Frees the pages with `numbers`. A page that is mapped becomes `Released`: it keeps its bytes, and its number is
    /// not handed out until it is unmapped. Every number is checked before any page changes, so a number of 0, a
    /// number that is not held, or a number given twice refuses the whole call. No Windows call is made.
    ///
    /// # Errors
    ///
    /// `Failed::Refused` when a number is refused, with nothing changed.
    pub(crate) fn free(&mut self, numbers: &[u32]) -> Result<(), Failed> {
        // Every number is checked before any page changes.
        let mut seen = BTreeSet::new();
        let mut held = Vec::with_capacity(numbers.len());
        for &number in numbers {
            if !seen.insert(number) {
                return Err(Failed::Refused);
            }
            let Some(Page::Held { views }) = self.record(number) else {
                return Err(Failed::Refused);
            };
            held.push((number, *views));
        }
        for (number, views) in held {
            let page = if views == 0 {
                self.free.push(number);
                Page::Free
            } else {
                Page::Released { views }
            };
            // The record exists: each number was checked above.
            if let Some(record) = self.record(number) {
                *record = page;
            }
        }
        Ok(())
    }

    /// Reserves `size` bytes of mappable address space, as `XMemVirtualAlloc` asks for them, and gives its base. An
    /// address is rounded down to 64 KB and the end up, and an address of 0 lets Windows choose the place. The
    /// reservation keeps `protect`, which its mapped pages get.
    ///
    /// # Errors
    ///
    /// `Failed::Refused` for a size of 0, a range or a page count that does not fit, a protection that a mapped page
    /// cannot have, a range that overlaps a reservation, or a placeholder reservation that Windows refuses. Nothing
    /// changes.
    pub(crate) fn reserve(
        &mut self,
        address: usize,
        size: usize,
        top_down: bool,
        protect: u32,
    ) -> Result<usize, Failed> {
        let protect = map_protection(protect).map_err(|_| Failed::Refused)?;
        let (start, end) = Self::reserved_range(address, size).ok_or(Failed::Refused)?;
        let len = end.checked_sub(start).ok_or(Failed::Refused)?;
        let pages = u32::try_from(len / PAGE).map_err(|_| Failed::Refused)?;
        if address != 0 && self.overlaps(start, end) {
            return Err(Failed::Refused);
        }
        let base = self
            .os
            .reserve_placeholder(start, len, top_down)
            .map_err(|_| Failed::Refused)?;
        self.reservations.insert(
            base,
            Mappable {
                pages,
                starts: BTreeSet::from([0]),
                mapped: BTreeMap::new(),
                protect,
            },
        );
        Ok(base)
    }

    /// Puts page `numbers[i]` at the page `i` places after `address`, in one mappable reservation. Where the list is
    /// null, or an entry is 0, the page at that place is unmapped instead. A page already mapped there is unmapped
    /// first. Every check is made before any change.
    ///
    /// # Errors
    ///
    /// `Failed::Refused` when the count is above the section, the list has another length, `address` is not on a
    /// 64 KB boundary, the row leaves its reservation, or a number is not held. Nothing changes then.
    /// `Failed::Windows` when Windows refuses a step; the steps before it stay.
    pub(crate) fn map_row(
        &mut self,
        address: usize,
        count: usize,
        numbers: Option<&[u32]>,
    ) -> Result<(), Failed> {
        if count > SECTION_PAGES as usize || numbers.is_some_and(|list| list.len() != count) {
            return Err(Failed::Refused);
        }
        if count == 0 {
            return Ok(());
        }
        if !Self::aligned(address)
            || numbers.is_some_and(|list| list.iter().any(|&number| !self.is_usable(number)))
        {
            return Err(Failed::Refused);
        }
        let len = count.checked_mul(PAGE).ok_or(Failed::Refused)?;
        let base = self.holding_range(address, len).ok_or(Failed::Refused)?;
        let first = Self::index_of(base, address).ok_or(Failed::Refused)?;
        for position in 0..count {
            let number = match numbers {
                None => 0,
                Some(list) => *list.get(position).ok_or(Failed::Refused)?,
            };
            let offset = u32::try_from(position).map_err(|_| Failed::Refused)?;
            let index = first.checked_add(offset).ok_or(Failed::Refused)?;
            self.place(base, index, number)?;
        }
        Ok(())
    }

    /// Maps `numbers[i]` at `addresses[i]`, each in a mappable reservation. Where the list is null, or an entry is 0,
    /// the address is unmapped instead. Every entry is checked before any change, so a refused call changes nothing.
    ///
    /// # Errors
    ///
    /// As `map_row`, for each entry.
    pub(crate) fn map_scatter(
        &mut self,
        addresses: &[usize],
        numbers: Option<&[u32]>,
    ) -> Result<(), Failed> {
        if addresses.len() > SECTION_PAGES as usize
            || numbers.is_some_and(|list| list.len() != addresses.len())
        {
            return Err(Failed::Refused);
        }
        let mut steps = Vec::with_capacity(addresses.len());
        for (position, &address) in addresses.iter().enumerate() {
            let number = match numbers {
                None => 0,
                Some(list) => *list.get(position).ok_or(Failed::Refused)?,
            };
            steps.push(self.step(address, number)?);
        }
        for (base, index, number) in steps {
            self.place(base, index, number)?;
        }
        Ok(())
    }

    /// Whether the `size` bytes from `address` overlap a mappable reservation. A range that runs past the top of the
    /// address space counts as running to the top, and an empty range overlaps nothing.
    pub(crate) fn overlaps_mappable(&self, address: usize, size: usize) -> bool {
        size != 0 && self.overlaps(address, address.saturating_add(size))
    }

    /// Whether `address` is inside a mappable reservation.
    pub(crate) fn owns(&self, address: usize) -> bool {
        self.holding(address).is_some()
    }

    /// Unmaps the pages that overlap the `size` bytes from `address`, in a mappable reservation. A size of 0 means the
    /// whole reservation, and then `address` must be its base. Otherwise the range must lie inside the reservation.
    ///
    /// # Errors
    ///
    /// `Failed::Refused` when `address` is in no reservation, or the range does not fit in it. Nothing changes then.
    /// `Failed::Windows` when Windows refuses an unmapping; the unmappings before it stay.
    pub(crate) fn decommit(&mut self, address: usize, size: usize) -> Result<(), Failed> {
        let base = self.holding(address).ok_or(Failed::Refused)?;
        let (lower, upper) = if size == 0 {
            if address != base {
                return Err(Failed::Refused);
            }
            (Bound::Unbounded, Bound::Unbounded)
        } else {
            let end = address.checked_add(size).ok_or(Failed::Refused)?;
            let reservation = self.reservations.get(&base).ok_or(Failed::Refused)?;
            if end > Self::end_of(base, reservation).ok_or(Failed::Refused)? {
                return Err(Failed::Refused);
            }
            let first = Self::index_of(base, address).ok_or(Failed::Refused)?;
            let last = Self::index_of(base, end.checked_sub(1).ok_or(Failed::Refused)?)
                .ok_or(Failed::Refused)?;
            (Bound::Included(first), Bound::Included(last))
        };
        let reservation = self.reservations.get(&base).ok_or(Failed::Refused)?;
        let indices: Vec<u32> = reservation
            .mapped
            .range((lower, upper))
            .map(|(&index, _)| index)
            .collect();
        for index in indices {
            self.unmap_at(base, index)?;
        }
        Ok(())
    }

    /// Releases the mappable reservation at `address`, as `VirtualFree` with `MEM_RELEASE` asks: `address` is its base
    /// and `size` is 0. Every page mapped there is unmapped first, so a page freed while mapped is free from then on.
    /// When the reservation was split, its placeholders are merged next, and the record then holds one placeholder, as
    /// Windows does. So a release that Windows refuses after the merge keeps the reservation with that record.
    ///
    /// # Errors
    ///
    /// `Failed::Refused` when `address` is not the base of a reservation, or `size` is not 0. Nothing changes then.
    /// `Failed::Windows` when Windows refuses an unmapping, the merge or the release; the unmappings before it stay, and a
    /// refused release keeps the reservation.
    pub(crate) fn release(&mut self, address: usize, size: usize) -> Result<(), Failed> {
        if size != 0 {
            return Err(Failed::Refused);
        }
        let reservation = self.reservations.get(&address).ok_or(Failed::Refused)?;
        let len = Self::page_bytes(reservation.pages).ok_or(Failed::Refused)?;
        let split = reservation.starts.len() > 1;
        let mapped: Vec<u32> = reservation.mapped.keys().copied().collect();
        for index in mapped {
            self.unmap_at(address, index)?;
        }
        if split {
            self.os
                .merge(address, len)
                .map_err(|code| Failed::Windows("VirtualFree", code))?;
            // Windows holds one placeholder now, so the record does too. A merge that is refused changes nothing here.
            if let Some(reservation) = self.reservations.get_mut(&address) {
                reservation.starts = BTreeSet::from([0]);
            }
        }
        self.os
            .release_placeholders(address)
            .map_err(|code| Failed::Windows("VirtualFree", code))?;
        self.reservations.remove(&address);
        Ok(())
    }

    /// Makes page `number` at `index` of the reservation at `base`, or nothing when `number` is 0. A view that is
    /// already there goes first. The caller has checked the arguments, so a refusal here is Windows'.
    fn place(&mut self, base: usize, index: u32, number: u32) -> Result<(), Failed> {
        self.unmap_at(base, index)?;
        if number == 0 {
            return Ok(());
        }
        self.ensure_single(base, index)?;
        let protect = self.reservations.get(&base).ok_or(Failed::Refused)?.protect;
        let address = Self::address_of(base, index).ok_or(Failed::Refused)?;
        let slot = number.checked_sub(1).ok_or(Failed::Refused)?;
        self.os
            .map(address, slot, protect)
            .map_err(|code| Failed::Windows("MapViewOfFile3", code))?;
        if let Some(reservation) = self.reservations.get_mut(&base) {
            reservation.mapped.insert(index, number);
        }
        self.view_added(number);
        Ok(())
    }

    /// Unmaps the page at `index` of the reservation at `base`, if one is mapped there. When Windows refuses, the
    /// record stays as it was.
    fn unmap_at(&mut self, base: usize, index: u32) -> Result<(), Failed> {
        let Some(number) = self
            .reservations
            .get(&base)
            .and_then(|reservation| reservation.mapped.get(&index))
            .copied()
        else {
            return Ok(());
        };
        let address = Self::address_of(base, index).ok_or(Failed::Refused)?;
        self.os
            .unmap(address)
            .map_err(|code| Failed::Windows("UnmapViewOfFile2", code))?;
        if let Some(reservation) = self.reservations.get_mut(&base) {
            reservation.mapped.remove(&index);
        }
        self.view_gone(number);
        Ok(())
    }

    /// Makes the page at `index` of the reservation at `base` a placeholder of its own, so that a view can replace
    /// it. Only the splits that are needed are made, and each is recorded once Windows has made it.
    fn ensure_single(&mut self, base: usize, index: u32) -> Result<(), Failed> {
        let reservation = self.reservations.get_mut(&base).ok_or(Failed::Refused)?;
        let start = reservation
            .starts
            .range(..=index)
            .next_back()
            .copied()
            .ok_or(Failed::Refused)?;
        let after_start = start.checked_add(1).ok_or(Failed::Refused)?;
        let end = reservation
            .starts
            .range(after_start..)
            .next()
            .copied()
            .unwrap_or(reservation.pages);
        if end.checked_sub(start) == Some(1) {
            return Ok(());
        }
        if index > start {
            let at = Self::address_of(base, start).ok_or(Failed::Refused)?;
            let pages = index.checked_sub(start).ok_or(Failed::Refused)?;
            let len = Self::page_bytes(pages).ok_or(Failed::Refused)?;
            self.os
                .split(at, len)
                .map_err(|code| Failed::Windows("VirtualFree", code))?;
            reservation.starts.insert(index);
        }
        let after = index.checked_add(1).ok_or(Failed::Refused)?;
        if after < end {
            let at = Self::address_of(base, index).ok_or(Failed::Refused)?;
            self.os
                .split(at, PAGE)
                .map_err(|code| Failed::Windows("VirtualFree", code))?;
            reservation.starts.insert(after);
        }
        Ok(())
    }

    /// Counts one more place where page `number` is mapped. The number was checked to be held.
    fn view_added(&mut self, number: u32) {
        if let Some(Page::Held { views }) = self.record(number) {
            *views = views.saturating_add(1);
        }
    }

    /// Counts one place fewer where page `number` is mapped. A released page whose last view goes is free, and its
    /// number goes on the free list.
    fn view_gone(&mut self, number: u32) {
        let Some(page) = self.record(number) else {
            return;
        };
        let (next, freed) = match *page {
            Page::Free => (Page::Free, false),
            Page::Held { views } => (
                Page::Held {
                    views: views.saturating_sub(1),
                },
                false,
            ),
            Page::Released { views } => {
                let views = views.saturating_sub(1);
                if views == 0 {
                    (Page::Free, true)
                } else {
                    (Page::Released { views }, false)
                }
            }
        };
        *page = next;
        if freed {
            self.free.push(number);
        }
    }

    /// Checks one entry of a scatter. The address must be on a 64 KB boundary inside a reservation, and the number
    /// must be usable. Gives the reservation's base, the page's index and the number.
    fn step(&self, address: usize, number: u32) -> Result<(usize, u32, u32), Failed> {
        if !Self::aligned(address) || !self.is_usable(number) {
            return Err(Failed::Refused);
        }
        let base = self.holding(address).ok_or(Failed::Refused)?;
        let index = Self::index_of(base, address).ok_or(Failed::Refused)?;
        Ok((base, index, number))
    }

    /// Whether an entry with `number` may be used: a 0 unmaps, and a held page may be mapped.
    fn is_usable(&self, number: u32) -> bool {
        number == 0 || matches!(self.page(number), Some(Page::Held { .. }))
    }

    /// The record of the page with `number`, if one exists. Unlike `record`, this changes nothing.
    fn page(&self, number: u32) -> Option<Page> {
        let index = usize::try_from(number).ok()?.checked_sub(1)?;
        self.pages.get(index).copied()
    }

    /// The base of the reservation that holds `address`, if one does.
    fn holding(&self, address: usize) -> Option<usize> {
        let (&base, reservation) = self.reservations.range(..=address).next_back()?;
        (address < Self::end_of(base, reservation)?).then_some(base)
    }

    /// The base of the reservation that holds all `len` bytes from `address`, if one does.
    fn holding_range(&self, address: usize, len: usize) -> Option<usize> {
        let base = self.holding(address)?;
        let end = address.checked_add(len)?;
        let reservation = self.reservations.get(&base)?;
        (end <= Self::end_of(base, reservation)?).then_some(base)
    }

    /// Whether a reservation overlaps the addresses from `start` up to `end`. The reservations do not overlap one
    /// another, so only the one with the highest base below `end` can reach `start`.
    fn overlaps(&self, start: usize, end: usize) -> bool {
        self.reservations
            .range(..end)
            .next_back()
            .is_some_and(|(&base, reservation)| {
                Self::end_of(base, reservation)
                    .is_none_or(|reservation_end| reservation_end > start)
            })
    }

    /// The number of bytes in `pages` pages, or `None` if that does not fit.
    fn page_bytes(pages: u32) -> Option<usize> {
        usize::try_from(pages).ok()?.checked_mul(PAGE)
    }

    /// The address of the page at `index` of the reservation at `base`.
    fn address_of(base: usize, index: u32) -> Option<usize> {
        base.checked_add(Self::page_bytes(index)?)
    }

    /// The index of the page that holds `address` in the reservation at `base`. A page is 64 KB, so this rounds down.
    fn index_of(base: usize, address: usize) -> Option<u32> {
        u32::try_from(address.checked_sub(base)? / PAGE).ok()
    }

    /// The address just past the reservation `reservation` at `base`.
    fn end_of(base: usize, reservation: &Mappable) -> Option<usize> {
        base.checked_add(Self::page_bytes(reservation.pages)?)
    }

    /// The start and end of the reservation that a request for `size` bytes at `address` makes. An address is rounded
    /// down to 64 KB and the end up. An address of 0 gives a start of 0, which Windows reads as "anywhere". `None` for
    /// a size of 0, a range that does not fit, or an address that rounds down to 0.
    fn reserved_range(address: usize, size: usize) -> Option<(usize, usize)> {
        if size == 0 {
            return None;
        }
        if address == 0 {
            return Some((0, size.checked_next_multiple_of(PAGE)?));
        }
        let start = address.checked_sub(address % PAGE)?;
        if start == 0 {
            return None;
        }
        let end = address.checked_add(size)?.checked_next_multiple_of(PAGE)?;
        Some((start, end))
    }

    /// Whether `address` is on a 64 KB boundary.
    fn aligned(address: usize) -> bool {
        address.is_multiple_of(PAGE)
    }
}

#[cfg(test)]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "the tests add page offsets to the addresses that they pick"
)]
mod tests {
    use windows_sys::Win32::System::Memory::{
        PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_NOCACHE, PAGE_READONLY, PAGE_READWRITE,
    };

    use super::*;

    /// Windows error 8, `ERROR_NOT_ENOUGH_MEMORY`.
    const NOT_ENOUGH_MEMORY: u32 = 8;
    /// Windows error 5, `ERROR_ACCESS_DENIED`.
    const ACCESS_DENIED: u32 = 5;
    /// The base that the fake gives the first reservation made at address 0. It is on a 64 KB boundary.
    const FIRST_BASE: usize = 0x1_0000_0000;

    /// The calls that the tests check.
    #[derive(Debug, PartialEq, Eq)]
    enum Call {
        Commit {
            first_slot: u32,
            count: u32,
        },
        Zero(u32),
        Reserve {
            address: usize,
            len: usize,
            top_down: bool,
        },
        Split {
            address: usize,
            len: usize,
        },
        Map {
            address: usize,
            slot: u32,
            protect: u32,
        },
        Unmap(usize),
        Merge {
            base: usize,
            len: usize,
        },
        Release(usize),
    }

    /// The kinds of call, for choosing the one that fails.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Op {
        Commit,
        Zero,
        Reserve,
        Split,
        Map,
        Unmap,
        Merge,
        Release,
    }

    impl Call {
        fn op(&self) -> Op {
            match self {
                Self::Commit { .. } => Op::Commit,
                Self::Zero(_) => Op::Zero,
                Self::Reserve { .. } => Op::Reserve,
                Self::Split { .. } => Op::Split,
                Self::Map { .. } => Op::Map,
                Self::Unmap(_) => Op::Unmap,
                Self::Merge { .. } => Op::Merge,
                Self::Release(_) => Op::Release,
            }
        }
    }

    /// A fake `Os` that records its calls. `fail` is `(op, skip, error)`: the call of kind `op` that comes after `skip`
    /// calls of that kind, counted since the calls were last cleared, fails with Windows error `error`.
    #[derive(Default)]
    struct Fake {
        calls: Vec<Call>,
        fail: Option<(Op, usize, u32)>,
        /// The base that the next reservation made at address 0 gets.
        next_base: usize,
    }

    impl Fake {
        /// Records `call`, and gives the error that `fail` sets for it.
        fn note(&mut self, call: Call) -> Result<(), u32> {
            let op = call.op();
            let earlier = self.calls.iter().filter(|past| past.op() == op).count();
            self.calls.push(call);
            match self.fail {
                Some((failing, skip, error)) if failing == op && skip == earlier => Err(error),
                _ => Ok(()),
            }
        }
    }

    impl Os for Fake {
        fn commit(&mut self, first_slot: u32, count: u32) -> Result<(), u32> {
            self.note(Call::Commit { first_slot, count })
        }

        fn zero(&mut self, slot: u32) -> Result<(), u32> {
            self.note(Call::Zero(slot))
        }

        fn reserve_placeholder(
            &mut self,
            address: usize,
            len: usize,
            top_down: bool,
        ) -> Result<usize, u32> {
            self.note(Call::Reserve {
                address,
                len,
                top_down,
            })?;
            if address != 0 {
                return Ok(address);
            }
            let base = self.next_base;
            self.next_base = base + len;
            Ok(base)
        }

        fn split(&mut self, address: usize, len: usize) -> Result<(), u32> {
            self.note(Call::Split { address, len })
        }

        fn map(&mut self, address: usize, slot: u32, protect: u32) -> Result<(), u32> {
            self.note(Call::Map {
                address,
                slot,
                protect,
            })
        }

        fn unmap(&mut self, address: usize) -> Result<(), u32> {
            self.note(Call::Unmap(address))
        }

        fn merge(&mut self, base: usize, len: usize) -> Result<(), u32> {
            self.note(Call::Merge { base, len })
        }

        fn release_placeholders(&mut self, base: usize) -> Result<(), u32> {
            self.note(Call::Release(base))
        }
    }

    fn new_pages() -> Pages<Fake> {
        Pages::new(Fake {
            next_base: FIRST_BASE,
            ..Fake::default()
        })
    }

    /// Reserves `count` pages of mappable address space, which the fake places, and gives its base.
    fn reserve_pages(pages: &mut Pages<Fake>, count: usize) -> usize {
        pages
            .reserve(0, count * PAGE, false, PAGE_READWRITE)
            .expect("the fake reserves")
    }

    /// The records of the pages, the free list and the reservations, as text, to compare before and after a call.
    fn records(pages: &Pages<Fake>) -> String {
        format!(
            "{:?} {:?} {:?}",
            pages.pages, pages.free, pages.reservations
        )
    }

    #[test]
    fn numbers_start_at_one() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(3), Ok(vec![1, 2, 3]));
        assert_eq!(
            pages.os.calls,
            [Call::Commit {
                first_slot: 0,
                count: 3
            }]
        );
    }

    #[test]
    fn asking_for_no_pages_gives_no_numbers_and_makes_no_call() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(0), Ok(Vec::new()));
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_request_past_the_section_is_refused_whole() {
        let mut pages = new_pages();
        let cap = SECTION_PAGES as usize;
        assert_eq!(pages.allocate(cap + 1), Err(Failed::Refused));
        assert_eq!(pages.allocate(usize::MAX), Err(Failed::Refused));
        assert_eq!(pages.os.calls, Vec::<Call>::new());
        assert_eq!(
            pages.allocate(cap - 1).map(|numbers| numbers.len()),
            Ok(cap - 1)
        );
        assert_eq!(pages.allocate(2), Err(Failed::Refused));
        assert_eq!(pages.pages.len(), cap - 1);
        assert_eq!(pages.allocate(1), Ok(vec![SECTION_PAGES]));
        assert_eq!(pages.allocate(1), Err(Failed::Refused));
    }

    #[test]
    fn a_failed_commit_changes_nothing() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.free(&[2]), Ok(()));
        pages.os.calls.clear();
        pages.os.fail = Some((Op::Commit, 0, NOT_ENOUGH_MEMORY));
        // Page 2 would be reused and page 3 is new. The commit of page 3 fails, so page 2 is neither taken nor zeroed.
        assert_eq!(pages.allocate(2), Err(Failed::Refused));
        assert_eq!(
            pages.os.calls,
            [Call::Commit {
                first_slot: 2,
                count: 1
            }]
        );
        assert_eq!(pages.free, [2]);
        assert_eq!(pages.pages[1], Page::Free);
        pages.os.fail = None;
        assert_eq!(pages.allocate(2), Ok(vec![2, 3]));
    }

    #[test]
    fn a_failed_zeroing_changes_nothing() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.free(&[1]), Ok(()));
        pages.os.fail = Some((Op::Zero, 0, ACCESS_DENIED));
        assert_eq!(pages.allocate(1), Err(Failed::Refused));
        assert_eq!(pages.free, [1]);
        assert_eq!(pages.pages[0], Page::Free);
    }

    #[test]
    fn a_failed_second_zeroing_changes_no_record() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.free(&[1, 2]), Ok(()));
        pages.os.calls.clear();
        pages.os.fail = Some((Op::Zero, 1, ACCESS_DENIED));
        // Page 2 was freed last, so it is reused first. The zeroing of page 1 is the second, and it fails.
        assert_eq!(pages.allocate(2), Err(Failed::Refused));
        assert_eq!(pages.os.calls, [Call::Zero(1), Call::Zero(0)]);
        assert_eq!(pages.free, [1, 2]);
        assert_eq!(pages.pages, [Page::Free, Page::Free]);
    }

    #[test]
    fn a_freed_page_is_reused_first_and_zeroed() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(3), Ok(vec![1, 2, 3]));
        assert_eq!(pages.free(&[2]), Ok(()));
        pages.os.calls.clear();
        assert_eq!(pages.allocate(1), Ok(vec![2]));
        assert_eq!(pages.os.calls, [Call::Zero(1)]);
        // Page 3 is freed before page 1, so page 1 is handed out first.
        assert_eq!(pages.free(&[3, 1]), Ok(()));
        pages.os.calls.clear();
        assert_eq!(pages.allocate(2), Ok(vec![1, 3]));
        assert_eq!(pages.os.calls, [Call::Zero(0), Call::Zero(2)]);
        assert_eq!(pages.free, Vec::<u32>::new());
    }

    #[test]
    fn a_reused_page_is_held_again_and_can_be_freed() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.free(&[1]), Ok(()));
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.pages, [Page::Held { views: 0 }]);
        assert_eq!(pages.free(&[1]), Ok(()));
        assert_eq!(pages.free, [1]);
        assert_eq!(pages.pages, [Page::Free]);
    }

    #[test]
    fn reuse_takes_only_as_many_freed_pages_as_asked() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(3), Ok(vec![1, 2, 3]));
        assert_eq!(pages.free(&[3, 1]), Ok(()));
        pages.os.calls.clear();
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.free, [3]);
        assert_eq!(pages.os.calls, [Call::Zero(0)]);
    }

    #[test]
    fn a_free_with_a_repeated_zero_or_unknown_number_changes_nothing() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(3), Ok(vec![1, 2, 3]));
        pages.os.calls.clear();
        let refused: [&[u32]; 5] = [&[1, 1], &[1, 0], &[0], &[1, 4], &[4]];
        for numbers in refused {
            assert_eq!(pages.free(numbers), Err(Failed::Refused), "{numbers:?}");
        }
        assert!(
            pages
                .pages
                .iter()
                .all(|page| *page == Page::Held { views: 0 })
        );
        assert_eq!(pages.free, Vec::<u32>::new());
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_page_that_is_already_free_is_refused_and_listed_once() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.free(&[2]), Ok(()));
        pages.os.calls.clear();
        assert_eq!(pages.free(&[2]), Err(Failed::Refused));
        assert_eq!(pages.free, [2]);
        assert_eq!(pages.pages, [Page::Held { views: 0 }, Page::Free]);
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_released_page_is_not_handed_out() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 1);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.free(&[1]), Ok(()));
        assert_eq!(pages.pages[0], Page::Released { views: 1 });
        assert_eq!(pages.free, Vec::<u32>::new());
        assert_eq!(pages.allocate(1), Ok(vec![2]));
        assert_eq!(pages.free(&[1]), Err(Failed::Refused));
    }

    #[test]
    fn a_reservation_is_one_placeholder_range_that_keeps_its_protection() {
        let mut pages = new_pages();
        assert_eq!(
            pages.reserve(0, 3 * PAGE, true, PAGE_READONLY | PAGE_NOCACHE),
            Ok(FIRST_BASE)
        );
        assert_eq!(
            pages.os.calls,
            [Call::Reserve {
                address: 0,
                len: 3 * PAGE,
                top_down: true
            }]
        );
        assert_eq!(
            pages.reservations.get(&FIRST_BASE),
            Some(&Mappable {
                pages: 3,
                starts: BTreeSet::from([0]),
                mapped: BTreeMap::new(),
                protect: PAGE_READONLY,
            })
        );
    }

    #[test]
    fn a_reservation_rounds_its_address_down_and_its_end_up() {
        let mut pages = new_pages();
        let second = FIRST_BASE + 0x10_0000;
        assert_eq!(
            pages.reserve(FIRST_BASE + 0x1234, 0x10, false, PAGE_READWRITE),
            Ok(FIRST_BASE)
        );
        assert_eq!(
            pages.reserve(second + 0xFFF0, 0x20, false, PAGE_READWRITE),
            Ok(second)
        );
        assert_eq!(
            pages.os.calls,
            [
                Call::Reserve {
                    address: FIRST_BASE,
                    len: PAGE,
                    top_down: false
                },
                Call::Reserve {
                    address: second,
                    len: 2 * PAGE,
                    top_down: false
                },
            ]
        );
    }

    #[test]
    fn a_reservation_that_cannot_be_measured_is_refused_before_any_call() {
        let mut pages = new_pages();
        let cases = [
            (0, 0),
            (FIRST_BASE, 0),
            // Rounding the size up overflows.
            (0, usize::MAX),
            // The end overflows.
            (FIRST_BASE, usize::MAX),
            // Its 2^32 pages do not fit the page count.
            (0, 1usize << 48),
            // The address rounds down to 0, where Windows would choose the place.
            (0x1234, PAGE),
        ];
        for (address, size) in cases {
            assert_eq!(
                pages.reserve(address, size, false, PAGE_READWRITE),
                Err(Failed::Refused),
                "address {address:#x}, size {size:#x}"
            );
        }
        assert_eq!(pages.os.calls, Vec::<Call>::new());
        assert!(pages.reservations.is_empty());
    }

    #[test]
    fn a_reservation_refuses_a_protection_that_is_not_a_mapped_one() {
        let mut pages = new_pages();
        for protect in [0, PAGE_EXECUTE_READWRITE, PAGE_READWRITE | PAGE_GUARD] {
            assert_eq!(
                pages.reserve(0, PAGE, false, protect),
                Err(Failed::Refused),
                "protect {protect:#x}"
            );
        }
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_reservation_over_a_reservation_is_refused_and_an_adjacent_one_is_not() {
        let mut pages = new_pages();
        assert_eq!(
            pages.reserve(FIRST_BASE, 4 * PAGE, false, PAGE_READWRITE),
            Ok(FIRST_BASE)
        );
        assert_eq!(
            pages.reserve(FIRST_BASE + 2 * PAGE, PAGE, false, PAGE_READWRITE),
            Err(Failed::Refused)
        );
        assert_eq!(
            pages.reserve(FIRST_BASE - PAGE, 2 * PAGE, false, PAGE_READWRITE),
            Err(Failed::Refused)
        );
        assert_eq!(
            pages.reserve(FIRST_BASE + 4 * PAGE, PAGE, false, PAGE_READWRITE),
            Ok(FIRST_BASE + 4 * PAGE)
        );
        assert_eq!(pages.os.calls.len(), 2);
    }

    #[test]
    fn a_refused_placeholder_reservation_changes_nothing() {
        let mut pages = new_pages();
        pages.os.fail = Some((Op::Reserve, 0, NOT_ENOUGH_MEMORY));
        assert_eq!(
            pages.reserve(0, PAGE, false, PAGE_READWRITE),
            Err(Failed::Refused)
        );
        assert!(pages.reservations.is_empty());
        pages.os.fail = None;
        assert_eq!(
            pages.reserve(0, PAGE, false, PAGE_READWRITE),
            Ok(FIRST_BASE)
        );
    }

    #[test]
    fn the_first_map_in_the_middle_splits_twice_and_a_second_there_splits_none() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        pages.os.calls.clear();
        assert_eq!(pages.map_row(base + 2 * PAGE, 1, Some(&[1])), Ok(()));
        assert_eq!(
            pages.os.calls,
            [
                Call::Split {
                    address: base,
                    len: 2 * PAGE
                },
                Call::Split {
                    address: base + 2 * PAGE,
                    len: PAGE
                },
                Call::Map {
                    address: base + 2 * PAGE,
                    slot: 0,
                    protect: PAGE_READWRITE
                },
            ]
        );
        pages.os.calls.clear();
        assert_eq!(pages.map_row(base + 2 * PAGE, 1, Some(&[1])), Ok(()));
        assert_eq!(
            pages.os.calls,
            [
                Call::Unmap(base + 2 * PAGE),
                Call::Map {
                    address: base + 2 * PAGE,
                    slot: 0,
                    protect: PAGE_READWRITE
                },
            ]
        );
    }

    #[test]
    fn mapping_over_a_mapping_unmaps_it_first() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        pages.os.calls.clear();
        assert_eq!(pages.map_row(base, 1, Some(&[2])), Ok(()));
        assert_eq!(
            pages.os.calls,
            [
                Call::Unmap(base),
                Call::Map {
                    address: base,
                    slot: 1,
                    protect: PAGE_READWRITE
                },
            ]
        );
        assert_eq!(
            pages.pages,
            [Page::Held { views: 0 }, Page::Held { views: 1 }]
        );
        assert_eq!(pages.reservations[&base].mapped, BTreeMap::from([(0, 2)]));
    }

    #[test]
    fn one_page_at_two_places_has_two_views_until_each_place_is_unmapped() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.map_row(base + 2 * PAGE, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.pages, [Page::Held { views: 2 }]);
        pages.os.calls.clear();
        assert_eq!(pages.decommit(base, PAGE), Ok(()));
        assert_eq!(pages.os.calls, [Call::Unmap(base)]);
        assert_eq!(pages.pages, [Page::Held { views: 1 }]);
    }

    #[test]
    fn a_scatter_can_map_one_page_at_two_addresses() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        pages.os.calls.clear();
        assert_eq!(
            pages.map_scatter(&[base, base + PAGE], Some(&[1, 1])),
            Ok(())
        );
        assert_eq!(
            pages.os.calls,
            [
                Call::Split {
                    address: base,
                    len: PAGE
                },
                Call::Map {
                    address: base,
                    slot: 0,
                    protect: PAGE_READWRITE
                },
                Call::Split {
                    address: base + PAGE,
                    len: PAGE
                },
                Call::Map {
                    address: base + PAGE,
                    slot: 0,
                    protect: PAGE_READWRITE
                },
            ]
        );
        assert_eq!(pages.pages, [Page::Held { views: 2 }]);
    }

    #[test]
    fn an_unknown_or_released_number_changes_nothing() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.free(&[1]), Ok(()));
        assert_eq!(pages.free(&[2]), Ok(()));
        let before = records(&pages);
        pages.os.calls.clear();
        // Page 1 is released, page 2 is free, and page 3 is not allocated.
        let cases: [(usize, &[u32]); 4] = [(1, &[1]), (1, &[2]), (1, &[3]), (2, &[3, 1])];
        for (count, numbers) in cases {
            assert_eq!(
                pages.map_row(base + 2 * PAGE, count, Some(numbers)),
                Err(Failed::Refused),
                "{numbers:?}"
            );
        }
        assert_eq!(
            pages.map_scatter(&[base + 2 * PAGE], Some(&[2])),
            Err(Failed::Refused)
        );
        assert_eq!(
            pages.map_scatter(&[base + 2 * PAGE, base + 3 * PAGE], Some(&[1, 99])),
            Err(Failed::Refused)
        );
        assert_eq!(records(&pages), before);
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn an_address_outside_or_misaligned_or_a_row_past_the_end_changes_nothing() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        let before = records(&pages);
        pages.os.calls.clear();
        assert_eq!(
            pages.map_row(base - PAGE, 1, Some(&[1])),
            Err(Failed::Refused)
        );
        assert_eq!(
            pages.map_row(base + 4 * PAGE, 1, Some(&[1])),
            Err(Failed::Refused)
        );
        assert_eq!(
            pages.map_row(base + 3 * PAGE, 2, Some(&[1, 1])),
            Err(Failed::Refused)
        );
        assert_eq!(
            pages.map_row(base + 0x1000, 1, Some(&[1])),
            Err(Failed::Refused)
        );
        assert_eq!(pages.map_row(0, 1, None), Err(Failed::Refused));
        assert_eq!(pages.decommit(base - 1, 1), Err(Failed::Refused));
        assert_eq!(pages.decommit(base + 4 * PAGE, PAGE), Err(Failed::Refused));
        assert_eq!(records(&pages), before);
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_bad_scatter_entry_changes_nothing() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.free(&[2]), Ok(()));
        let before = records(&pages);
        pages.os.calls.clear();
        let cases: [(&[usize], &[u32]); 5] = [
            (&[base + PAGE, base + 2 * PAGE], &[1, 99]),
            (&[base + PAGE, base + 2 * PAGE], &[1, 2]),
            (&[base + PAGE, base + 0x1000], &[1, 1]),
            (&[base + PAGE, base - PAGE], &[1, 1]),
            (&[base + PAGE, base + 2 * PAGE], &[1]),
        ];
        for (addresses, numbers) in cases {
            assert_eq!(
                pages.map_scatter(addresses, Some(numbers)),
                Err(Failed::Refused),
                "{addresses:?} {numbers:?}"
            );
        }
        assert_eq!(records(&pages), before);
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_count_of_zero_does_nothing_and_a_count_above_the_section_is_refused() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        pages.os.calls.clear();
        assert_eq!(pages.map_row(0x1234, 0, None), Ok(()));
        assert_eq!(pages.map_row(base, 0, Some(&[])), Ok(()));
        assert_eq!(pages.map_scatter(&[], None), Ok(()));
        assert_eq!(
            pages.map_row(base, SECTION_PAGES as usize + 1, None),
            Err(Failed::Refused)
        );
        let addresses = vec![base; SECTION_PAGES as usize + 1];
        assert_eq!(pages.map_scatter(&addresses, None), Err(Failed::Refused));
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_null_list_or_a_zero_entry_unmaps() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.map_row(base, 2, Some(&[1, 2])), Ok(()));
        pages.os.calls.clear();
        assert_eq!(
            pages.map_scatter(&[base, base + PAGE], Some(&[0, 2])),
            Ok(())
        );
        assert_eq!(
            pages.os.calls,
            [
                Call::Unmap(base),
                Call::Unmap(base + PAGE),
                Call::Map {
                    address: base + PAGE,
                    slot: 1,
                    protect: PAGE_READWRITE
                },
            ]
        );
        pages.os.calls.clear();
        assert_eq!(pages.map_row(base, 2, None), Ok(()));
        assert_eq!(pages.os.calls, [Call::Unmap(base + PAGE)]);
        assert_eq!(
            pages.pages,
            [Page::Held { views: 0 }, Page::Held { views: 0 }]
        );
    }

    #[test]
    fn an_overflowing_range_changes_nothing() {
        let mut pages = new_pages();
        // A reservation of two pages that ends at the top of the address space.
        let top = usize::MAX & !(PAGE - 1);
        let base = top - 2 * PAGE;
        assert_eq!(
            pages.reserve(base, 2 * PAGE, false, PAGE_READWRITE),
            Ok(base)
        );
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        let before = records(&pages);
        pages.os.calls.clear();
        // The second page of the row would start past the top.
        assert_eq!(
            pages.map_row(base + PAGE, 2, Some(&[1, 1])),
            Err(Failed::Refused)
        );
        assert_eq!(
            pages.decommit(base + PAGE, usize::MAX),
            Err(Failed::Refused)
        );
        assert_eq!(pages.map_scatter(&[top], Some(&[1])), Err(Failed::Refused));
        assert_eq!(
            pages.map_scatter(&[usize::MAX], Some(&[1])),
            Err(Failed::Refused)
        );
        assert_eq!(records(&pages), before);
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn decommit_unmaps_only_the_pages_its_range_overlaps() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(3), Ok(vec![1, 2, 3]));
        assert_eq!(pages.map_row(base, 3, Some(&[1, 2, 3])), Ok(()));
        pages.os.calls.clear();
        // The range touches only the page at index 1.
        assert_eq!(pages.decommit(base + PAGE + 1, PAGE - 2), Ok(()));
        assert_eq!(pages.os.calls, [Call::Unmap(base + PAGE)]);
        pages.os.calls.clear();
        // Size 0 needs the base, and then unmaps every page still mapped.
        assert_eq!(pages.decommit(base + PAGE, 0), Err(Failed::Refused));
        assert_eq!(pages.os.calls, Vec::<Call>::new());
        assert_eq!(pages.decommit(base, 0), Ok(()));
        assert_eq!(
            pages.os.calls,
            [Call::Unmap(base), Call::Unmap(base + 2 * PAGE)]
        );
    }

    #[test]
    fn a_decommit_that_leaves_the_reservation_is_refused() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        let before = records(&pages);
        pages.os.calls.clear();
        assert_eq!(
            pages.decommit(base + 3 * PAGE, 2 * PAGE),
            Err(Failed::Refused)
        );
        assert_eq!(
            pages.decommit(base + PAGE, usize::MAX),
            Err(Failed::Refused)
        );
        assert_eq!(records(&pages), before);
        assert_eq!(pages.os.calls, Vec::<Call>::new());
        // A page that is not mapped there: nothing to do, and no call.
        assert_eq!(pages.decommit(base + 3 * PAGE, PAGE), Ok(()));
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_released_page_whose_last_view_goes_is_free_and_handed_out_again() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.free(&[1]), Ok(()));
        pages.os.calls.clear();
        assert_eq!(pages.decommit(base, 0), Ok(()));
        assert_eq!(pages.pages, [Page::Free]);
        assert_eq!(pages.free, [1]);
        pages.os.calls.clear();
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.os.calls, [Call::Zero(0)]);
    }

    #[test]
    fn a_held_page_whose_last_view_goes_stays_held() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.decommit(base, 0), Ok(()));
        assert_eq!(pages.pages, [Page::Held { views: 0 }]);
        assert_eq!(pages.free, Vec::<u32>::new());
    }

    #[test]
    fn release_unmaps_its_pages_and_frees_the_released_ones() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.map_row(base + PAGE, 1, Some(&[2])), Ok(()));
        assert_eq!(pages.free(&[1]), Ok(()));
        pages.os.calls.clear();
        assert_eq!(pages.release(base, 0), Ok(()));
        assert_eq!(
            pages.os.calls,
            [
                Call::Unmap(base),
                Call::Unmap(base + PAGE),
                Call::Merge {
                    base,
                    len: 4 * PAGE
                },
                Call::Release(base),
            ]
        );
        assert_eq!(pages.pages, [Page::Free, Page::Held { views: 0 }]);
        assert_eq!(pages.free, [1]);
        assert!(!pages.reservations.contains_key(&base));
    }

    #[test]
    fn release_merges_placeholders_only_when_the_reservation_was_split() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        pages.os.calls.clear();
        assert_eq!(pages.release(base, 0), Ok(()));
        assert_eq!(pages.os.calls, [Call::Release(base)]);
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.map_row(base + 2 * PAGE, 1, Some(&[1])), Ok(()));
        pages.os.calls.clear();
        assert_eq!(pages.release(base, 0), Ok(()));
        assert_eq!(
            pages.os.calls,
            [
                Call::Unmap(base + 2 * PAGE),
                Call::Merge {
                    base,
                    len: 4 * PAGE
                },
                Call::Release(base),
            ]
        );
    }

    #[test]
    fn release_refuses_an_address_that_is_not_the_base_or_a_size_that_is_not_zero() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        let before = records(&pages);
        pages.os.calls.clear();
        assert_eq!(pages.release(base + PAGE, 0), Err(Failed::Refused));
        assert_eq!(pages.release(base, PAGE), Err(Failed::Refused));
        assert_eq!(pages.release(base, 4 * PAGE), Err(Failed::Refused));
        assert_eq!(pages.release(base - PAGE, 0), Err(Failed::Refused));
        assert_eq!(records(&pages), before);
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_refused_unmapping_during_release_leaves_the_mapping_recorded() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.map_row(base + PAGE, 1, Some(&[2])), Ok(()));
        pages.os.fail = Some((Op::Unmap, 1, ACCESS_DENIED));
        assert_eq!(
            pages.release(base, 0),
            Err(Failed::Windows("UnmapViewOfFile2", ACCESS_DENIED))
        );
        // The first unmapping happened, the second was refused and is still recorded.
        assert_eq!(
            pages.pages,
            [Page::Held { views: 0 }, Page::Held { views: 1 }]
        );
        assert_eq!(pages.reservations[&base].mapped, BTreeMap::from([(1, 2)]));
        assert!(pages.reservations.contains_key(&base));
    }

    #[test]
    fn a_refused_release_keeps_the_reservation() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        pages.os.fail = Some((Op::Release, 0, ACCESS_DENIED));
        assert_eq!(
            pages.release(base, 0),
            Err(Failed::Windows("VirtualFree", ACCESS_DENIED))
        );
        assert!(pages.reservations[&base].mapped.is_empty());
        assert!(pages.reservations.contains_key(&base));
    }

    #[test]
    fn a_release_refused_after_the_merge_leaves_one_placeholder_on_record() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        // Mapping the third page splits the reservation into placeholders that start at pages 0, 2 and 3.
        assert_eq!(pages.map_row(base + 2 * PAGE, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.reservations[&base].starts, BTreeSet::from([0, 2, 3]));
        pages.os.fail = Some((Op::Release, 0, ACCESS_DENIED));
        assert_eq!(
            pages.release(base, 0),
            Err(Failed::Windows("VirtualFree", ACCESS_DENIED))
        );
        // The merge worked, so Windows holds one placeholder, and the record holds one too. The reservation is kept.
        assert_eq!(pages.reservations[&base].starts, BTreeSet::from([0]));
        assert!(pages.reservations[&base].mapped.is_empty());
        assert!(pages.reservations.contains_key(&base));
    }

    #[test]
    fn a_refused_merge_changes_no_placeholder_record_and_keeps_the_reservation() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        // Mapping the third page splits the reservation into placeholders that start at pages 0, 2 and 3.
        assert_eq!(pages.map_row(base + 2 * PAGE, 1, Some(&[1])), Ok(()));
        pages.os.fail = Some((Op::Merge, 0, ACCESS_DENIED));
        assert_eq!(
            pages.release(base, 0),
            Err(Failed::Windows("VirtualFree", ACCESS_DENIED))
        );
        // The merge was refused, so the placeholders are still split and the reservation is kept. The view that was
        // unmapped before the merge stays unmapped.
        assert_eq!(pages.reservations[&base].starts, BTreeSet::from([0, 2, 3]));
        assert!(pages.reservations[&base].mapped.is_empty());
        assert!(pages.reservations.contains_key(&base));
    }

    #[test]
    fn a_refused_map_keeps_the_pages_that_were_mapped_before_it() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        pages.os.fail = Some((Op::Map, 1, ACCESS_DENIED));
        assert_eq!(
            pages.map_row(base, 2, Some(&[1, 2])),
            Err(Failed::Windows("MapViewOfFile3", ACCESS_DENIED))
        );
        assert_eq!(
            pages.pages,
            [Page::Held { views: 1 }, Page::Held { views: 0 }]
        );
        assert_eq!(pages.reservations[&base].mapped, BTreeMap::from([(0, 1)]));
        // The splits that Windows made are recorded, the map that it refused is not.
        assert_eq!(pages.reservations[&base].starts, BTreeSet::from([0, 1, 2]));
    }

    #[test]
    fn a_refused_split_is_named_virtual_free_and_records_only_the_splits_made() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        pages.os.fail = Some((Op::Split, 1, ACCESS_DENIED));
        assert_eq!(
            pages.map_row(base + 2 * PAGE, 1, Some(&[1])),
            Err(Failed::Windows("VirtualFree", ACCESS_DENIED))
        );
        assert_eq!(pages.reservations[&base].starts, BTreeSet::from([0, 2]));
        assert!(pages.reservations[&base].mapped.is_empty());
        assert_eq!(pages.pages, [Page::Held { views: 0 }]);
    }

    #[test]
    fn a_refused_unmapping_while_mapping_over_keeps_the_old_mapping() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        pages.os.fail = Some((Op::Unmap, 0, ACCESS_DENIED));
        assert_eq!(
            pages.map_row(base, 1, Some(&[2])),
            Err(Failed::Windows("UnmapViewOfFile2", ACCESS_DENIED))
        );
        assert_eq!(
            pages.pages,
            [Page::Held { views: 1 }, Page::Held { views: 0 }]
        );
        assert_eq!(pages.reservations[&base].mapped, BTreeMap::from([(0, 1)]));
    }

    #[test]
    fn owns_and_overlaps_mappable_cover_the_reservation_and_no_more() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert!(pages.owns(base));
        assert!(pages.owns(base + 4 * PAGE - 1));
        assert!(!pages.owns(base + 4 * PAGE));
        assert!(!pages.owns(base - 1));
        assert!(pages.overlaps_mappable(base - PAGE, PAGE + 1));
        assert!(!pages.overlaps_mappable(base - PAGE, PAGE));
        assert!(!pages.overlaps_mappable(base + 4 * PAGE, PAGE));
        assert!(!pages.overlaps_mappable(base, 0));
        assert!(pages.overlaps_mappable(base, usize::MAX));
    }

    #[test]
    fn a_freed_page_is_reused_when_the_section_is_full() {
        let mut pages = new_pages();
        let numbers = pages
            .allocate(SECTION_PAGES as usize)
            .expect("the whole section");
        assert_eq!(pages.free(&[numbers[5]]), Ok(()));
        pages.os.calls.clear();
        assert_eq!(pages.allocate(1), Ok(vec![numbers[5]]));
        assert_eq!(pages.os.calls, [Call::Zero(5)], "no page is committed");
        assert_eq!(pages.allocate(1), Err(Failed::Refused));
    }

    #[test]
    fn freeing_no_pages_succeeds_and_changes_nothing() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        let before = records(&pages);
        pages.os.calls.clear();
        assert_eq!(pages.free(&[]), Ok(()));
        assert_eq!(records(&pages), before);
        assert_eq!(pages.os.calls, Vec::<Call>::new());
    }

    #[test]
    fn a_released_page_with_two_views_is_listed_once_after_both_are_gone() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.map_row(base, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.map_row(base + 2 * PAGE, 1, Some(&[1])), Ok(()));
        assert_eq!(pages.free(&[1]), Ok(()));
        assert_eq!(pages.pages, [Page::Released { views: 2 }]);
        assert_eq!(pages.decommit(base, PAGE), Ok(()));
        assert_eq!(pages.pages, [Page::Released { views: 1 }]);
        assert_eq!(pages.free, Vec::<u32>::new(), "one view is still there");
        assert_eq!(pages.decommit(base + 2 * PAGE, PAGE), Ok(()));
        assert_eq!(pages.pages, [Page::Free]);
        assert_eq!(pages.free, [1], "listed once");
    }

    #[test]
    fn a_scatter_with_one_address_twice_keeps_the_last_entry() {
        let mut pages = new_pages();
        let base = reserve_pages(&mut pages, 4);
        assert_eq!(pages.allocate(2), Ok(vec![1, 2]));
        pages.os.calls.clear();
        assert_eq!(pages.map_scatter(&[base, base], Some(&[1, 2])), Ok(()));
        assert_eq!(pages.reservations[&base].mapped, BTreeMap::from([(0, 2)]));
        assert_eq!(
            pages.pages,
            [Page::Held { views: 0 }, Page::Held { views: 1 }]
        );
        assert_eq!(
            pages.os.calls.last(),
            Some(&Call::Map {
                address: base,
                slot: 1,
                protect: PAGE_READWRITE
            })
        );
    }

    #[test]
    fn a_reservation_at_a_given_address_that_windows_refuses_changes_nothing() {
        let mut pages = new_pages();
        pages.os.fail = Some((Op::Reserve, 0, NOT_ENOUGH_MEMORY));
        assert_eq!(
            pages.reserve(FIRST_BASE, 2 * PAGE, false, PAGE_READWRITE),
            Err(Failed::Refused)
        );
        assert!(pages.reservations.is_empty());
        assert_eq!(
            pages.os.calls,
            [Call::Reserve {
                address: FIRST_BASE,
                len: 2 * PAGE,
                top_down: false
            }]
        );
        pages.os.fail = None;
        assert_eq!(
            pages.reserve(FIRST_BASE, 2 * PAGE, false, PAGE_READWRITE),
            Ok(FIRST_BASE)
        );
    }
}
