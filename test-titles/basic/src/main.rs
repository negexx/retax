#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::panic::PanicInfo;
use core::ptr::{null, null_mut, read_volatile, with_exposed_provenance, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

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

// The test DLLs, which sit beside the program. `upper` imports `lower` too. These are the signatures they export.
#[link(name = "retax_test_lower", kind = "raw-dylib")]
unsafe extern "system" {
    fn lower_next_sequence() -> u32;
    fn lower_tls_address() -> usize;
    fn lower_tls_value() -> u64;
    fn lower_relocated() -> u32;
    fn lower_log(out: *mut [u32; 3], max: u32) -> u32;
}

#[link(name = "retax_test_upper", kind = "raw-dylib")]
unsafe extern "system" {
    fn upper_named() -> u32;
    // `upper` exports this function with no name.
    #[link_ordinal(2)]
    fn upper_by_ordinal() -> u32;
    fn upper_sequence() -> u32;
    fn upper_call(f: extern "system" fn() -> u32) -> u32;
}

// Windows functions from kernel32.dll. Each signature is the one in Microsoft's documentation of the function.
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

// The per-thread data. The linker places `.tls` first, the `.tls$M` sections next and `.tls$ZZZ` last. So the data runs
// from `TLS_START` up to `TLS_END`, and `TLS_END` itself is not part of it.
#[unsafe(link_section = ".tls")]
#[used]
static mut TLS_START: u8 = 0;
#[unsafe(link_section = ".tls$M")]
#[used]
static mut TLS_VALUE: u64 = 0x0123_4567_89AB_CDEF;
#[unsafe(link_section = ".tls$M")]
#[used]
static mut TLS_ZERO: u64 = 0;
#[unsafe(link_section = ".tls$M")]
#[used]
static mut TLS_POINTER: Pointer = Pointer(&raw const TARGET);
#[unsafe(link_section = ".tls$M")]
#[used]
static mut TLS_ATTACHED: u32 = 0;
#[unsafe(link_section = ".tls$ZZZ")]
#[used]
static mut TLS_END: u8 = 0;
// The slot of the per-thread data. Under `retax run` the loader writes 0 here before the program runs, since the data is
// in slot 0 and the program has no helper DLL.
#[used]
static mut TLS_INDEX: u32 = 0;

/// A TLS callback. Windows, and the loader for the program, call it with a module, a reason and a reserved pointer.
type TlsCallback = unsafe extern "system" fn(*mut c_void, u32, *mut c_void);

/// The reasons that Windows and the loader pass to a TLS callback.
const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_THREAD_ATTACH: u32 = 2;
const DLL_THREAD_DETACH: u32 = 3;

/// The TLS directory, `IMAGE_TLS_DIRECTORY64`. The loader reads it from the image, and the program never does.
#[repr(C)]
struct TlsDirectory {
    start: *const u8,
    end: *const u8,
    index: *const u32,
    callbacks: *const TlsCallback,
    zero_fill: u32,
    characteristics: u32,
}
// SAFETY: nothing writes the directory once the image is built, so sharing it between threads is sound.
unsafe impl Sync for TlsDirectory {} // read only by the loader

// The linker gathers the `.CRT$XL*` sections in order. This array is one callback, then the zero that ends it.
#[unsafe(link_section = ".CRT$XLB")]
#[used]
static TLS_CALLBACK: TlsCallback = on_thread_event;
#[unsafe(link_section = ".CRT$XLZ")]
#[used]
static TLS_CALLBACKS_END: usize = 0;

// The linker reads the TLS directory from `_tls_used`, so the name is fixed.
#[allow(
    non_upper_case_globals,
    reason = "the linker sets the TLS directory from this exact name"
)]
#[unsafe(no_mangle)]
#[used]
static _tls_used: TlsDirectory = TlsDirectory {
    start: &raw const TLS_START,
    end: &raw const TLS_END,
    index: &raw const TLS_INDEX,
    callbacks: &raw const TLS_CALLBACK,
    zero_fill: 0,
    characteristics: 0,
};

