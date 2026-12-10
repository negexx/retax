//! The objects the program gets. Each is a heap block that begins with a pointer to a method table of the console's
//! shape, followed by a reference count and the PC interface the object stands for.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicU32, Ordering, fence};
use std::sync::{Mutex, MutexGuard, PoisonError};

use windows::core::{GUID, Interface};

use crate::kind::{self, Kind};
use crate::stop::stop;

/// How many methods a table holds. The console's tables are longer than the PC's.
const METHODS: usize = 512;

/// The address of one method. Each is called with its own signature, not this one.
pub(crate) type Method = *const ();

/// The method table of one kind of object.
#[repr(transparent)]
pub(crate) struct Table([Method; METHODS]);

// SAFETY: a table is never written, and its entries are addresses of functions, which any thread may call.
unsafe impl Sync for Table {}

/// Builds the list `stop_at::<0>` to `stop_at::<511>`. A loop cannot vary a const generic, so each recursion repeats
/// the positions it has, moved up by the next step, which doubles the list.
macro_rules! stops {
    ([$($position:expr),*]) => {
        [$(stop_at::<{ $position }> as *const ()),*]
    };
    ([$($position:expr),*] $step:literal $($rest:literal)*) => {
        stops!([$($position,)* $($position + $step),*] $($rest)*)
    };
}

/// For every position, the method that stops the run and names that position.
const STOPS: [Method; METHODS] = stops!([0] 1 2 4 8 16 32 64 128 256);

/// A table with the `implemented` methods at their positions, and a stop at every other position.
#[allow(
    clippy::indexing_slicing,
    reason = "`get_mut` is not usable in a const fn, and an index out of range fails the build"
)]
pub(crate) const fn table(implemented: &[(usize, Method)]) -> Table {
    let mut methods = STOPS;
    let mut rest = implemented;
    while let [(position, method), tail @ ..] = rest {
        // A position outside the table fails the build, because tables are built in `static`s.
        methods[*position] = *method;
        rest = tail;
    }
    Table(methods)
}

/// The start of every object.
#[repr(C)]
pub(crate) struct Header {
    table: *const Table,
    refs: AtomicU32,
    /// Frees the block as the type it was made with.
    free: unsafe fn(*mut Header),
}

/// A heap block the program holds a pointer to.
#[repr(C)]
pub(crate) struct Wrapped<T> {
    header: Header,
    /// Dropping the block releases the PC object.
    pub(crate) pc: T,
}

/// The addresses of the live objects. `wrap` adds an object, and `free_wrapped` removes it before the block is
/// freed, so an address in the set is always the start of a live object. `stop_at` reads a pointer only when it is in
/// the set.
static LIVE: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

/// The set of the live objects, locked. A poisoned lock is used as it is: nothing panics while the lock is held, so the
/// set is never left half changed.
fn live() -> MutexGuard<'static, BTreeSet<usize>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Makes an object of `kind` that owns `pc`, with one reference, and gives the pointer the program gets.
pub(crate) fn wrap<T>(kind: Kind, pc: T) -> *mut c_void {
    let block = Box::new(Wrapped {
        header: Header {
            table: kind::table_of(kind),
            refs: AtomicU32::new(1),
            free: free_wrapped::<T>,
        },
        pc,
    });
    let object = Box::into_raw(block);
    live().insert(object.addr());
    object.cast()
}

/// # Safety
///
/// `header` must come from `wrap::<T>`, and nothing may use the object afterwards.
unsafe fn free_wrapped<T>(header: *mut Header) {
    // The address leaves the set before the block is freed, so the set never holds a freed block.
    live().remove(&header.addr());
    // SAFETY: `wrap::<T>` made this pointer from a `Box<Wrapped<T>>`, whose first field is the header.
    drop(unsafe { Box::from_raw(header.cast::<Wrapped<T>>()) });
}

/// What a stop says when `method` is passed an object that is not one retax made as a `what`.
pub(crate) fn not_made_message(method: &str, what: &str) -> String {
    format!("{method} was passed an object that retax did not make as a {what}")
}

