#![no_std]
#![no_main]

use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::panic::PanicInfo;
use core::ptr::{null, null_mut, read_volatile, with_exposed_provenance};

// Public documentation for the names below. The first page is cited because it names
// the DLL, xgameruntime.dll, not because this program imports XGameRuntimeInitializeWithOptions.
// https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/system/xgameruntimeinit/functions/xgameruntimeinitializewithoptions
// https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/system/xgameruntimeinit/functions/xgameruntimeinitialize
// https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/system/xsystem/functions/xsystemgetdevicetype
#[link(name = "xgameruntime", kind = "raw-dylib")]
unsafe extern "system" {
    fn XGameRuntimeInitialize() -> i32;
    fn XSystemGetDeviceType() -> u32;
}

// Made-up library, not real console ordinals.
#[link(name = "retax_synthetic_ordinals", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_ordinal(1)]
    fn synthetic_1() -> u32;
    #[link_ordinal(7)]
    fn synthetic_7() -> u32;
}

// Windows functions from kernel32.dll. Each signature is the one in Microsoft's documentation of the function.
// The thread functions are declared here for the second thread that the next part adds. This expectation fails
// once they are used, and it is removed then.
#[expect(dead_code, reason = "the thread functions are called by the next part")]
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleW(module_name: *const u16) -> *mut c_void;
    fn RtlCaptureContext(context_record: *mut Context);
    fn RtlLookupFunctionEntry(
        control_pc: u64,
        image_base: *mut u64,
        history_table: *mut c_void,
    ) -> *mut c_void;
    fn RtlVirtualUnwind(
        handler_type: u32,
        image_base: u64,
        control_pc: u64,
        function_entry: *const c_void,
        context_record: *mut Context,
        handler_data: *mut *mut c_void,
        establisher_frame: *mut u64,
        context_pointers: *mut c_void,
    ) -> *mut c_void;
    fn CreateThread(
        thread_attributes: *const c_void,
        stack_size: usize,
        start_address: unsafe extern "system" fn(*mut c_void) -> u32,
        parameter: *mut c_void,
        creation_flags: u32,
        thread_id: *mut u32,
    ) -> *mut c_void;
    fn ResumeThread(thread: *mut c_void) -> u32;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn GetExitCodeThread(thread: *mut c_void, exit_code: *mut u32) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetCurrentThreadId() -> u32;
}

// The linker defines this symbol at the start of the image, so its address is the address the image was loaded at.
#[allow(non_upper_case_globals, reason = "linker-defined name")]
unsafe extern "C" {
    static __ImageBase: u8;
}

// Function pointers in a static: the linker emits DIR64 base relocations for them.
static FUNCTIONS: [unsafe extern "system" fn() -> u32; 3] =
    [synthetic_1, synthetic_7, XSystemGetDeviceType];

// A pointer in a static. It holds an address, so the linker emits a base relocation for it.
#[repr(transparent)]
struct Pointer(*const u32);
// SAFETY: the loader writes the pointer before the program runs, and the program only reads it.
unsafe impl Sync for Pointer {}
static TARGET: u32 = 0x5EED_5EED;
static POINTER: Pointer = Pointer(&raw const TARGET);

// The code `start` returns when every check passes.
const PASS: u32 = 0x600D;

// The checks run in order. A failing check returns its own code, so the code is the number of the first failure.
#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    // Check 1: the stand-in for XGameRuntimeInitialize returns 0.
    if unsafe { XGameRuntimeInitialize() } != 0 {
        return 1;
    }
    // Volatile reads, so the compiler cannot fold in the values it knows and the calls go through the image's addresses.
    let [synthetic_one, synthetic_seven, device_type] =
        unsafe { read_volatile(&raw const FUNCTIONS) };
    // Check 2: XSystemGetDeviceType. Checks 3 and 4: ordinals 1 and 7 of retax_synthetic_ordinals.dll.
    if unsafe { device_type() } != 0x7E57 {
        return 2;
    }
    if unsafe { synthetic_one() } != 0x1001 {
        return 3;
    }
    if unsafe { synthetic_seven() } != 0x1007 {
        return 4;
    }
    // Check 5: a Windows call finds the module handle of the executable.
    if unsafe { GetModuleHandleW(null()) }.is_null() {
        return 5;
    }
    // Check 6: the stored pointer points at TARGET, and the value there is intact. The value is read only when the
    // pointer is the expected one.
    let pointer = unsafe { read_volatile(&raw const POINTER) }.0;
    if pointer != &raw const TARGET || unsafe { *pointer } != 0x5EED_5EED {
        return 6;
    }
    // Check 7: the image is not at its preferred base, so the checks above ran on relocated addresses.
    let base = own_base();
    if base as u64 == preferred_base(base) {
        return 7;
    }
    // Check 14: the stack walk from here gets back into retax.
    if !walk_outer() {
        return 14;
    }
    PASS
}

