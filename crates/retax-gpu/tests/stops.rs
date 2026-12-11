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
use std::mem::ManuallyDrop;
use std::process::{self, Command};
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicU32;

use retax_gpu::{DeviceChoice, amd_adapter_present, create_device, functions, set_stop_hook};
use windows::Win32::Foundation::{LUID, S_OK};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_QUEUE_DESC,
    D3D12_COMMAND_QUEUE_FLAG_NONE, D3D12_FENCE_FLAG_NONE, D3D12_FENCE_FLAGS,
    D3D12_GRAPHICS_PIPELINE_STATE_DESC, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE,
    D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_ALIASING_BARRIER, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_TYPE, D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
    D3D12_RESOURCE_BARRIER_TYPE_UAV, D3D12_RESOURCE_UAV_BARRIER, ID3D12CommandAllocator,
    ID3D12CommandQueue, ID3D12Device, ID3D12Device11, ID3D12Fence, ID3D12GraphicsCommandList,
    ID3D12PipelineState, ID3D12Resource, ID3D12RootSignature,
};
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

/// The method at `position` of the table that `object` points to, with the signature `F`.
///
/// # Safety
///
/// `object` must be a live object that retax made, and `F` the signature of its method at `position`.
unsafe fn method_as<F: Copy>(object: *mut c_void, position: usize) -> F {
    // SAFETY: the object begins with the pointer to its table of 512 methods.
    let table = unsafe { object.cast::<*const [usize; 512]>().read() };
    // SAFETY: that table is a static array.
    let table = unsafe { &*table };
    // SAFETY: the caller gives the signature of that method, which is the size of an address.
    unsafe { std::mem::transmute_copy(&table[position]) }
}

type CreateFence = unsafe extern "system" fn(
    *mut c_void,
    u64,
    D3D12_FENCE_FLAGS,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

/// Asks `device` for a fence with the interface `riid`.
fn create_fence(device: *mut c_void, riid: *const GUID) -> *mut c_void {
    let mut fence = null_mut();
    // SAFETY: position 36 of a device is `CreateFence`.
    let create: CreateFence = unsafe { method_as(device, 36) };
    // SAFETY: the device is live, `riid` points to an interface ID, and `fence` is a local.
    let result = unsafe { create(device, 0, D3D12_FENCE_FLAG_NONE, riid, &raw mut fence) };
    assert_eq!(result.0, 0);
    fence
}

/// Asks `device` for a command list that starts with `pipeline` set.
fn create_list(device: *mut c_void, pipeline: *mut c_void) -> *mut c_void {
    let mut allocator = null_mut();
    // SAFETY: position 9 of a device is `CreateCommandAllocator`.
    let create_allocator: unsafe extern "system" fn(
        *mut c_void,
        D3D12_COMMAND_LIST_TYPE,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT = unsafe { method_as(device, 9) };
    // SAFETY: the device is live, and the pointers live across the call.
    let result = unsafe {
        create_allocator(
            device,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            &ID3D12CommandAllocator::IID,
            &raw mut allocator,
        )
    };
    assert_eq!(result.0, 0);

    let mut list = null_mut();
    // SAFETY: position 12 of a device is `CreateCommandList`.
    let create: unsafe extern "system" fn(
        *mut c_void,
        u32,
        D3D12_COMMAND_LIST_TYPE,
        *mut c_void,
        *mut c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT = unsafe { method_as(device, 12) };
    // SAFETY: the device and the allocator are live, and the pointers live across the call.
    let result = unsafe {
        create(
            device,
            0,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            allocator,
            pipeline,
            &ID3D12GraphicsCommandList::IID,
            &raw mut list,
        )
    };
    assert_eq!(result.0, 0);
    list
}

/// Asks `device` for a direct command queue.
fn create_queue(device: *mut c_void) -> *mut c_void {
    let desc = D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
        Priority: 0,
        Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
        NodeMask: 0,
    };
    let mut queue = null_mut();
    // SAFETY: position 8 of a device is `CreateCommandQueue`.
    let create: unsafe extern "system" fn(
        *mut c_void,
        *const D3D12_COMMAND_QUEUE_DESC,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT = unsafe { method_as(device, 8) };
    // SAFETY: the device is live, and the description and the place for the queue live across the call.
    let result = unsafe {
        create(
            device,
            &raw const desc,
            &ID3D12CommandQueue::IID,
            &raw mut queue,
        )
    };
    assert_eq!(result.0, 0);
    queue
}

/// A retax object in the place where a PC structure holds a resource, as a program fills it in.
fn as_resource(object: *mut c_void) -> ManuallyDrop<Option<ID3D12Resource>> {
    // SAFETY: both are one pointer wide, and the value is never used as an interface nor dropped.
    unsafe { std::mem::transmute(object) }
}

/// A retax object in the place where a PC structure holds a root signature, as a program fills it in.
fn as_root_signature(object: *mut c_void) -> ManuallyDrop<Option<ID3D12RootSignature>> {
    // SAFETY: both are one pointer wide, and the value is never used as an interface nor dropped.
    unsafe { std::mem::transmute(object) }
}

/// Records `barrier` in `list`.
fn record(list: *mut c_void, barrier: &D3D12_RESOURCE_BARRIER) {
    // SAFETY: position 26 of a command list is `ResourceBarrier`.
    let record: unsafe extern "system" fn(*mut c_void, u32, *const D3D12_RESOURCE_BARRIER) =
        unsafe { method_as(list, 26) };
    // SAFETY: the list is open, and the one barrier lives across the call.
    unsafe { record(list, 1, barrier) };
}

/// Records one barrier of the type `kind` whose resource is `object`.
fn record_barrier(list: *mut c_void, kind: D3D12_RESOURCE_BARRIER_TYPE, object: *mut c_void) {
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: kind,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: as_resource(object),
            }),
        },
        ..Default::default()
    };
    record(list, &barrier);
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