// Set by the thread-event routine, and read by the checks in `start`.
/// The module that the loader passes for the process start. Check 8 compares it with this image.
static PROCESS_ATTACH_MODULE: AtomicUsize = AtomicUsize::new(0);
/// The id of the second thread. It is stored before the thread runs, so the thread's own detach can be recognised.
static SECOND_THREAD_ID: AtomicU32 = AtomicU32::new(0);
/// Set when Windows calls the thread-stop routine for the second thread.
static SECOND_DETACHED: AtomicBool = AtomicBool::new(false);
/// The address of the second thread's copy of `TLS_VALUE`.
static SECOND_BLOCK: AtomicUsize = AtomicUsize::new(0);
/// The number that the program's thread routine took from the lower DLL at the process start.
static PROGRAM_SEQUENCE: AtomicU32 = AtomicU32::new(0);
/// The lower DLL's per-thread value as the second thread found it, and the address of that thread's copy.
static SECOND_LOWER_VALUE: AtomicU64 = AtomicU64::new(0);
static SECOND_LOWER_ADDRESS: AtomicUsize = AtomicUsize::new(0);

/// The value that the lower DLL's per-thread data starts with on every thread.
const LOWER_TLS_VALUE: u64 = 0x7E57_DA7A_0000_0001;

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
    // Check 7: under `retax run`, the host loads retax_child.dll, and the image is at its preferred base, which its
    // data in slot 0 was made for. Loaded in any other way, the image is not at that base, so the checks above ran on
    // relocated addresses.
    let base = own_base();
    if (base as u64 == preferred_base(base)) == child_dll().is_null() {
        return 7;
    }
    // Check 8: the loader called the thread-event routine for the process start, with this image's base.
    if PROCESS_ATTACH_MODULE.load(Ordering::SeqCst) != own_base() {
        return 8;
    }
    // Check 9: the main thread has its own copies of the data, at their initial values, and it was never attached. Its
    // TLS_VALUE is then changed, so that check 11 can see whether the second thread shares it.
    let main_value = tls(&raw const TLS_VALUE);
    // SAFETY: the copies belong to this thread. Windows set them up from the host's TLS directory when the thread
    // started. Each read is of an aligned field inside those copies, and the write is to this thread's TLS_VALUE.
    unsafe {
        if read_volatile(main_value) != 0x0123_4567_89AB_CDEF
            || read_volatile(tls(&raw const TLS_ZERO)) != 0
            || read_volatile(tls(&raw const TLS_POINTER)).0 != &raw const TARGET
            || read_volatile(tls(&raw const TLS_ATTACHED)) != 0
        {
            return 9;
        }
        write_volatile(main_value, 0xAAAA_AAAA_AAAA_AAAA);
    }
    // Check 10: the second thread is created suspended, so its id is stored before it runs. It must run and finish, and
    // its exit code must be read.
    let mut thread_id = MaybeUninit::<u32>::uninit();
    // SAFETY: `second_thread` has the signature that CreateThread takes. The id is written only when the call returns a
    // handle, and it is read only after a non-null handle.
    let thread = unsafe {
        CreateThread(
            null(),
            0,
            second_thread,
            null_mut(),
            4, // CREATE_SUSPENDED
            thread_id.as_mut_ptr(),
        )
    };
    if thread.is_null() {
        return 10;
    }
    // SAFETY: CreateThread returned a handle, so it wrote the id.
    SECOND_THREAD_ID.store(unsafe { thread_id.assume_init() }, Ordering::SeqCst);
    // SAFETY: `thread` is the open handle that CreateThread returned.
    if unsafe { ResumeThread(thread) } == u32::MAX {
        return 10;
    }
    // SAFETY: as above. 0xFFFF_FFFF waits without a time limit.
    if unsafe { WaitForSingleObject(thread, 0xFFFF_FFFF) } != 0 {
        return 10;
    }
    let mut exit_code = MaybeUninit::<u32>::uninit();
    // SAFETY: as above. The code is written only when the call succeeds, and it is read only after that.
    if unsafe { GetExitCodeThread(thread, exit_code.as_mut_ptr()) } == 0 {
        return 10;
    }
    // SAFETY: GetExitCodeThread succeeded, so it wrote the code.
    let exit_code = unsafe { exit_code.assume_init() };
    // SAFETY: `thread` is still open, and this is its last use.
    unsafe { CloseHandle(thread) };
    // Checks 11 and 12: the second thread returns the number of its own failing check, and that number is returned here.
    if exit_code != 0 {
        return exit_code;
    }
    // Check 11, for the main thread: its copy still holds the value it wrote, and the second thread had another copy.
    // SAFETY: this reads the main thread's copy, as check 9 did.
    if unsafe { read_volatile(main_value) } != 0xAAAA_AAAA_AAAA_AAAA
        || SECOND_BLOCK.load(Ordering::SeqCst) == main_value as usize
    {
        return 11;
    }
    // Check 13: Windows called the thread-stop routine for the second thread before that thread ended.
    if !SECOND_DETACHED.load(Ordering::SeqCst) {
        return 13;
    }
    // Check 14: the stack walk from here gets back into retax. The result is used after the call, so `start` keeps a
    // frame of its own after `walk_outer`.
    if !walk_outer() {
        return 14;
    }
    // Checks 15 to 22 are for the DLLs beside the program.
    let failed = check_dlls();
    if failed != 0 {
        return failed;
    }
    PASS
}