/// The x64 `CONTEXT` record that `RtlCaptureContext` fills in and `RtlVirtualUnwind` updates. It is 1232 bytes, aligned
/// to 16 bytes, and `Rip` is at offset 248. Only `Rip` is read here. Windows writes the other bytes.
#[repr(C, align(16))]
struct Context {
    _before_rip: [u64; 31],
    rip: u64,
    _after_rip: [u8; 976],
}

/// `UNW_FLAG_NHANDLER`: unwind without calling an exception handler, which the walk does not need.
const UNW_FLAG_NHANDLER: u32 = 0;

/// Walks the stack from `walk_inner` back through `start`, and returns whether the walk reaches retax.
#[inline(never)]
fn walk_outer() -> bool {
    // `black_box` uses the result after the call, so the call cannot become a jump that drops this frame.
    core::hint::black_box(walk_inner())
}

/// Walks the stack with the unwind data that the loader registered. The frames of `walk_inner`, `walk_outer` and `start`
/// are in this program, and the first frame after them must be in retax.
#[inline(never)]
fn walk_inner() -> bool {
    // RtlCaptureContext writes the whole record, so it is not zeroed. The record also gives this function a frame of its
    // own.
    let mut captured = MaybeUninit::<Context>::uninit();
    // SAFETY: the record has the size and the 16-byte alignment that the call needs, and the call writes all of it.
    unsafe { RtlCaptureContext(captured.as_mut_ptr()) };
    let context = captured.as_mut_ptr();
    let program = image_range(own_base());
    // SAFETY: a null name asks for the module handle of the executable, which is retax. Nothing is read from a buffer.
    let retax = image_range(unsafe { GetModuleHandleW(null()) } as usize);
    // The frames in the program before the first frame outside it, and that first frame.
    let mut inside: u32 = 0;
    let mut outside: Option<u64> = None;
    for _ in 0..32 {
        // SAFETY: `context` points at the record that RtlCaptureContext wrote, and each unwind below leaves the caller's
        // state in it.
        let pc = unsafe { (*context).rip };
        let mut image_base = MaybeUninit::<u64>::uninit();
        // SAFETY: a null history table is allowed. The image base is written when the lookup finds an entry.
        let entry = unsafe { RtlLookupFunctionEntry(pc, image_base.as_mut_ptr(), null_mut()) };
        if entry.is_null() {
            // No table covers this address, so the walk stops here. If it stopped inside the program, the check fails.
            break;
        }
        if outside.is_none() {
            if in_range(pc, program) {
                inside = inside.wrapping_add(1);
            } else {
                outside = Some(pc);
            }
        }
        let mut handler_data = MaybeUninit::<*mut c_void>::uninit();
        let mut establisher_frame = MaybeUninit::<u64>::uninit();
        // SAFETY: the lookup above wrote the image base for this entry, and the record is the one that RtlCaptureContext
        // wrote. The call writes the caller's state into the record and into the two outputs.
        unsafe {
            RtlVirtualUnwind(
                UNW_FLAG_NHANDLER,
                image_base.assume_init(),
                pc,
                entry,
                context,
                handler_data.as_mut_ptr(),
                establisher_frame.as_mut_ptr(),
                null_mut(),
            )
        };
    }
    inside >= 3 && outside.is_some_and(|pc| in_range(pc, retax))
}

/// The address where Windows loaded this image.
fn own_base() -> usize {
    (&raw const __ImageBase) as usize
}

/// The first address and the end address of the image at `base`, from its headers in memory.
fn image_range(base: usize) -> (u64, u64) {
    let size = read_u32(optional_header(base).wrapping_add(56));
    let start = base as u64;
    (start, start.wrapping_add(u64::from(size)))
}

/// The image base that the program's optional header names. Windows loads the image elsewhere when this is taken.
fn preferred_base(base: usize) -> u64 {
    read_u64(optional_header(base).wrapping_add(24))
}

/// The optional header. It follows `e_lfanew`, then the 4-byte PE signature and the 20-byte COFF header.
fn optional_header(base: usize) -> usize {
    let e_lfanew = read_u32(base.wrapping_add(0x3C));
    base.wrapping_add(e_lfanew as usize).wrapping_add(24)
}

/// Whether `address` lies from `start` up to, not including, `end`.
fn in_range(address: u64, (start, end): (u64, u64)) -> bool {
    (start..end).contains(&address)
}

/// Reads a `u32` from a loaded image's headers. The address need not be aligned.
fn read_u32(address: usize) -> u32 {
    // SAFETY: every caller passes an address inside the headers of a loaded image, which stay mapped while it runs.
    unsafe { with_exposed_provenance::<u32>(address).read_unaligned() }
}

/// Reads a `u64` from a loaded image's headers. The address need not be aligned.
fn read_u64(address: usize) -> u64 {
    // SAFETY: as for `read_u32`.
    unsafe { with_exposed_provenance::<u64>(address).read_unaligned() }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