/// The PC interface behind `object`, which the program passed to `method`; `None` for null. It stops unless retax made
/// `object` as a `kind`.
///
/// # Safety
///
/// `object` must be null or point to a readable pointer, and an object that begins with the table of `kind` must be one
/// that `wrap` made, alive for `'a`. `T` must be the type retax wraps for `kind`.
pub(crate) unsafe fn pc_of<'a, T>(object: *mut c_void, kind: Kind, method: &str) -> Option<&'a T> {
    if object.is_null() {
        return None;
    }
    // SAFETY: `object` is not null, so it points to a readable pointer. The read does not assume alignment.
    let table = unsafe { object.cast::<*const Table>().read_unaligned() };
    if !ptr::eq(table, kind::table_of(kind)) {
        stop(&not_made_message(method, kind.name()));
    }
    // SAFETY: the table is `kind`'s, so `wrap` made this block as a `Wrapped<T>`, and it is alive for `'a`. Only its
    // reference count is ever written, and that is atomic.
    let block = unsafe { &*object.cast::<Wrapped<T>>() };
    Some(&block.pc)
}

/// As `pc_of`, for the object a method is called on, which cannot be null.
///
/// # Safety
///
/// As `pc_of`.
pub(crate) unsafe fn this_of<'a, T>(this: *mut c_void, kind: Kind, method: &str) -> &'a T {
    // SAFETY: the caller keeps the contract of `pc_of`.
    match unsafe { pc_of(this, kind, method) } {
        Some(pc) => pc,
        None => stop(&not_made_message(method, kind.name())),
    }
}

/// As `pc_of`, giving the pointer the PC takes in the place of `object`: null for null.
///
/// # Safety
///
/// As `pc_of`.
pub(crate) unsafe fn pc_pointer<T: Interface>(
    object: *mut c_void,
    kind: Kind,
    method: &str,
) -> *mut c_void {
    // SAFETY: the caller keeps the contract of `pc_of`.
    let pc = unsafe { pc_of::<T>(object, kind, method) };
    pc.map_or(null_mut(), Interface::as_raw)
}

/// The most elements that `copied` copies. A program that passes more is stopped before anything is allocated.
const COPY_LIMIT: u32 = 65536;

/// A copy of the `count` elements at `first`, so that the program's array stays as it is. A `count` of zero gives an
/// empty copy. A null `first` with elements, or a `count` above `COPY_LIMIT`, stops the run and names `method`.
///
/// # Safety
///
/// `first` must be null or valid for reading `count` elements, and a `T` must own nothing, as the copy shares it with
/// the program.
pub(crate) unsafe fn copied<T>(first: *const T, count: u32, method: &str) -> Vec<T> {
    if count == 0 {
        return Vec::new();
    }
    if first.is_null() {
        stop(&format!(
            "{method} was passed a null array with a count of {count}"
        ));
    }
    if count > COPY_LIMIT {
        stop(&format!(
            "{method} was passed a count of {count}, above the limit of {COPY_LIMIT}"
        ));
    }
    (0..count as usize)
        // SAFETY: `index` is under `count`, so the element is readable. The read does not assume alignment.
        .map(|index| unsafe { first.wrapping_add(index).read_unaligned() })
        .collect()
}

/// Stops unless `riid` names one of the `accepted` interfaces, which are those of the object `method` is about to
/// return.
///
/// # Safety
///
/// `riid` must be null or point to a readable `GUID`.
pub(crate) unsafe fn check_interface(riid: *const GUID, accepted: &[GUID], method: &str) {
    let asked = if riid.is_null() {
        None
    } else {
        // SAFETY: `riid` is not null, so it points to a `GUID`. The read does not assume alignment.
        Some(unsafe { riid.read_unaligned() })
    };
    if asked.is_some_and(|asked| accepted.contains(&asked)) {
        return;
    }
    let asked = asked.map_or_else(|| "(null)".to_owned(), |asked| format!("{asked:?}"));
    stop(&format!(
        "{method} was asked for interface {asked}, which retax does not make"
    ));
}

/// Position 1 of every kind: takes a reference and gives the new count.
///
/// Source: assumed from PC `IUnknown::AddRef`, position 1.
///
/// # Safety
///
/// `this` must be a live object that `wrap` made.
pub(crate) unsafe extern "system" fn add_ref(this: *mut Header) -> u32 {
    // SAFETY: the caller gives a live object. Only the counter is borrowed, and it is atomic.
    let refs = unsafe { &(*this).refs };
    // Relaxed is enough: the caller already holds a reference, so nothing can free the block meanwhile. The count
    // stops at `u32::MAX` instead of wrapping, so a wrapped count cannot free the block while references remain.
    match refs.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
        count.checked_add(1)
    }) {
        Ok(before) => before.wrapping_add(1),
        Err(saturated) => saturated,
    }
}

