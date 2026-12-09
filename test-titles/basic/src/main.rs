#![no_std]
#![no_main]

use core::panic::PanicInfo;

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

// Function pointers in a static: the linker emits DIR64 base relocations for them.
static FUNCTIONS: [unsafe extern "system" fn() -> u32; 3] =
    [synthetic_1, synthetic_7, XSystemGetDeviceType];

#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    let mut total = unsafe { XGameRuntimeInitialize() }.cast_unsigned();
    let functions = unsafe { core::ptr::read_volatile(&raw const FUNCTIONS) };
    for function in functions {
        total = total.wrapping_add(unsafe { function() });
    }
    total
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
