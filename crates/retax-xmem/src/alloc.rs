//! `XMemAlloc`, `XMemFree`, their default functions, `XMemTransferMemory` and `XMemIsToolsMemAvailable`, and what
//! `install` gives them: the program's allocation hooks and the stop handler.
//!
//! The program's code calls these functions, so none of them panics. If one did, Rust would print the panic and end
//! the process, because a panic cannot unwind out of an `extern "system"` function.

use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::with_exposed_provenance;
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};

use crate::os::WindowsOs;
use crate::pages::Pages;
use crate::{AllocationHooks, Stop, StopHandler, os};

/// The program's allocate hook. It takes the arguments of `XMemAlloc`.
type AllocateHook = unsafe extern "system" fn(usize, u64) -> *mut c_void;
/// The program's free hook. It takes the arguments of `XMemFree`.
type FreeHook = unsafe extern "system" fn(*mut c_void, u64);

/// What `install` was given.
struct Installed {
    hooks: Option<AllocationHooks>,
    stop: StopHandler,
}

static INSTALLED: OnceLock<Installed> = OnceLock::new();

/// The records of the memory that these functions gave out.
pub(crate) struct Memory {
    /// The start of each default block that has not been freed.
    pub(crate) blocks: HashSet<usize>,
    /// The physical pages and the mappable reservations.
    pub(crate) pages: Pages<WindowsOs>,
}

/// The records, behind the one lock of this library. No code of the program is called while it is held.
static STATE: LazyLock<Mutex<Memory>> = LazyLock::new(|| {
    Mutex::new(Memory {
        blocks: HashSet::new(),
        pages: Pages::new(WindowsOs::default()),
    })
});