/// Position 2 of every kind: gives a reference back, frees the object with the last one and gives the new count.
///
/// Source: observed: the PC position.
///
/// # Safety
///
/// `this` must be a live object that `wrap` made, and the caller gives up one reference it holds.
pub(crate) unsafe extern "system" fn release(this: *mut Header) -> u32 {
    // SAFETY: the caller gives a live object. Only the counter is borrowed, and it is atomic.
    let refs = unsafe { &(*this).refs };
    // Release, so that what this thread did with the object is visible to the thread that frees it. A count at
    // `u32::MAX` is not taken down, so an object whose count saturated is never freed.
    match refs.try_update(Ordering::Release, Ordering::Relaxed, |count| {
        (count != u32::MAX).then_some(count.wrapping_sub(1))
    }) {
        Ok(before) => {
            if before == 1 {
                // Acquire, to see what every other thread did before giving its reference back.
                fence(Ordering::Acquire);
                // SAFETY: this was the last reference, so no other thread uses the block, and it is still allocated.
                let free = unsafe { (*this).free };
                // SAFETY: `free` is the function `wrap` stored for this block's type, and nothing uses `this` afterwards.
                unsafe { free(this) };
            }
            before.wrapping_sub(1)
        }
        // The count was at `u32::MAX`, so nothing was given back and nothing is freed.
        Err(saturated) => saturated,
    }
}

/// The kind of `object` if it is a live object that `wrap` made, and `None` otherwise. Any pointer may be given: one
/// that is not a live object is not read.
fn live_kind(object: *const Header) -> Option<Kind> {
    let set = live();
    if !set.contains(&object.addr()) {
        return None;
    }
    // SAFETY: `object` is in the set, so `wrap` made its block and `free_wrapped` has not removed it. This thread holds
    // the lock while it reads the table. `free_wrapped` removes the address under the lock before it frees the block,
    // so the block is still allocated during the read.
    let table = unsafe { (*object).table };
    kind::of_table(table)
}

/// The method at every position retax does not implement. It takes the first two arguments that the program passes: the
/// object it was called on, or, for a method that returns a structure, the place for the result and then the object. A
/// pointer is read only when it is a live object retax made, so the place for a result is not read. The x64 calling
/// convention lets a callee ignore the arguments it does not use, so the rest of the real method's arguments are left
/// unread.
///
/// # Safety
///
/// The arguments may be any pointer values. Only a live object that retax made is read.
unsafe extern "system" fn stop_at<const N: usize>(
    first: *const Header,
    second: *const Header,
) -> ! {
    for object in [first, second] {
        if let Some(kind) = live_kind(object) {
            stop(&kind::stop_message(kind, N));
        }
    }
    stop(&format!(
        "method {N} was called on an object retax did not make"
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::child::in_child;

    #[test]
    fn a_freed_object_leaves_the_live_set() {
        if in_child("object::tests::a_freed_object_leaves_the_live_set") {
            return;
        }
        let object = wrap(Kind::Fence, ()).cast::<Header>();
        let address = object.addr();
        assert!(live().contains(&address));
        // SAFETY: the test holds the only reference, and does not use `object` after giving it back.
        assert_eq!(unsafe { release(object) }, 0);
        assert!(!live().contains(&address));
    }

    /// Sets the count of `object`, which the test holds alone.
    fn set_count(object: *mut Header, count: u32) {
        // SAFETY: the test holds the only reference, so nothing else reads or writes the count while this runs.
        unsafe { &*object }.refs.store(count, Ordering::Relaxed);
    }

    #[test]
    fn a_reference_taken_at_the_largest_count_leaves_it_there() {
        if in_child("object::tests::a_reference_taken_at_the_largest_count_leaves_it_there") {
            return;
        }
        let object = wrap(Kind::Fence, ()).cast::<Header>();
        set_count(object, u32::MAX);
        // SAFETY: the test holds a reference, so `object` is live.
        assert_eq!(unsafe { add_ref(object) }, u32::MAX);
        // SAFETY: the test holds a reference, so `object` is live.
        assert_eq!(unsafe { &*object }.refs.load(Ordering::Relaxed), u32::MAX);
    }

    #[test]
    fn a_release_at_the_largest_count_keeps_it_and_never_frees() {
        if in_child("object::tests::a_release_at_the_largest_count_keeps_it_and_never_frees") {
            return;
        }
        let object = wrap(Kind::Fence, ()).cast::<Header>();
        let address = object.addr();
        set_count(object, u32::MAX);
        // SAFETY: the test holds a reference, so `object` is live; at the largest count the release does not free it.
        assert_eq!(unsafe { release(object) }, u32::MAX);
        assert!(live().contains(&address));
    }
}
