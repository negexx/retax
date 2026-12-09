//! A stop ends the process, so the tests of stops run this test binary again as a child and read how it ended.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helpers fail loudly, as test functions do"
)]

use std::ffi::c_void;
use std::io::{self, Write};
use std::process::{self, Command};
use std::ptr::{null, null_mut};

use retax_gpu::{DeviceChoice, amd_adapter_present, create_device, functions, set_stop_hook};
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Device11, ID3D12Fence};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_NOT_FOUND;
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

/// The address retax answers the import of `name` with.
fn stand_in(name: &str) -> *const () {
    let (_, address) = functions()
        .into_iter()
        .find(|(function, _)| *function == name)
        .expect("retax answers this name");
    std::ptr::with_exposed_provenance(address)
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
    for riid in [ID3D12Device::IID, ID3D12Device11::IID] {
        let device = create(&raw const riid);
        // SAFETY: the test's only reference; `device` is not used again.
        assert_eq!(unsafe { method(device, 2)(device) }, 0);
    }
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
    if amd_adapter_present() {
        assert_eq!(result.0, 0);
        // SAFETY: the last reference; `device` is not used again.
        assert_eq!(unsafe { method(device, 2)(device) }, 0);
    } else {
        assert_eq!(result, DXGI_ERROR_NOT_FOUND);
    }
}