/// Runs `work` on the records, and releases their lock when it returns. So `work` must not make a stop or run code of
/// the program.
pub(crate) fn with_memory<T>(work: impl FnOnce(&mut Memory) -> T) -> T {
    work(&mut STATE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Gives the functions the program's allocation hooks, if it has any, and the handler that a stop goes to. It is
/// called once, before any code of the program runs.
///
/// # Errors
///
/// Returns the reason when the functions are already installed. Nothing changes then.
///
/// # Safety
///
/// The addresses in `hooks` must be functions of the program with the signatures of `XMemAlloc` and `XMemFree`, which
/// stay loaded: `XMemAlloc` and `XMemFree` call them. [`AllocationHooks::from_export`] checks that they are in the
/// program's code. What that code does cannot be checked.
pub unsafe fn install(hooks: Option<AllocationHooks>, stop: StopHandler) -> Result<(), String> {
    INSTALLED
        .set(Installed { hooks, stop })
        .map_err(|_| "the xmem.dll functions are already installed".to_string())
}

/// Ends the program with `message`, through the handler of `install`. Before `install`, prints it and aborts.
pub(crate) fn stop(message: &str) -> ! {
    if let Some(installed) = INSTALLED.get() {
        (installed.stop)(message);
    }
    eprintln!("error: {message}");
    std::process::abort()
}

/// The program's hooks, if `install` was given them.
fn hooks() -> Option<AllocationHooks> {
    INSTALLED.get()?.hooks
}

/// `XMemAlloc`: the program's allocate hook, or `XMemAllocDefault` if it has none.
#[must_use]
pub extern "system" fn x_mem_alloc(size: usize, attributes: u64) -> *mut c_void {
    let Some(hooks) = hooks() else {
        return x_mem_alloc_default(size, attributes);
    };
    let address = with_exposed_provenance::<()>(hooks.allocate);
    // SAFETY: `install` requires `hooks.allocate` to be the address of a function of the program with this signature,
    // and a function pointer has the size of a data pointer.
    let hook = unsafe { transmute::<*const (), AllocateHook>(address) };
    // SAFETY: the hook is the program's code, which retax runs with the arguments the console would give it. No lock
    // is held, so the hook can call back into these functions. What the code does is the program's own matter, in a
    // process that exists to run it.
    unsafe { hook(size, attributes) }
}

/// `XMemFree`: the program's free hook, or `XMemFreeDefault` if it has none.
///
/// # Safety
///
/// When the program has a free hook, `address` must be a value that the hook accepts, since the hook gets it unchanged.
/// Without a hook, `address` goes to `XMemFreeDefault`, so it must meet that function's `# Safety` too.
pub unsafe extern "system" fn x_mem_free(address: *mut c_void, attributes: u64) {
    let Some(hooks) = hooks() else {
        // SAFETY: with no hook, this call is `XMemFreeDefault`, and the caller of `x_mem_free` promises what that
        // function needs, as the `# Safety` above says.
        unsafe { x_mem_free_default(address, attributes) };
        return;
    };
    let hook_address = with_exposed_provenance::<()>(hooks.free);
    // SAFETY: `install` requires `hooks.free` to be the address of a function of the program with this signature, and
    // a function pointer has the size of a data pointer.
    let hook = unsafe { transmute::<*const (), FreeHook>(hook_address) };
    // SAFETY: the hook is the program's code, which gets the arguments the program passed. No lock is held, so the
    // hook can call back into these functions.
    unsafe { hook(address, attributes) };
}

/// `XMemAllocDefault`: a new block of Windows memory on a 64 KB boundary, or null. A size of 0 gives a block. The
/// number that describes the block is ignored (an assumption of the spec: no public page says what it changes).
#[must_use]
pub extern "system" fn x_mem_alloc_default(size: usize, _attributes: u64) -> *mut c_void {
    let block = os::allocate_block(size.max(1));
    if !block.is_null() {
        STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .blocks
            .insert(block.expose_provenance());
    }
    block
}

/// `XMemFreeDefault`: releases a block of `XMemAllocDefault`. Null is ignored, and any other address stops the
/// program.
///
/// # Safety
///
/// `address` must be null, or a block that `XMemAllocDefault` returned and that has not been released. The call
/// releases the block, so nothing may borrow or use its memory during or after the call. The records check the address
/// first, and an address that they do not hold stops the program before anything is released. The address itself is
/// never read or written.
pub unsafe extern "system" fn x_mem_free_default(address: *mut c_void, _attributes: u64) {
    let address = address.addr();
    // The record is taken out and the block released in one hold of the lock, so that `virtual_free` cannot release
    // the same block in between. The stop is made after the lock is released.
    let failure = with_memory(|memory| match take_block(&mut memory.blocks, address) {
        Ok(false) => None,
        Ok(true) => {
            // SAFETY: `take_block` found `address` in the records, and took it out under this same lock, so no release
            // has given the block back. Each release of a block takes its record out under the lock, here and in
            // `virtual_free`, and `allocate_block` returned the block. A program that frees it through `VirtualFree`
            // after this call frees it twice, which is the program's error.
            let released = unsafe { os::release_block(address) };
            released.err().map(|code| {
                format!("xmem.dll XMemFreeDefault: VirtualFree failed with error {code}")
            })
        }
        Err(refused) => Some(refused.to_string()),
    });
    if let Some(message) = failure {
        stop(&message);
    }
}

/// Takes the block at `address` out of `blocks`. Gives `false` for null, which is no block and is not an error.
fn take_block(blocks: &mut HashSet<usize>, address: usize) -> Result<bool, Stop> {
    if address == 0 {
        return Ok(false);
    }
    if blocks.remove(&address) {
        return Ok(true);
    }
    Err(Stop {
        function: "XMemFreeDefault",
        argument: "address",
        // An address has at most 64 bits here, so nothing is lost.
        value: address as u64,
    })
}

/// `XMemTransferMemory`: does nothing and reports success, because a PC has no memory partitions. The arguments are
/// ignored (an assumption of the spec).
#[must_use]
pub extern "system" fn x_mem_transfer_memory(_transfer_type: u32, _size: usize) -> i32 {
    1
}

/// `XMemIsToolsMemAvailable`: false.
#[must_use]
pub extern "system" fn x_mem_is_tools_mem_available() -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_is_no_block_and_no_error() {
        let mut blocks = HashSet::from([0x1_0000]);
        assert_eq!(take_block(&mut blocks, 0), Ok(false));
        assert_eq!(blocks, HashSet::from([0x1_0000]));
    }

    #[test]
    fn a_block_is_taken_once() {
        let mut blocks = HashSet::from([0x1_0000, 0x2_0000]);
        assert_eq!(take_block(&mut blocks, 0x1_0000), Ok(true));
        assert_eq!(blocks, HashSet::from([0x2_0000]));
        assert_eq!(
            take_block(&mut blocks, 0x1_0000),
            Err(Stop {
                function: "XMemFreeDefault",
                argument: "address",
                value: 0x1_0000
            })
        );
    }

    #[test]
    fn an_address_inside_a_block_is_no_block() {
        let mut blocks = HashSet::from([0x1_0000]);
        assert_eq!(
            take_block(&mut blocks, 0x1_0001),
            Err(Stop {
                function: "XMemFreeDefault",
                argument: "address",
                value: 0x1_0001
            })
        );
        assert_eq!(blocks, HashSet::from([0x1_0000]));
    }
}
