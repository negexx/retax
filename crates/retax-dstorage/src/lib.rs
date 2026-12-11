//! The console `DirectStorage` library `XCRDAPI.dll`, for Windows x64. `DStorageGetFactory` gives the program one factory
//! that retax makes: a pointer to a method table of the console's shape. The factory counts references, opens files,
//! takes the staging buffer size, and stops the run at every other method, naming its position. `OpenFile` gives a file
//! object, which holds its file open for reading. A path means what it means in the program's own file calls
//! (`retax-files`). A file object has a method table of its own: it counts references, closes its file with the last
//! one, and stops the run at every other method.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

use std::ffi::c_void;
use std::io::{self, Write};
use std::process;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

/// The name of the console library.
pub const LIBRARY: &str = "XCRDAPI.dll";

const S_OK: i32 = 0;
const E_POINTER: i32 = 0x8000_4003_u32.cast_signed();

/// How many methods the table holds. It is longer than the console's factory, so that a call past the factory's last
/// method still stops by name.
const METHODS: usize = 64;

/// The method table of an object. Each entry is called with its own signature.
#[repr(transparent)]
struct Table([*const (); METHODS]);

// SAFETY: a table is never written, and its entries are addresses of functions, which any thread may call.
unsafe impl Sync for Table {}

/// An object retax makes, as a stop names it.
trait Interface {
    /// The name a stop gives the object's interface.
    const NAME: &'static str;
}

impl Interface for Factory {
    const NAME: &'static str = "IDStorageFactory";
}

/// Builds the list `stop_at::<T, 0>` to `stop_at::<T, 63>`, where `T` is the type given first. A loop cannot vary a
/// const generic, so each recursion repeats the positions it has, moved up by the next step, which doubles the list.
macro_rules! stops {
    ($object:ty; [$($position:expr),*]) => {
        [$(stop_at::<$object, { $position }> as *const ()),*]
    };
    ($object:ty; [$($position:expr),*] $step:literal $($rest:literal)*) => {
        stops!($object; [$($position,)* $($position + $step),*] $($rest)*)
    };
}

mod file;

/// For every position, the method that stops the run and names the factory and that position.
const STOPS: [*const (); METHODS] = stops!(Factory; [0] 1 2 4 8 16 32);

static TABLE: Table = {
    let mut methods = STOPS;
    // Source: assumed from PC `IUnknown`, positions 1 and 2.
    methods[1] = add_ref as *const ();
    methods[2] = release as *const ();
    // Source: assumed from the PC `IDStorageFactory`, which has `OpenFile` here.
    methods[4] = file::open_file as *const ();
    // Source: assumed from the PC `IDStorageFactory`, moved up by one for the console's `SetCPUAffinity`.
    methods[8] = set_staging_buffer_size as *const ();
    Table(methods)
};

/// The object the program holds a pointer to.
#[repr(C)]
struct Factory {
    table: &'static Table,
}

/// The one factory. It is never freed.
static FACTORY: Factory = Factory { table: &TABLE };

/// The references the program holds to the factory.
static REFS: AtomicU32 = AtomicU32::new(0);

/// `DStorageGetFactory`: writes the factory to `factory` and adds a reference. A null `factory` gets `E_POINTER`. The
/// interface id is not read.
///
/// # Safety
///
/// `factory` must be null or valid for writing a pointer.
pub unsafe extern "system" fn dstorage_get_factory(
    _riid: *const c_void,
    factory: *mut *mut c_void,
) -> i32 {
    if factory.is_null() {
        return E_POINTER;
    }
    counted_up(&REFS);
    // No method writes through this pointer.
    let object = ptr::from_ref(&FACTORY).cast_mut().cast::<c_void>();
    // SAFETY: `factory` is not null, so the caller says that it can be written. The write does not assume alignment.
    unsafe { factory.write_unaligned(object) };
    S_OK
}

/// Position 1, `AddRef`: takes a reference and gives the new count.
///
/// # Safety
///
/// Any `this` may be given: it is not read.
unsafe extern "system" fn add_ref(_this: *const Factory) -> u32 {
    counted_up(&REFS)
}

/// Position 2, `Release`: gives a reference back and gives the new count.
///
/// # Safety
///
/// Any `this` may be given: it is not read.
unsafe extern "system" fn release(_this: *const Factory) -> u32 {
    counted_down(&REFS)
}

/// Position 8, `SetStagingBufferSize`: takes the size and succeeds. Nothing reads a size yet, so it is not kept.
///
/// # Safety
///
/// Any `this` may be given: it is not read.
unsafe extern "system" fn set_staging_buffer_size(_this: *const Factory, _size: u32) -> i32 {
    S_OK
}

/// The method at every position retax does not answer. The x64 calling convention lets a callee ignore the arguments it
/// does not use, so the arguments of the real method are left unread.
///
/// # Safety
///
/// Any `this` may be given: it is not read.
unsafe extern "system" fn stop_at<T: Interface, const N: usize>(_this: *const T) -> ! {
    stop(&stop_message(T::NAME, N))
}

/// Adds a reference to `refs` and gives the new count. The count stops at `u32::MAX` instead of wrapping.
fn counted_up(refs: &AtomicU32) -> u32 {
    // Relaxed is enough for an increment: the caller already holds a reference, so nothing can free the object
    // meanwhile. `counted_down` is only for the factory, which is never freed.
    match refs.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
        count.checked_add(1)
    }) {
        Ok(before) => before.saturating_add(1),
        Err(saturated) => saturated,
    }
}