/// Checks 15 to 22, in order. Returns the number of the first one that fails, or 0. It runs on the main thread, after the
/// second thread has ended.
fn check_dlls() -> u32 {
    // Check 15: the import by name reached `upper`, and `upper` reached `lower`.
    if unsafe { upper_named() } != 0x10E6 {
        return 15;
    }
    // Check 16: the import by ordinal reached `upper`'s function.
    if unsafe { upper_by_ordinal() } != 0x0D02 {
        return 16;
    }
    // Check 17: each DLL started once, before the program, and `lower` first. `lower` took the number 1 when it started,
    // `upper` took 2, and the program's thread routine took 3.
    if unsafe { upper_sequence() } != 2 || PROGRAM_SEQUENCE.load(Ordering::SeqCst) != 3 {
        return 17;
    }
    // Check 18: the stored pointers of `lower` read right, away from its preferred base.
    if unsafe { lower_relocated() } != 1 {
        return 18;
    }
    // Check 19: the main thread's copy of the per-thread data of `lower` starts right.
    if unsafe { lower_tls_value() } != LOWER_TLS_VALUE {
        return 19;
    }
    // Check 20: so does the second thread's copy, and it is not the main thread's.
    if SECOND_LOWER_VALUE.load(Ordering::SeqCst) != LOWER_TLS_VALUE
        || SECOND_LOWER_ADDRESS.load(Ordering::SeqCst) == unsafe { lower_tls_address() }
    {
        return 20;
    }
    // Check 21: the start and the exit of the second thread reached the routines of the DLLs.
    if !second_thread_in_log() {
        return 21;
    }
    // Check 22: the stack walk from a function that `upper` calls goes through `upper` and back, then reaches retax.
    if unsafe { upper_call(walk_from_upper) } != 1 {
        return 22;
    }
    0
}

/// Whether the log of the DLLs holds a thread start and a thread exit of the second thread from each of their routines:
/// the thread routine of `lower` (1), the start routine of `lower` (2) and the start routine of `upper` (3).
fn second_thread_in_log() -> bool {
    // As many entries as the log holds. They are not zeroed, so the compiler does not call `memset`, which is not linked.
    let mut log = [const { MaybeUninit::<[u32; 3]>::uninit() }; 64];
    // SAFETY: `log` has room for 64 entries of three `u32`s each.
    let count = unsafe { lower_log(log.as_mut_ptr().cast(), 64) } as usize;
    let thread = SECOND_THREAD_ID.load(Ordering::SeqCst);
    [1, 2, 3].iter().all(|&routine| {
        [DLL_THREAD_ATTACH, DLL_THREAD_DETACH]
            .iter()
            .all(|&reason| {
                log.iter().take(count).any(|entry| {
                    // SAFETY: `lower_log` wrote the first `count` entries.
                    unsafe { entry.assume_init() == [thread, routine, reason] }
                })
            })
    })
}

