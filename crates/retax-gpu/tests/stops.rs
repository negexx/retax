//! A stop ends the process, so the tests of stops run this test binary again as a child and read how it ended.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "test helpers fail loudly, as test functions do"
)]

use std::ffi::c_void;
use std::io::{self, Write};
use std::process::{self, Command};
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicU32;

use retax_gpu::{DeviceChoice, amd_adapter_present, create_device, functions, set_stop_hook};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Device11, ID3D12Fence};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_ERROR_NOT_FOUND, IDXGIFactory4,
};
use windows::core::{GUID, HRESULT, Interface};

/// Names the case the child runs. Unset, `child` does nothing.
const CASE: &str = "RETAX_GPU_STOP_CASE";

type Method = unsafe extern "system" fn(*mut c_void) -> u32;

/// The method at `position` of the table that `object` points to.
fn method(object: *mut c_void, position: usize) -> Method {
    // SAFETY: the object begins with the pointer to its table of 512 methods.
    let table = unsafe { object.cast::<*const [usize; 512]>().read() };
    // SAFETY: that table is a static array.
    let table = unsafe { &*table };
    // SAFETY: every entry takes the object first; the entries called here return a count or never return.
    unsafe { std::mem::transmute::<usize, Method>(table[position]) }
}

fn create(riid: *const GUID) -> *mut c_void {
    let mut device = null_mut();
    // SAFETY: `riid` is null or points to an interface ID, and `device` is a local.
    let result = unsafe { create_device(DeviceChoice::Software, riid, &raw mut device) };
    assert_eq!(result.0, 0);
    assert!(!device.is_null());
    device
}

/// Makes a device for `riid` and gives it back. In a child, a stop means the interface is not accepted.
fn accept(riid: *const GUID) {
    let device = create(riid);
    // SAFETY: the test's only reference; `device` is not used again.
    assert_eq!(unsafe { method(device, 2)(device) }, 0);
}

/// The address retax answers the import of `name` with.
fn stand_in(name: &str) -> *const () {
    let (_, address) = functions()
        .into_iter()
        .find(|(function, _)| *function == name)
        .expect("retax answers this name");
    std::ptr::with_exposed_provenance(address)
}

/// The start of a device object that retax made, and the PC device it owns. It mirrors the crate's
/// `Wrapped<ID3D12Device>`, which these tests cannot name.
#[allow(
    dead_code,
    reason = "only cast to, never built: a live device object is read through the cast"
)]
#[repr(C)]
struct DeviceObject {
    _table: *const c_void,
    _refs: AtomicU32,
    _free: *const c_void,
    pc: ID3D12Device,
}

/// The LUID of the adapter that the PC device behind `device` was created on.
fn pc_luid(device: *mut c_void) -> LUID {
    // SAFETY: `device` is a live object that retax made as a device, so it begins with a `DeviceObject`.
    let pc = unsafe { &(*device.cast::<DeviceObject>()).pc };
    // SAFETY: `pc` is a live device.
    unsafe { pc.GetAdapterLuid() }
}

/// The LUID of the first graphics card with vendor 0x1002 that is not a software device. The loop is the test's own,
/// so the code under test does not decide what is expected; `None` when there is none.
fn first_amd_card_luid() -> Option<LUID> {
    // SAFETY: the call has no pointer arguments; the binding owns the factory it returns.
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }
        .expect("the DXGI factory is made");
    for index in 0..u32::MAX {
        // SAFETY: any index may be asked for; one past the last adapter gives `DXGI_ERROR_NOT_FOUND`.
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => return None,
            Err(error) => panic!("listing the adapters failed: {error}"),
        };
        // SAFETY: `adapter` is a live adapter.
        let description = unsafe { adapter.GetDesc1() }.expect("the adapter's description is read");
        // The vendor ID is written here, not taken from the crate.
        if description.VendorId == 0x1002
            && (description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned()) == 0
        {
            return Some(description.AdapterLuid);
        }
    }
    None
}

fn print_and_exit_with_5(message: &str) -> ! {
    let _ = writeln!(io::stderr(), "hook: {message}");
    process::exit(5);
}

