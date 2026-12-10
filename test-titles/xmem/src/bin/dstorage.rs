//! The console storage factory, end to end. It asks `DStorageGetFactory` for the factory and calls the factory's methods
//! through its method table. It returns `PASS` when its four checks pass, and the number of its first failed check
//! otherwise. The variable `RETAX_TEST_XMEM_CASE` names a case, which runs in place of checks 3 and 4: `unanswered`
//! calls a method that retax does not answer, which must stop the program. Any other name returns `UNKNOWN_CASE`.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::mem::transmute;
use core::ptr::{null, null_mut, read_volatile};

#[path = "../common.rs"]
#[allow(dead_code, reason = "each program uses only part of the shared module")]
mod common;

use common::PASS;

// The console storage library, `XCRDAPI.dll`. The signature is the one in the public documentation of the function.
#[link(name = "XCRDAPI", kind = "raw-dylib")]
unsafe extern "system" {
    fn DStorageGetFactory(riid: *const c_void, factory: *mut *mut c_void) -> i32;
}

// A Windows function from kernel32.dll: the case variable is read with it. The signature is the one in Microsoft's
// documentation of the function.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetEnvironmentVariableW(name: *const u16, buffer: *mut u16, size: u32) -> u32;
}

/// The variable that names a case.
const CASE_VARIABLE: &[u8] = b"RETAX_TEST_XMEM_CASE";
/// The code that `start` returns when the variable names a case that this program does not have.
const UNKNOWN_CASE: u32 = 0x0BAD;
/// The code that `start` returns when a case that must stop the program did not.
const NOT_STOPPED: u32 = 0x0BAE;
/// The name of the case that calls a method that retax does not answer.
const UNANSWERED: &[u8] = b"unanswered";
/// The positions of the factory's methods in its table: `AddRef`, `Release`, one that retax does not answer, and
/// `SetStagingBufferSize`.
const ADD_REF: usize = 1;
const RELEASE: usize = 2;
const NOT_ANSWERED: usize = 3;
const SET_STAGING_BUFFER_SIZE: usize = 8;
/// The size that check 4 sets, which is 32 MB.
const STAGING_BUFFER_SIZE: u32 = 0x0200_0000;

/// A method that takes the factory alone and gives a 32-bit result, as `AddRef` and `Release` do.
type Plain = unsafe extern "system" fn(*mut c_void) -> u32;
/// `SetStagingBufferSize`: the factory and a size, with an `HRESULT` as the result.
type SetSize = unsafe extern "system" fn(*mut c_void, u32) -> i32;

/// Checks 3 and 4, in order, each given the factory that check 2 got. `start` reads the static with a volatile load, so
/// that the function pointers stay in the image and the linker emits base relocations. The loader refuses an image with
/// none.
static CHECKS: [fn(*mut c_void) -> bool; 2] = [one_reference_was_added, size_is_taken];

/// The name of `RETAX_TEST_XMEM_CASE` as Windows takes it, ending in a zero.
fn case_variable() -> [u16; 32] {
    let mut name = [0u16; 32];
    for (slot, byte) in name.iter_mut().zip(CASE_VARIABLE) {
        *slot = u16::from(*byte);
    }
    name
}

/// Whether `RETAX_TEST_XMEM_CASE` is set. A call with a null buffer and size 0 gives back the size that the value needs,
/// which is 0 when the variable is not set, and it writes nothing.
fn case_is_set() -> bool {
    let name = case_variable();
    // SAFETY: `name` holds the variable's name and ends in a zero, as the call needs. The null buffer of size 0 asks
    // only for the size, so the call writes nothing.
    unsafe { GetEnvironmentVariableW(name.as_ptr(), null_mut(), 0) != 0 }
}

/// Whether `RETAX_TEST_XMEM_CASE` holds `case`. The characters are compared one by one, so no call to `memcmp` is made.
fn case_is(case: &[u8]) -> bool {
    let name = case_variable();
    let mut value = [0u16; 32];
    // SAFETY: `name` ends in a zero, and `value` has room for the 32 characters that the call may write.
    let len = unsafe { GetEnvironmentVariableW(name.as_ptr(), value.as_mut_ptr(), 32) };
    usize::try_from(len) == Ok(case.len())
        && value.iter().zip(case).all(|(a, b)| *a == u16::from(*b))
}

/// The factory, as `DStorageGetFactory` gives it. Gives `None` when the call does not give 0 or the pointer is null.
fn factory() -> Option<*mut c_void> {
    let mut factory = null_mut();
    // SAFETY: `factory` is a local, which the call may write. The null interface id is not read.
    let result = unsafe { DStorageGetFactory(null(), &raw mut factory) };
    (result == 0 && !factory.is_null()).then_some(factory)
}

/// The method at `position` of the table of `factory`, which is what `factory` gave and `position` is below the number of
/// the table's entries.
fn method(factory: *mut c_void, position: usize) -> *const () {
    // SAFETY: `factory` is the factory, which begins with the pointer to its table and is never freed.
    let table = unsafe { factory.cast::<*const *const ()>().read() };
    // SAFETY: `position` is below the number of entries of the table.
    unsafe { table.wrapping_add(position).read() }
}

/// Calls the method at `position`, which takes the factory alone.
fn call_plain(factory: *mut c_void, position: usize) -> u32 {
    // SAFETY: the method takes the factory, and gives at most a 32-bit result. A method that retax does not answer reads
    // no argument and does not return.
    let plain = unsafe { transmute::<*const (), Plain>(method(factory, position)) };
    // SAFETY: `factory` is the factory, which is never freed.
    unsafe { plain(factory) }
}

/// Check 1: a null result pointer gets a failure code.
fn null_is_refused() -> bool {
    // SAFETY: a null result pointer is one that the call accepts, and it writes nothing through it.
    unsafe { DStorageGetFactory(null(), null_mut()) < 0 }
}

/// Check 3: `AddRef` gives 2 and `Release` then gives 1, so the call of check 2 added one reference.
fn one_reference_was_added(factory: *mut c_void) -> bool {
    let added = call_plain(factory, ADD_REF);
    let released = call_plain(factory, RELEASE);
    added == 2 && released == 1
}

/// Check 4: `SetStagingBufferSize` succeeds.
fn size_is_taken(factory: *mut c_void) -> bool {
    // SAFETY: position 8 is `SetStagingBufferSize`, which takes the factory and a 32-bit size.
    let set_size =
        unsafe { transmute::<*const (), SetSize>(method(factory, SET_STAGING_BUFFER_SIZE)) };
    // SAFETY: `factory` is the factory, which is never freed.
    unsafe { set_size(factory, STAGING_BUFFER_SIZE) == 0 }
}

/// The checks run in order, and a failing check returns its number. A set `RETAX_TEST_XMEM_CASE` asks for a case.
#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    if !null_is_refused() {
        return 1;
    }
    let Some(factory) = factory() else {
        return 2;
    };
    if case_is_set() {
        if case_is(UNANSWERED) {
            call_plain(factory, NOT_ANSWERED);
            return NOT_STOPPED;
        }
        return UNKNOWN_CASE;
    }
    // SAFETY: `CHECKS` is an initialised static that nothing writes.
    let checks = unsafe { read_volatile(&raw const CHECKS) };
    for (number, check) in (3..).zip(checks) {
        if !check(factory) {
            return number;
        }
    }
    PASS
}