/// The address, in this thread's copy of the per-thread data, of the item at `template` in the image. The item must lie in
/// the program's per-thread data, and this thread must have a copy of that data.
fn tls<T>(template: *const T) -> *mut T {
    // The slot is read volatile, so the compiler cannot use a value that it saw when it built the program.
    // SAFETY: TLS_INDEX is a static of this program, and the read is of its four bytes.
    let index = unsafe { read_volatile(&raw const TLS_INDEX) } as usize;
    let array: *const *mut u8;
    // SAFETY: the mov reads this thread's TLS array pointer from the TEB, at gs:[0x58]. It writes no memory and leaves
    // the flags alone.
    unsafe {
        asm!(
            "mov {}, gs:[0x58]",
            out(reg) array,
            options(nostack, readonly, preserves_flags),
        );
    }
    // SAFETY: the loader wrote 0 into TLS_INDEX, since the program's data is in slot 0. Windows gave this thread a block
    // for slot 0, so the array has an entry for it.
    let block = unsafe { *array.add(index) };
    block
        .wrapping_add((template as usize).wrapping_sub(&raw const TLS_START as usize))
        .cast()
}

/// The routine that the loader forwards thread events to. Each of the three reasons does one thing, and any other reason
/// does nothing.
unsafe extern "system" fn on_thread_event(
    module: *mut c_void,
    reason: u32,
    _reserved: *mut c_void,
) {
    match reason {
        DLL_PROCESS_ATTACH => {
            PROCESS_ATTACH_MODULE.store(module as usize, Ordering::SeqCst);
            // SAFETY: lower_next_sequence takes no arguments. The DLLs start before the program.
            PROGRAM_SEQUENCE.store(unsafe { lower_next_sequence() }, Ordering::SeqCst);
        }
        DLL_THREAD_ATTACH => {
            // SAFETY: the loader forwards this only for a thread that Windows gave a block for the slot, and `tls`
            // points into that block.
            unsafe { write_volatile(tls(&raw const TLS_ATTACHED), 1) };
        }
        DLL_THREAD_DETACH => {
            // SAFETY: GetCurrentThreadId takes no arguments and reads only the calling thread's id.
            if unsafe { GetCurrentThreadId() } == SECOND_THREAD_ID.load(Ordering::SeqCst) {
                SECOND_DETACHED.store(true, Ordering::SeqCst);
            }
        }
        _ => {}
    }
}