#[test]
fn child() {
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    match case.as_str() {
        "position 17" | "position 511" | "position 17 with a hook" => {
            if case.ends_with("with a hook") {
                set_stop_hook(print_and_exit_with_5);
            }
            let device = create(&ID3D12Device::IID);
            let position = if case == "position 511" { 511 } else { 17 };
            // SAFETY: `device` is the live object.
            unsafe { method(device, position)(device) };
        }
        "object retax did not make" => {
            let device = create(&ID3D12Device::IID);
            let mut foreign = [0_usize; 1];
            // SAFETY: `foreign` begins with a readable pointer, which is all a stop reads.
            unsafe { method(device, 17)(foreign.as_mut_ptr().cast()) };
        }
        "unknown interface" => {
            create(&ID3D12Fence::IID);
        }
        "no interface" => {
            create(null());
        }
        "accepts ID3D12Device" => accept(&ID3D12Device::IID),
        "accepts ID3D12Device11" => accept(&ID3D12Device11::IID),
        "serialize" => {
            let address = stand_in("D3D12SerializeVersionedRootSignature");
            // SAFETY: the stand-in stops without reading any argument, so it can be called without them.
            let serialize = unsafe {
                std::mem::transmute::<*const (), extern "system" fn() -> HRESULT>(address)
            };
            let _ = serialize();
        }
        other => panic!("unknown case {other}"),
    }
}

/// Runs `child` for `case` and gives its exit code and stderr.
fn run_child(case: &str) -> (Option<i32>, String) {
    let output = Command::new(std::env::current_exe().expect("the path of this test binary"))
        .args(["child", "--exact", "--nocapture"])
        .env(CASE, case)
        .output()
        .expect("the test binary runs");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Checks that the child of `case` was stopped with the default exit code, saying `message`.
fn assert_stops(case: &str, message: &str) {
    let (code, stderr) = run_child(case);
    assert_eq!(code, Some(4), "{stderr}");
    assert!(stderr.contains(message), "{stderr}");
}

/// Checks that the child of `case` ran to its end, so that nothing stopped it.
fn assert_passes(case: &str) {
    let (code, stderr) = run_child(case);
    assert_eq!(code, Some(0), "{case}: {stderr}");
}

#[test]
fn a_method_that_is_not_implemented_stops_with_its_position() {
    assert_stops(
        "position 17",
        "error: device method 17 is not implemented\n",
    );
}

#[test]
fn the_last_position_of_the_table_stops_too() {
    assert_stops(
        "position 511",
        "error: device method 511 is not implemented\n",
    );
}

#[test]
fn a_method_called_on_a_foreign_object_stops() {
    assert_stops(
        "object retax did not make",
        "error: method 17 was called on an object retax did not make\n",
    );
}

#[test]
fn a_stop_calls_the_hook_when_one_is_set() {
    let (code, stderr) = run_child("position 17 with a hook");
    assert_eq!(code, Some(5), "{stderr}");
    assert_eq!(stderr, "hook: device method 17 is not implemented\n");
}

#[test]
fn an_unknown_interface_stops() {
    // The ID of `ID3D12Fence` in `d3d12.h`.
    assert_stops(
        "unknown interface",
        "error: D3D12XboxCreateDevice was asked for interface 0A753DCF-C4D8-4B91-ADF6-BE5A60D95A76, which retax does not make\n",
    );
}

#[test]
fn a_null_interface_stops() {
    assert_stops(
        "no interface",
        "error: D3D12XboxCreateDevice was asked for interface (null), which retax does not make\n",
    );
}

#[test]
fn both_device_interfaces_are_accepted() {
    assert_passes("accepts ID3D12Device");
    assert_passes("accepts ID3D12Device11");
}

#[test]
fn serializing_a_root_signature_stops_for_now() {
    assert_stops(
        "serialize",
        "error: D3D12SerializeVersionedRootSignature is not implemented
",
    );
}

/// This process never calls `set_device_choice`.
#[test]
fn the_console_call_wants_an_amd_card_when_no_choice_was_set() {
    type CreateDevice = unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT;
    // SAFETY: that name's address is a function of this type.
    let create_device = unsafe {
        std::mem::transmute::<*const (), CreateDevice>(stand_in("D3D12XboxCreateDevice"))
    };

    let mut device = null_mut();
    // SAFETY: the unused arguments may be null, and the others point to locals of the right types.
    let result = unsafe { create_device(null_mut(), null(), &ID3D12Device::IID, &raw mut device) };
    if let Some(luid) = first_amd_card_luid() {
        assert_eq!(result.0, 0);
        assert_eq!(pc_luid(device), luid);
        assert!(amd_adapter_present());
        // SAFETY: the last reference; `device` is not used again.
        assert_eq!(unsafe { method(device, 2)(device) }, 0);
    } else {
        assert_eq!(result, DXGI_ERROR_NOT_FOUND);
        assert!(!amd_adapter_present());
    }
}