/// Calls the `D3D12ConfigureVirtualMemoryX` stand-in with the address of `settings`, or with null for `None`.
fn configure(settings: Option<&[u8; 32]>) -> HRESULT {
    // SAFETY: that name's address is a function of this type.
    let configure: unsafe extern "system" fn(*const c_void) -> HRESULT =
        unsafe { std::mem::transmute(stand_in("D3D12ConfigureVirtualMemoryX")) };
    let address = settings.map_or(null(), |settings| settings.as_ptr().cast());
    // SAFETY: the address is null, which the stand-in checks for, or that of 32 bytes that live across the call.
    unsafe { configure(address) }
}

fn print_and_exit_with_5(message: &str) -> ! {
    let _ = writeln!(io::stderr(), "hook: {message}");
    process::exit(5);
}

fn panic_in_hook(message: &str) -> ! {
    panic!("the hook panics on: {message}");
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "each case is one arm of this match, so the match is long by design"
)]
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
            // SAFETY: position 17 of a device is a stop, which takes two pointers and reads them only when they
            // are objects.
            let call: unsafe extern "system" fn(*mut c_void, *mut c_void) =
                unsafe { method_as(device, 17) };
            // SAFETY: `foreign` is a live array of one word. The second argument is given as null, which is not read:
            // a stop reads a pointer only when it is a live object that retax made.
            unsafe { call(foreign.as_mut_ptr().cast(), null_mut()) };
        }
        "a foreign object that starts like a device" => {
            let device = create(&ID3D12Device::IID);
            // SAFETY: the device is live, so its first word is the pointer to its table.
            let table = unsafe { device.cast::<usize>().read() };
            let mut foreign = [table];
            // SAFETY: position 17 of a device is a stop, which takes two pointers and reads them only when they
            // are objects.
            let call: unsafe extern "system" fn(*mut c_void, *mut c_void) =
                unsafe { method_as(device, 17) };
            // SAFETY: `foreign` is a live array of one word that holds a device's table but is not an object retax
            // made. The second argument is given as null, which is not read.
            unsafe { call(foreign.as_mut_ptr().cast(), null_mut()) };
        }
        "a result place first, then the device" => {
            let device = create(&ID3D12Device::IID);
            let mut result = [0_usize; 3];
            // SAFETY: position 25 of a device is `GetResourceAllocationInfo`, which the console calls with the place
            // for its result first and the device second. Only the first two arguments are passed, and the stop
            // reads only the device.
            let call: unsafe extern "system" fn(*mut c_void, *mut c_void) =
                unsafe { method_as(device, 25) };
            // SAFETY: the device is live, and `result` is three words of this test's that a stop does not write.
            unsafe { call(result.as_mut_ptr().cast(), device) };
        }
        "unknown interface" => {
            create(&ID3D12Fence::IID);
        }
        "no interface" => {
            create(null());
        }
        "accepts ID3D12Device" => accept(&ID3D12Device::IID),
        "accepts ID3D12Device11" => accept(&ID3D12Device11::IID),
        "fence as a pipeline's root signature" => {
            let device = create(&ID3D12Device::IID);
            let fence = create_fence(device, &ID3D12Fence::IID);
            let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: as_root_signature(fence),
                ..Default::default()
            };
            let mut pipeline = null_mut();
            // SAFETY: position 10 of a device is `CreateGraphicsPipelineState`.
            let create: unsafe extern "system" fn(
                *mut c_void,
                *const D3D12_GRAPHICS_PIPELINE_STATE_DESC,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT = unsafe { method_as(device, 10) };
            // SAFETY: the device is live, and the pointers live across the call.
            let _ = unsafe {
                create(
                    device,
                    &raw const desc,
                    &ID3D12PipelineState::IID,
                    &raw mut pipeline,
                )
            };
        }
        "fence as a list's root signature" => {
            let device = create(&ID3D12Device::IID);
            let fence = create_fence(device, &ID3D12Fence::IID);
            let list = create_list(device, null_mut());
            // SAFETY: position 30 of a command list is `SetGraphicsRootSignature`.
            let set: unsafe extern "system" fn(*mut c_void, *mut c_void) =
                unsafe { method_as(list, 30) };
            // SAFETY: the list is open, and the object passed is checked before it is used.
            unsafe { set(list, fence) };
        }
        "fence as a barrier's resource" => {
            let device = create(&ID3D12Device::IID);
            let fence = create_fence(device, &ID3D12Fence::IID);
            let list = create_list(device, null_mut());
            record_barrier(list, D3D12_RESOURCE_BARRIER_TYPE_UAV, fence);
        }
        "fence as an aliasing barrier's second resource" => {
            let device = create(&ID3D12Device::IID);
            let fence = create_fence(device, &ID3D12Fence::IID);
            let list = create_list(device, null_mut());
            let barrier = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Aliasing: ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                        pResourceBefore: as_resource(null_mut()),
                        pResourceAfter: as_resource(fence),
                    }),
                },
                ..Default::default()
            };
            record(list, &barrier);
        }
        "fence as an aliasing barrier's first resource" => {
            let device = create(&ID3D12Device::IID);
            let fence = create_fence(device, &ID3D12Fence::IID);
            let list = create_list(device, null_mut());
            let barrier = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Aliasing: ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                        pResourceBefore: as_resource(fence),
                        pResourceAfter: as_resource(null_mut()),
                    }),
                },
                ..Default::default()
            };
            record(list, &barrier);
        }
        "null barrier array" => {
            let device = create(&ID3D12Device::IID);
            let list = create_list(device, null_mut());
            // SAFETY: position 26 of a command list is `ResourceBarrier`.
            let record: unsafe extern "system" fn(*mut c_void, u32, *const D3D12_RESOURCE_BARRIER) =
                unsafe { method_as(list, 26) };
            // SAFETY: the array is null, which the method accepts; with a count of one it stops before reading it.
            unsafe { record(list, 1, null()) };
        }
        "huge barrier count" => {
            let device = create(&ID3D12Device::IID);
            let list = create_list(device, null_mut());
            let barrier = D3D12_RESOURCE_BARRIER::default();
            // SAFETY: position 26 of a command list is `ResourceBarrier`.
            let record: unsafe extern "system" fn(*mut c_void, u32, *const D3D12_RESOURCE_BARRIER) =
                unsafe { method_as(list, 26) };
            // SAFETY: outside the documented contract on purpose: the count is above the limit, so the method stops
            // before it reads the array, and the one barrier is all that exists.
            unsafe { record(list, u32::MAX, &raw const barrier) };
        }
        "null command list array" => {
            let device = create(&ID3D12Device::IID);
            let queue = create_queue(device);
            // SAFETY: position 10 of a queue is `ExecuteCommandLists`.
            let execute: unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void) =
                unsafe { method_as(queue, 10) };
            // SAFETY: the array is null, which the method accepts; with a count of one it stops before reading it.
            unsafe { execute(queue, 1, null()) };
        }
        "unknown barrier type" => {
            let device = create(&ID3D12Device::IID);
            let list = create_list(device, null_mut());
            record_barrier(list, D3D12_RESOURCE_BARRIER_TYPE(3), null_mut());
        }
        "unknown fence interface" => {
            let device = create(&ID3D12Device::IID);
            create_fence(device, &ID3D12Resource::IID);
        }
        "initial pipeline state" => {
            let device = create(&ID3D12Device::IID);
            let fence = create_fence(device, &ID3D12Fence::IID);
            create_list(device, fence);
        }
        "fence as a device" => {
            let device = create(&ID3D12Device::IID);
            let fence = create_fence(device, &ID3D12Fence::IID);
            // SAFETY: position 36 of a device is `CreateFence`.
            let create: CreateFence = unsafe { method_as(device, 36) };
            let mut other = null_mut();
            // SAFETY: the object passed first is checked before anything else is done with it.
            let _ = unsafe {
                create(
                    fence,
                    0,
                    D3D12_FENCE_FLAG_NONE,
                    &ID3D12Fence::IID,
                    &raw mut other,
                )
            };
        }
        "fence as the device of a method with a result place" => {
            let device = create(&ID3D12Device::IID);
            let fence = create_fence(device, &ID3D12Fence::IID);
            let mut properties = D3D12_HEAP_PROPERTIES::default();
            // SAFETY: position 26 of a device is `GetCustomHeapProperties`.
            let get: unsafe extern "system" fn(
                *mut D3D12_HEAP_PROPERTIES,
                *mut c_void,
                u32,
                D3D12_HEAP_TYPE,
            ) -> *mut D3D12_HEAP_PROPERTIES = unsafe { method_as(device, 26) };
            // SAFETY: the object passed as the device is checked before anything else is done with it.
            let _ = unsafe { get(&raw mut properties, fence, 1, D3D12_HEAP_TYPE_DEFAULT) };
        }
        "a device first, then a result place" => {
            let device = create(&ID3D12Device::IID);
            let mut properties = D3D12_HEAP_PROPERTIES::default();
            // SAFETY: position 26 of a device is `GetCustomHeapProperties`, in the PC's argument order.
            let get: unsafe extern "system" fn(
                *mut c_void,
                *mut D3D12_HEAP_PROPERTIES,
                u32,
                D3D12_HEAP_TYPE,
            ) -> *mut D3D12_HEAP_PROPERTIES = unsafe { method_as(device, 26) };
            // SAFETY: the object check stops before the PC call, so nothing is written to the device. It reads only
            // the first word of the second argument, which is a live local.
            let _ = unsafe { get(device, &raw mut properties, 1, D3D12_HEAP_TYPE_DEFAULT) };
        }
        "position 17 with a panicking hook" => {
            set_stop_hook(panic_in_hook);
            let device = create(&ID3D12Device::IID);
            // SAFETY: `device` is the live object.
            unsafe { method(device, 17)(device) };
        }
        "configure ok" => {
            let mut settings = [0_u8; 32];
            settings[4..8].fill(0xAB);
            assert_eq!(configure(Some(&settings)), S_OK);
        }
        "configure null" => {
            let _ = configure(None);
        }
        "configure byte" => {
            let mut settings = [0_u8; 32];
            settings[8] = 1;
            let _ = configure(Some(&settings));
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

/// The exit code of an abort on Windows, which `process::abort` gives: `STATUS_STACK_BUFFER_OVERRUN`.
const ABORT_CODE: i32 = -1_073_740_791;

/// Checks that the child of `case` was stopped as a crash: it aborted, after saying `message`.
fn assert_aborts(case: &str, message: &str) {
    let (code, stderr) = run_child(case);
    assert_eq!(code, Some(ABORT_CODE), "{stderr}");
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
fn a_foreign_object_that_starts_like_a_device_stops_as_foreign() {
    assert_stops(
        "a foreign object that starts like a device",
        "error: method 17 was called on an object retax did not make\n",
    );
}

#[test]
fn a_method_given_a_result_place_first_is_named_by_its_object() {
    assert_stops(
        "a result place first, then the device",
        "error: device method 25 is not implemented\n",
    );
}

#[test]
fn a_stop_calls_the_hook_when_one_is_set() {
    let (code, stderr) = run_child("position 17 with a hook");
    assert_eq!(code, Some(5), "{stderr}");
    assert_eq!(stderr, "hook: device method 17 is not implemented\n");
}

#[test]
fn a_stop_whose_hook_panics_prints_and_aborts() {
    assert_aborts(
        "position 17 with a panicking hook",
        "error: device method 17 is not implemented\n",
    );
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
fn a_pipeline_whose_root_signature_retax_did_not_make_stops() {
    assert_stops(
        "fence as a pipeline's root signature",
        "error: device method 10 was passed an object that retax did not make as a root signature\n",
    );
}

#[test]
fn a_list_given_a_root_signature_retax_did_not_make_stops() {
    assert_stops(
        "fence as a list's root signature",
        "error: command list method 30 was passed an object that retax did not make as a root signature\n",
    );
}

#[test]
fn a_barrier_on_an_object_that_is_not_a_resource_stops() {
    assert_stops(
        "fence as a barrier's resource",
        "error: command list method 26 was passed an object that retax did not make as a resource\n",
    );
}

#[test]
fn both_resources_of_an_aliasing_barrier_are_checked() {
    assert_stops(
        "fence as an aliasing barrier's second resource",
        "error: command list method 26 was passed an object that retax did not make as a resource\n",
    );
}

#[test]
fn the_first_resource_of_an_aliasing_barrier_is_checked() {
    assert_stops(
        "fence as an aliasing barrier's first resource",
        "error: command list method 26 was passed an object that retax did not make as a resource\n",
    );
}

#[test]
fn a_barrier_of_an_unknown_type_stops() {
    assert_stops(
        "unknown barrier type",
        "error: command list method 26 was passed a barrier of type 3, which is not implemented\n",
    );
}

#[test]
fn a_null_barrier_array_with_a_count_stops() {
    assert_stops(
        "null barrier array",
        "error: command list method 26 was passed a null array with a count of 1\n",
    );
}

#[test]
fn a_huge_barrier_count_stops_before_allocating() {
    assert_stops(
        "huge barrier count",
        "error: command list method 26 was passed a count of 4294967295, above the limit of 65536\n",
    );
}

#[test]
fn a_null_command_list_array_with_a_count_stops() {
    assert_stops(
        "null command list array",
        "error: command queue method 10 was passed a null array with a count of 1\n",
    );
}

#[test]
fn an_unknown_interface_of_a_new_object_stops() {
    // The ID of `ID3D12Resource` in `d3d12.h`.
    assert_stops(
        "unknown fence interface",
        "error: device method 36 was asked for interface 696442BE-A72E-4059-BC79-5B5C98040FAD, which retax does not make\n",
    );
}

#[test]
fn an_initial_pipeline_state_retax_did_not_make_stops() {
    assert_stops(
        "initial pipeline state",
        "error: device method 12 was passed an object that retax did not make as a pipeline state\n",
    );
}

#[test]
fn a_method_called_on_another_kind_of_object_stops() {
    assert_stops(
        "fence as a device",
        "error: device method 36 was passed an object that retax did not make as a device\n",
    );
}

#[test]
fn a_method_with_a_result_place_checks_the_device_after_it() {
    assert_stops(
        "fence as the device of a method with a result place",
        "error: device method 26 was passed an object that retax did not make as a device\n",
    );
}

#[test]
fn a_method_called_in_the_pc_order_checks_the_device_second() {
    assert_stops(
        "a device first, then a result place",
        "error: device method 26 was passed an object that retax did not make as a device\n",
    );
}

#[test]
fn the_memory_setup_call_succeeds_whatever_its_second_field_holds() {
    assert_passes("configure ok");
}

#[test]
fn a_null_memory_setup_address_stops() {
    assert_stops(
        "configure null",
        "error: D3D12ConfigureVirtualMemoryX was passed a null address
",
    );
}

#[test]
fn a_memory_setup_byte_that_is_not_understood_stops() {
    assert_stops(
        "configure byte",
        "error: D3D12ConfigureVirtualMemoryX: settings byte 8 is 0x1, which retax does not understand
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
