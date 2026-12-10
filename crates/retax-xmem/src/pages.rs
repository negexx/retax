#![forbid(unsafe_code)]
//! The records of physical pages, and of the mappable reservations that pages are mapped into. A page has a number
//! from 1: number `n` is slot `n - 1` of the one section, and `Pages` keeps its record at index `n - 1`. This module
//! makes no Windows calls. They go through the `Os` trait, which the tests replace with a fake that records them.

use std::collections::{BTreeMap, BTreeSet};

use crate::{SECTION_PAGES, Stop};

/// The Windows calls that the records make. Each gives the Windows error code when it fails. The Windows
/// implementation makes them on the section and its placeholders.
#[allow(dead_code, reason = "used from step 15")]
pub(crate) trait Os {
    /// Commits `count` pages of the section from slot `first_slot`, through the section's one view.
    fn commit(&mut self, first_slot: u32, count: u32) -> Result<(), u32>;
    /// Zeroes the page in slot `slot`.
    fn zero(&mut self, slot: u32) -> Result<(), u32>;
    /// Reserves `len` bytes of placeholders at `address`, or anywhere if `address` is 0. Gives the base.
    fn reserve_placeholder(
        &mut self,
        address: usize,
        len: usize,
        top_down: bool,
    ) -> Result<usize, u32>;
    /// Splits the placeholder that starts at `address`, so that its first `len` bytes are a placeholder of their own.
    fn split(&mut self, address: usize, len: usize) -> Result<(), u32>;
    /// Maps the page in slot `slot` at the placeholder `address`, with the protection `protect`.
    fn map(&mut self, address: usize, slot: u32, protect: u32) -> Result<(), u32>;
    /// Unmaps the page at `address`, which becomes a placeholder again.
    fn unmap(&mut self, address: usize) -> Result<(), u32>;
    /// Releases the reservation of `len` bytes at `base`. When `coalesce` is set, its placeholders are merged first.
    fn release_placeholders(&mut self, base: usize, len: usize, coalesce: bool) -> Result<(), u32>;
}

/// Why a page call failed.
#[allow(dead_code, reason = "used from step 15")]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Failed {
    /// The request is refused, or Windows failed before anything changed. Nothing has changed, and the call reports
    /// failure.
    Refused,
    /// A value that is not understood. The command ends the program with its message.
    Stop(Stop),
    /// Windows refused half-way through a change. The command ends the program, naming the call and its error code.
    Windows(&'static str, u32),
}

/// The record of one page, by its slot.
#[allow(dead_code, reason = "used from step 15")]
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
#[allow(dead_code, reason = "used from step 15")]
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
#[allow(dead_code, reason = "used from step 15")]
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

#[allow(dead_code, reason = "used from step 15")]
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
    /// the rest are new pages, which are committed. Either all `count` pages are given or none, and a refused call
    /// changes nothing. A count of 0 gives no numbers and makes no call.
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
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows error 8, `ERROR_NOT_ENOUGH_MEMORY`.
    const NOT_ENOUGH_MEMORY: u32 = 8;
    /// Windows error 5, `ERROR_ACCESS_DENIED`.
    const ACCESS_DENIED: u32 = 5;

    /// The calls that the tests check. The fake does not implement the other `Os` methods until step 13 calls them.
    #[derive(Debug, PartialEq, Eq)]
    enum Call {
        Commit { first_slot: u32, count: u32 },
        Zero(u32),
    }

    /// A fake `Os` that records its commits and zeroings. Setting `refuse_commit` or `refuse_zero` makes that call
    /// fail with the given Windows error.
    #[derive(Default)]
    struct Fake {
        calls: Vec<Call>,
        refuse_commit: Option<u32>,
        refuse_zero: Option<u32>,
    }

    impl Os for Fake {
        fn commit(&mut self, first_slot: u32, count: u32) -> Result<(), u32> {
            self.calls.push(Call::Commit { first_slot, count });
            self.refuse_commit.map_or(Ok(()), Err)
        }

        fn zero(&mut self, slot: u32) -> Result<(), u32> {
            self.calls.push(Call::Zero(slot));
            self.refuse_zero.map_or(Ok(()), Err)
        }

        fn reserve_placeholder(
            &mut self,
            _address: usize,
            _len: usize,
            _top_down: bool,
        ) -> Result<usize, u32> {
            unimplemented!("step 13 makes reservations")
        }

        fn split(&mut self, _address: usize, _len: usize) -> Result<(), u32> {
            unimplemented!("step 13 splits placeholders")
        }

        fn map(&mut self, _address: usize, _slot: u32, _protect: u32) -> Result<(), u32> {
            unimplemented!("step 13 maps pages")
        }

        fn unmap(&mut self, _address: usize) -> Result<(), u32> {
            unimplemented!("step 13 unmaps pages")
        }

        fn release_placeholders(
            &mut self,
            _base: usize,
            _len: usize,
            _coalesce: bool,
        ) -> Result<(), u32> {
            unimplemented!("step 13 releases reservations")
        }
    }

    fn new_pages() -> Pages<Fake> {
        Pages::new(Fake::default())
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
    #[allow(
        clippy::arithmetic_side_effects,
        reason = "the cap test counts pages up to the size of the section"
    )]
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
        pages.os.refuse_commit = Some(NOT_ENOUGH_MEMORY);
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
        pages.os.refuse_commit = None;
        assert_eq!(pages.allocate(2), Ok(vec![2, 3]));
    }

    #[test]
    fn a_failed_zeroing_changes_nothing() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        assert_eq!(pages.free(&[1]), Ok(()));
        pages.os.refuse_zero = Some(ACCESS_DENIED);
        assert_eq!(pages.allocate(1), Err(Failed::Refused));
        assert_eq!(pages.free, [1]);
        assert_eq!(pages.pages[0], Page::Free);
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
    fn a_released_page_is_not_handed_out() {
        let mut pages = new_pages();
        assert_eq!(pages.allocate(1), Ok(vec![1]));
        // Step 13 maps pages. Until then, the test sets the record of a mapped page directly.
        pages.pages[0] = Page::Held { views: 1 };
        assert_eq!(pages.free(&[1]), Ok(()));
        assert_eq!(pages.pages[0], Page::Released { views: 1 });
        assert_eq!(pages.free, Vec::<u32>::new());
        assert_eq!(pages.allocate(1), Ok(vec![2]));
        assert_eq!(pages.free(&[1]), Err(Failed::Refused));
    }
}