/// Takes a reference from `refs` and gives the new count. A count of 0 stays 0.
fn counted_down(refs: &AtomicU32) -> u32 {
    match refs.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
        count.checked_sub(1)
    }) {
        Ok(before) => before.saturating_sub(1),
        Err(zero) => zero,
    }
}

/// What a stop says for the method of `interface` at `position`.
fn stop_message(interface: &str, position: usize) -> String {
    format!("{LIBRARY} {interface} method {position} is not answered")
}

static HOOK: OnceLock<fn(&str) -> !> = OnceLock::new();

/// Sets what a stop calls with its message, instead of printing it and aborting. The first call wins.
///
/// The hook is called on the program's threads. A panic in it aborts the process, as it cannot unwind into the program.
pub fn set_stop_hook(hook: fn(&str) -> !) {
    // A later call is ignored, as documented.
    let _ = HOOK.set(hook);
}

/// Ends the run with `message`. It never returns to the program.
fn stop(message: &str) -> ! {
    if let Some(hook) = HOOK.get() {
        hook(message)
    }
    // Not `eprintln!`, which panics when stderr cannot be written.
    let _ = writeln!(io::stderr(), "error: {message}");
    process::abort()
}

#[cfg(test)]
mod tests {
    use std::ptr::{null, null_mut};

    use super::*;

    /// The factory, as a program gets it.
    fn factory() -> *mut c_void {
        let mut object = null_mut();
        // SAFETY: `object` is a local, so its address is valid for writing a pointer.
        let result = unsafe { dstorage_get_factory(null(), &raw mut object) };
        assert_eq!(result, 0);
        object
    }

    #[test]
    fn a_null_result_pointer_gets_e_pointer() {
        // SAFETY: a null result pointer is one the function accepts.
        let result = unsafe { dstorage_get_factory(null(), null_mut()) };
        assert_eq!(result, 0x8000_4003_u32.cast_signed());
    }

    #[test]
    fn the_factory_comes_back_and_holds_a_reference() {
        assert!(!factory().is_null());
        // Other tests take references of the same factory, so only the lower bound is certain.
        assert!(REFS.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn references_count_up_and_down() {
        let refs = AtomicU32::new(0);
        assert_eq!(counted_up(&refs), 1);
        assert_eq!(counted_up(&refs), 2);
        assert_eq!(counted_down(&refs), 1);
        assert_eq!(counted_down(&refs), 0);
    }

    #[test]
    fn a_release_at_zero_stays_at_zero() {
        let refs = AtomicU32::new(0);
        assert_eq!(counted_down(&refs), 0);
        assert_eq!(refs.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_reference_at_the_largest_count_stays_there() {
        let refs = AtomicU32::new(u32::MAX);
        assert_eq!(counted_up(&refs), u32::MAX);
        assert_eq!(refs.load(Ordering::Relaxed), u32::MAX);
    }

    #[test]
    fn the_staging_buffer_size_is_taken() {
        let object = factory();
        // SAFETY: the factory begins with the pointer to its table.
        let table = unsafe { object.cast::<*const *const ()>().read() };
        // SAFETY: a table has `METHODS` entries, and 8 is below that.
        let method = unsafe { table.wrapping_add(8).read() };
        // SAFETY: position 8 is `SetStagingBufferSize`, which takes the object and a 32-bit size.
        let set_size = unsafe {
            std::mem::transmute::<*const (), unsafe extern "system" fn(*mut c_void, u32) -> i32>(
                method,
            )
        };
        // SAFETY: `object` is the factory, which is never freed.
        assert_eq!(unsafe { set_size(object, 0x0200_0000) }, 0);
    }

    #[test]
    fn add_ref_through_the_table_counts_up() {
        let object = factory();
        // SAFETY: the factory begins with the pointer to its table.
        let table = unsafe { object.cast::<*const *const ()>().read() };
        // SAFETY: a table has `METHODS` entries, and 1 is below that.
        let method = unsafe { table.wrapping_add(1).read() };
        // SAFETY: position 1 is `AddRef`, which takes the object and gives the new count.
        let add = unsafe {
            std::mem::transmute::<*const (), unsafe extern "system" fn(*mut c_void) -> u32>(method)
        };
        // SAFETY: `AddRef` does not read `this`, and `object` is the factory.
        let first = unsafe { add(object) };
        // SAFETY: `AddRef` does not read `this`, and `object` is the factory.
        let second = unsafe { add(object) };
        // The count only rises: the tests add references in parallel, and none releases one.
        assert!(second > first);
    }

    #[test]
    fn a_stop_names_the_library_and_the_position() {
        assert_eq!(
            stop_message(Factory::NAME, 3),
            "XCRDAPI.dll IDStorageFactory method 3 is not answered"
        );
    }

    /// The stops of `T`, written out position by position, so that a mistake in `stops!` cannot hide in the expected
    /// list too.
    pub(super) fn by_number<T: Interface>() -> [*const (); METHODS] {
        macro_rules! stops_by_number {
            ($($position:literal)*) => {
                [$(stop_at::<T, $position> as *const ()),*]
            };
        }
        stops_by_number!(
            0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15
            16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
            32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47
            48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63
        )
    }

    #[test]
    fn the_table_answers_positions_1_2_4_and_8_and_stops_at_every_other() {
        assert_eq!(STOPS, by_number::<Factory>());
        for (position, (&method, &stop)) in TABLE.0.iter().zip(&STOPS).enumerate() {
            let expected = match position {
                1 => add_ref as *const (),
                2 => release as *const (),
                4 => file::open_file as *const (),
                8 => set_staging_buffer_size as *const (),
                _ => stop,
            };
            assert_eq!(method, expected, "position {position}");
        }
    }
}
