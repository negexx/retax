//! A program that ends itself with `ExitProcess(7)`. It has per-thread data and one TLS callback. On the end call the
//! callback calls `timeGetDevCaps` from winmm.dll, which this program imports and `retax_child.dll` does not. retax loads
//! winmm for the program's imports after the host has loaded `retax_child.dll`. The callback writes a line only if that
//! call succeeds. Like `basic`, it links no C runtime.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::null_mut;

// Windows functions from kernel32.dll. Each signature is the one in Microsoft's documentation of the function.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ExitProcess(exit_code: u32) -> !;
    fn GetStdHandle(std_handle: u32) -> *mut c_void;
    fn WriteFile(
        file: *mut c_void,
        buffer: *const u8,
        number_of_bytes_to_write: u32,
        number_of_bytes_written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
}

// A function from winmm.dll, with the signature in Microsoft's documentation. Its first argument is a TIMECAPS, which is
// two `u32` fields.
#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    fn timeGetDevCaps(timer_caps: *mut u32, size: u32) -> u32;
}

/// `STD_OUTPUT_HANDLE`, which is -11 as the `u32` that `GetStdHandle` takes.
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;

/// The size of a TIMECAPS, which `timeGetDevCaps` is given.
const TIME_CAPS_LEN: u32 = 8;

/// What `timeGetDevCaps` returns when it succeeds.
const MMSYSERR_NOERROR: u32 = 0;

/// The reason that a TLS callback gets when the process ends.
const DLL_PROCESS_DETACH: u32 = 0;

// The per-thread data, 8 bytes. The linker places `.tls` first and `.tls$ZZZ` last, so the data runs from `TLS_DATA` up
// to `TLS_END`, and `TLS_END` itself is not part of it.
#[unsafe(link_section = ".tls")]
#[used]
static mut TLS_DATA: u64 = 0x0123_4567_89AB_CDEF;
#[unsafe(link_section = ".tls$ZZZ")]
#[used]
static mut TLS_END: u8 = 0;
// The slot of the per-thread data. Windows, or the loader for the program, writes it.
#[used]
static mut TLS_INDEX: u32 = 0;

/// A TLS callback. Windows, and the loader for the program, call it with a module, a reason and a reserved pointer.
type TlsCallback = unsafe extern "system" fn(*mut c_void, u32, *mut c_void);

/// The TLS directory, `IMAGE_TLS_DIRECTORY64`. The loader reads it from the image, and the program never does.
#[repr(C)]
struct TlsDirectory {
    start: *const u64,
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
    start: &raw const TLS_DATA,
    end: &raw const TLS_END,
    index: &raw const TLS_INDEX,
    callbacks: &raw const TLS_CALLBACK,
    zero_fill: 0,
    characteristics: 0,
};

/// On the end call, calls `timeGetDevCaps` and writes `end call` to the standard output if the call succeeds. It does
/// nothing for any other reason.
unsafe extern "system" fn on_thread_event(
    _module: *mut c_void,
    reason: u32,
    _reserved: *mut c_void,
) {
    if reason != DLL_PROCESS_DETACH {
        return;
    }
    // The TIMECAPS that the call fills. Its values are not read, only the result of the call.
    let mut caps = [0u32; 2];
    // SAFETY: `caps` is `TIME_CAPS_LEN` bytes, which is the size that the call is given, and the call writes only into it.
    let result = unsafe { timeGetDevCaps(caps.as_mut_ptr(), TIME_CAPS_LEN) };
    if result != MMSYSERR_NOERROR {
        return;
    }
    let text = b"end call\n";
    // The length of the text is far below `u32::MAX`, and a `no_std` program has no use for a panic here.
    let len = u32::try_from(text.len()).unwrap_or(0);
    let mut written: u32 = 0;
    // SAFETY: GetStdHandle takes a constant and reads no memory.
    let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    // SAFETY: `text` is readable for its `len` bytes, and `written` is a `u32` that the call writes. A null overlapped
    // pointer is allowed for a handle that was not opened for overlapped I/O, and a bad handle makes the call fail.
    unsafe { WriteFile(handle, text.as_ptr(), len, &raw mut written, null_mut()) };
}

#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    // SAFETY: ExitProcess takes a number, and it does not return. Nothing in this program needs to be dropped first.
    unsafe { ExitProcess(7) }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