/// The thread that check 10 starts. It has its own copy of the per-thread data, which Windows set up before its code ran.
unsafe extern "system" fn second_thread(_parameter: *mut c_void) -> u32 {
    let value = tls(&raw const TLS_VALUE);
    // SAFETY: the copies belong to this thread. Each read is of an aligned field inside them.
    if unsafe { read_volatile(value) } != 0x0123_4567_89AB_CDEF
        || unsafe { read_volatile(tls(&raw const TLS_ZERO)) } != 0
        || unsafe { read_volatile(tls(&raw const TLS_POINTER)) }.0 != &raw const TARGET
    {
        return 11;
    }
    // SAFETY: as above. The thread-start call that retax forwarded set this flag before the code ran.
    if unsafe { read_volatile(tls(&raw const TLS_ATTACHED)) } != 1 {
        return 12;
    }
    SECOND_BLOCK.store(value as usize, Ordering::SeqCst);
    // SAFETY: `value` is this thread's copy of TLS_VALUE, so no other thread reads or writes it.
    unsafe { write_volatile(value, 0xBBBB_BBBB_BBBB_BBBB) };
    // Check 20 reads these on the main thread.
    // SAFETY: both functions take no arguments and read only this thread's copy of the data of `lower`.
    SECOND_LOWER_VALUE.store(unsafe { lower_tls_value() }, Ordering::SeqCst);
    SECOND_LOWER_ADDRESS.store(unsafe { lower_tls_address() }, Ordering::SeqCst);
    0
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
    let retax = image_range(retax_module());
    // The frames in the program before the first frame outside it, and that first frame.
    let mut inside: u32 = 0;
    let mut outside: Option<u64> = None;
    for _ in 0..32 {
        // SAFETY: `context` points at the record that RtlCaptureContext wrote, and each unwind below leaves the caller's
        // state in it.
        let pc = unsafe { (*context).rip };
        // SAFETY: as above.
        if unsafe { unwind(context) }.is_none() {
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
    }
    inside >= 3 && outside.is_some_and(|pc| in_range(pc, retax))
}

/// The function that `upper_call` calls for check 22. It returns 1 if the walk passes.
extern "system" fn walk_from_upper() -> u32 {
    u32::from(walk_through_dll())
}

/// Walks the stack from inside a call that `upper` made. Returns whether the walk finds frames of the program, then a
/// frame in `upper`, then frames of the program again, and then reaches retax.
#[inline(never)]
fn walk_through_dll() -> bool {
    // As in `walk_inner`.
    let mut captured = MaybeUninit::<Context>::uninit();
    // SAFETY: the record has the size and the 16-byte alignment that the call needs, and the call writes all of it.
    unsafe { RtlCaptureContext(captured.as_mut_ptr()) };
    let context = captured.as_mut_ptr();
    let program = image_range(own_base());
    let retax = image_range(retax_module());
    // The address of a function of `upper`, as the import table gives it. It tells a frame of `upper` from any other.
    let upper_function = upper_call as *const () as u64;
    let mut seen_upper = false;
    let mut program_after_upper = false;
    for _ in 0..32 {
        // SAFETY: as in `walk_inner`.
        let pc = unsafe { (*context).rip };
        // SAFETY: as in `walk_inner`.
        let Some(image_base) = (unsafe { unwind(context) }) else {
            break;
        };
        if in_range(pc, program) {
            program_after_upper = seen_upper;
        } else if seen_upper {
            return program_after_upper && in_range(pc, retax);
        } else {
            // The first frame outside the program must be in `upper`.
            let Ok(base) = usize::try_from(image_base) else {
                return false;
            };
            if !in_range(upper_function, image_range(base)) {
                return false;
            }
            seen_upper = true;
        }
    }
    false
}

/// Replaces the state in `context` with the state of the caller, using the function table that covers its `Rip`. Returns
/// the base of the image that the table belongs to, or `None` when no table covers the address, and then `context` is
/// unchanged.
///
/// # Safety
///
/// `context` must point at a record that `RtlCaptureContext` wrote, or that this function updated, and the frames that it
/// describes must still be on the stack.
unsafe fn unwind(context: *mut Context) -> Option<u64> {
    // SAFETY: the caller promises a written record.
    let pc = unsafe { (*context).rip };
    let mut image_base = MaybeUninit::<u64>::uninit();
    // SAFETY: a null history table is allowed. The image base is written when the lookup finds an entry.
    let entry = unsafe { RtlLookupFunctionEntry(pc, image_base.as_mut_ptr(), null_mut()) };
    if entry.is_null() {
        return None;
    }
    // SAFETY: the lookup found an entry, so it wrote the image base.
    let image_base = unsafe { image_base.assume_init() };
    let mut handler_data = MaybeUninit::<*mut c_void>::uninit();
    let mut establisher_frame = MaybeUninit::<u64>::uninit();
    // SAFETY: the entry and the image base are the ones for `pc`, and the caller promises the record. The call writes the
    // caller's state into the record and into the two outputs.
    unsafe {
        RtlVirtualUnwind(
            UNW_FLAG_NHANDLER,
            image_base,
            pc,
            entry,
            context,
            handler_data.as_mut_ptr(),
            establisher_frame.as_mut_ptr(),
            null_mut(),
        )
    };
    Some(image_base)
}

/// The module of `retax_child.dll`, or null when it is not loaded.
fn child_dll() -> *mut c_void {
    // "retax_child.dll" in UTF-16, with its NUL.
    static NAME: [u16; 16] = [
        0x72, 0x65, 0x74, 0x61, 0x78, 0x5F, 0x63, 0x68, 0x69, 0x6C, 0x64, 0x2E, 0x64, 0x6C, 0x6C, 0,
    ];
    // SAFETY: the name is a NUL-terminated string that lives as long as the program.
    unsafe { GetModuleHandleW(NAME.as_ptr()) }
}

/// The module whose code called the program: `retax_child.dll` under the host, and the executable otherwise.
fn retax_module() -> usize {
    let dll = child_dll();
    if dll.is_null() {
        // SAFETY: a null name asks for the module handle of the executable. Nothing is read from a buffer.
        unsafe { GetModuleHandleW(null()) as usize }
    } else {
        dll as usize
    }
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
