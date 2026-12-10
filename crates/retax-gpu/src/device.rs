//! The console's device creation, made on a PC Direct3D 12 device.

use std::ffi::c_void;
use std::io::{self, Write};
use std::ptr::{self, null, null_mut};
use std::sync::OnceLock;

use windows::Win32::Foundation::{S_FALSE, S_OK};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_CLEAR_VALUE, D3D12_COMMAND_LIST_TYPE, D3D12_COMMAND_QUEUE_DESC,
    D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_DESCRIPTOR_HEAP_DESC, D3D12_FENCE_FLAGS,
    D3D12_GRAPHICS_PIPELINE_STATE_DESC, D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES,
    D3D12_RENDER_TARGET_VIEW_DESC, D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATES, D3D12CreateDevice,
    ID3D12CommandAllocator, ID3D12CommandQueue, ID3D12DescriptorHeap, ID3D12Device, ID3D12Device11,
    ID3D12Fence, ID3D12GraphicsCommandList, ID3D12PipelineState, ID3D12Resource,
    ID3D12RootSignature,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIFactory4,
};
use windows::core::{GUID, HRESULT, Interface};

use crate::kind::Kind;
use crate::list;
use crate::object::{self, Table};
use crate::pipeline::d3d12_serialize_versioned_root_signature;
use crate::{AdapterInfo, DeviceChoice, NO_AMD_CARD, pick_amd};

/// The DLL the console's graphics functions are imported from.
pub const LIBRARY: &str = "d3d12_xs.dll";

/// The device that `D3D12XboxCreateDevice` creates.
static CHOICE: OnceLock<DeviceChoice> = OnceLock::new();

pub(crate) static DEVICE_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
    (8, create_command_queue as *const ()),
    (9, create_command_allocator as *const ()),
    (10, create_graphics_pipeline_state as *const ()),
    (12, create_command_list as *const ()),
    (14, create_descriptor_heap as *const ()),
    (16, create_root_signature as *const ()),
    (20, create_render_target_view as *const ()),
    (27, create_committed_resource as *const ()),
    (36, create_fence as *const ()),
]);

/// The functions of `LIBRARY` that retax answers: each name with the address of its stand-in.
#[must_use]
pub fn functions() -> Vec<(&'static str, usize)> {
    vec![
        (
            "D3D12XboxCreateDevice",
            d3d12_xbox_create_device as *const () as usize,
        ),
        (
            "D3D12SerializeVersionedRootSignature",
            d3d12_serialize_versioned_root_signature as *const () as usize,
        ),
    ]
}

/// Sets the device that `D3D12XboxCreateDevice` creates. Without a call it is the AMD card. The first call wins.
pub fn set_device_choice(choice: DeviceChoice) {
    // A later call is ignored, as documented.
    let _ = CHOICE.set(choice);
}

/// Whether there is an AMD graphics card that retax can use. It returns false when the adapters cannot be listed.
#[must_use]
pub fn amd_adapter_present() -> bool {
    factory()
        .and_then(|factory| amd_adapter(&factory))
        .is_ok_and(|adapter| adapter.is_some())
}

/// The console's device creation.
///
/// Source: observed: four arguments, the third the interface ID, the fourth the result.
///
/// # Safety
///
/// `riid` and `device` are as `create_device` asks. The other two arguments are not read.
unsafe extern "system" fn d3d12_xbox_create_device(
    _adapter: *mut c_void,
    _parameters: *const c_void,
    riid: *const GUID,
    device: *mut *mut c_void,
) -> HRESULT {
    let choice = CHOICE.get().copied().unwrap_or(DeviceChoice::Amd);
    // SAFETY: the program passes the pointers its own call to the console function would take.
    unsafe { create_device(choice, riid, device) }
}

/// A DXGI factory, which lists the graphics adapters.
fn factory() -> windows::core::Result<IDXGIFactory4> {
    // SAFETY: the call has no pointer arguments of ours; the binding owns the factory it returns.
    unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }
}

/// The first AMD graphics card, if there is one.
fn amd_adapter(factory: &IDXGIFactory4) -> windows::core::Result<Option<IDXGIAdapter1>> {
    let mut adapters = Vec::new();
    let mut infos = Vec::new();
    for index in 0..u32::MAX {
        // SAFETY: any index may be asked for; one past the last adapter gives `DXGI_ERROR_NOT_FOUND`.
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => return Err(error),
        };
        // SAFETY: `adapter` is a live adapter, and the binding gives the structure to write to.
        let description = unsafe { adapter.GetDesc1() }?;
        infos.push(AdapterInfo {
            vendor_id: description.VendorId,
            software: description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned() != 0,
        });
        adapters.push(adapter);
    }
    Ok(pick_amd(&infos).and_then(|index| adapters.into_iter().nth(index)))
}

/// The PC device on the adapter `choice` asks for; `None` when there is no such adapter.
fn pc_device(choice: DeviceChoice) -> windows::core::Result<Option<ID3D12Device>> {
    let factory = factory()?;
    let adapter = match choice {
        DeviceChoice::Amd => amd_adapter(&factory)?,
        // SAFETY: the factory is live; the binding passes the interface ID that matches the type asked for.
        DeviceChoice::Software => Some(unsafe { factory.EnumWarpAdapter::<IDXGIAdapter1>() }?),
    };
    let Some(adapter) = adapter else {
        return Ok(None);
    };
    let mut device = None;
    // SAFETY: `adapter` is a live adapter, and `device` is a local the binding writes the new device to.
    unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &raw mut device) }?;
    Ok(device)
}

/// Creates a Direct3D 12 device and writes retax's own object for it to `device`.
///
/// `riid` is only checked, because the object is the same whichever interface was asked for; an interface retax does
/// not make stops the run. As on the PC, a null `device` creates nothing and gives `S_FALSE` if a device could be
/// created.
///
/// # Safety
///
/// `riid` must be null or point to a `GUID`, and `device` must be null or valid for writing a pointer.
pub unsafe fn create_device(
    choice: DeviceChoice,
    riid: *const GUID,
    device: *mut *mut c_void,
) -> HRESULT {
    let accepted = [ID3D12Device::IID, ID3D12Device11::IID];
    // SAFETY: the caller gives a null `riid` or one that points to a `GUID`.
    unsafe { object::check_interface(riid, &accepted, "D3D12XboxCreateDevice") };
    match pc_device(choice) {
        // Only a missing AMD card gives no device: a successful `D3D12CreateDevice` always gives one.
        Ok(None) => {
            // Not `eprintln!`, which panics when stderr cannot be written.
            let _ = writeln!(io::stderr(), "error: {NO_AMD_CARD}");
            DXGI_ERROR_NOT_FOUND
        }
        Ok(Some(_)) if device.is_null() => S_FALSE,
        Ok(Some(pc)) => {
            // SAFETY: `device` is not null, so the caller says it is valid for writing.
            unsafe { device.write(object::wrap(Kind::Device, pc)) };
            S_OK
        }
        Err(error) => {
            let result = error.code();
            // Not `eprintln!`, which panics when stderr cannot be written.
            let _ = writeln!(
                io::stderr(),
                "error: cannot create the graphics device: {result}"
            );
            result
        }
    }
}

/// Makes an object of `kind` with `create`, which calls the PC method for the interface ID it gets, and writes retax's
/// own object to `object`. A null `object` is passed to the PC as it is, and nothing is wrapped. An interface other
/// than `T` stops the run.
///
/// # Safety
///
/// `riid` must be null or point to a `GUID`, and `object` must be null or valid for writing a pointer. `create` must
/// either leave the pointer it gets or, with success, write a new reference to a `T` there.
unsafe fn make<T: Interface>(
    kind: Kind,
    method: &str,
    riid: *const GUID,
    object: *mut *mut c_void,
    create: impl FnOnce(*const GUID, *mut *mut c_void) -> HRESULT,
) -> HRESULT {
    // SAFETY: the caller gives a null `riid` or one that points to a `GUID`.
    unsafe { object::check_interface(riid, &[T::IID], method) };
    if object.is_null() {
        return create(&T::IID, null_mut());
    }
    let mut pc = null_mut();
    let result = create(&T::IID, &raw mut pc);
    if result.is_ok() && !pc.is_null() {
        // SAFETY: the caller says that this is a new reference to a `T`, which is owned from here on.
        let pc = unsafe { T::from_raw(pc) };
        // SAFETY: `object` is not null, so the caller says it is valid for writing.
        unsafe { object.write(object::wrap(kind, pc)) };
    }
    result
}

/// The PC device behind `this`.
///
/// # Safety
///
/// As `object::pc_of`.
unsafe fn pc_of_device<'a>(this: *mut c_void, method: &str) -> &'a ID3D12Device {
    // SAFETY: the caller keeps the contract, and a device wraps an `ID3D12Device`.
    unsafe { object::this_of(this, Kind::Device, method) }
}

/// Source: observed: the PC position, and a queue description laid out as on the PC.
///
/// # Safety
///
/// `this` is an object retax made, and the other arguments are as the PC method asks.
unsafe extern "system" fn create_command_queue(
    this: *mut c_void,
    desc: *const D3D12_COMMAND_QUEUE_DESC,
    riid: *const GUID,
    queue: *mut *mut c_void,
) -> HRESULT {
    const METHOD: &str = "device method 8";
    // SAFETY: the program passes the object it calls the method on.
    let device = unsafe { pc_of_device(this, METHOD) };
    let create = |riid: *const GUID, out: *mut *mut c_void| {
        let call = Interface::vtable(device).CreateCommandQueue;
        // SAFETY: `device` is live, and the other pointers are the program's or `make`'s own.
        unsafe { call(device.as_raw(), desc, riid, out) }
    };
    // SAFETY: `riid` and `queue` are as the PC method asks, and `create` asks the PC for that interface.
    unsafe { make::<ID3D12CommandQueue>(Kind::CommandQueue, METHOD, riid, queue, create) }
}

/// Source: observed: the PC position.
///
/// # Safety
///
/// As `create_command_queue`.
unsafe extern "system" fn create_command_allocator(
    this: *mut c_void,
    kind: D3D12_COMMAND_LIST_TYPE,
    riid: *const GUID,
    allocator: *mut *mut c_void,
) -> HRESULT {
    const METHOD: &str = "device method 9";
    // SAFETY: the program passes the object it calls the method on.
    let device = unsafe { pc_of_device(this, METHOD) };
    let create = |riid: *const GUID, out: *mut *mut c_void| {
        let call = Interface::vtable(device).CreateCommandAllocator;
        // SAFETY: `device` is live, and the other pointers are `make`'s own.
        unsafe { call(device.as_raw(), kind, riid, out) }
    };
    // SAFETY: `riid` and `allocator` are as the PC method asks, and `create` asks the PC for that interface.
    unsafe {
        make::<ID3D12CommandAllocator>(Kind::CommandAllocator, METHOD, riid, allocator, create)
    }
}

/// The description is copied, so the program's own keeps retax's root signature, and the copy gets the PC's. A null
/// description is passed to the PC as it is.
///
/// Source: assumed from PC `ID3D12Device::CreateGraphicsPipelineState`, position 10.
///
/// # Safety
///
/// `this` is an object retax made, and the other arguments are as the PC method asks, with retax's root signature in
/// the description.
unsafe extern "system" fn create_graphics_pipeline_state(
    this: *mut c_void,
    desc: *const D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    riid: *const GUID,
    pipeline: *mut *mut c_void,
) -> HRESULT {
    const METHOD: &str = "device method 10";
    // SAFETY: the program passes the object it calls the method on.
    let device = unsafe { pc_of_device(this, METHOD) };
    let mut copy = (!desc.is_null()).then(|| {
        // SAFETY: `desc` is not null, so it can be read. The copy owns nothing, and the read does not assume alignment.
        unsafe { desc.read_unaligned() }
    });
    if let Some(copy) = &mut copy {
        // SAFETY: the program filled in the root signature of its description.
        unsafe { list::swap(&mut copy.pRootSignature, Kind::RootSignature, METHOD) };
    }
    let desc = copy.as_ref().map_or(null(), ptr::from_ref);
    let create = |riid: *const GUID, out: *mut *mut c_void| {
        let call = Interface::vtable(device).CreateGraphicsPipelineState;
        // SAFETY: `device` is live, `desc` is the live copy or null, and the other pointers are `make`'s own.
        unsafe { call(device.as_raw(), desc, riid, out) }
    };
    // SAFETY: `riid` and `pipeline` are as the PC method asks, and `create` asks the PC for that interface.
    unsafe { make::<ID3D12PipelineState>(Kind::PipelineState, METHOD, riid, pipeline, create) }
}

/// Source: assumed from PC `ID3D12Device::CreateRootSignature`, position 16.
///
/// # Safety
///
/// As `create_command_queue`.
unsafe extern "system" fn create_root_signature(
    this: *mut c_void,
    node_mask: u32,
    bytes: *const c_void,
    length: usize,
    riid: *const GUID,
    signature: *mut *mut c_void,
) -> HRESULT {
    const METHOD: &str = "device method 16";
    // SAFETY: the program passes the object it calls the method on.
    let device = unsafe { pc_of_device(this, METHOD) };
    let create = |riid: *const GUID, out: *mut *mut c_void| {
        let call = Interface::vtable(device).CreateRootSignature;
        // SAFETY: `device` is live, and the other pointers are the program's or `make`'s own.
        unsafe { call(device.as_raw(), node_mask, bytes, length, riid, out) }
    };
    // SAFETY: `riid` and `signature` are as the PC method asks, and `create` asks the PC for that interface.
    unsafe { make::<ID3D12RootSignature>(Kind::RootSignature, METHOD, riid, signature, create) }
}

/// Source: assumed from PC `ID3D12Device::CreateCommandList`, position 12.
///
/// # Safety
///
/// As `create_command_queue`.
unsafe extern "system" fn create_command_list(
    this: *mut c_void,
    node_mask: u32,
    kind: D3D12_COMMAND_LIST_TYPE,
    allocator: *mut c_void,
    initial_state: *mut c_void,
    riid: *const GUID,
    list: *mut *mut c_void,
) -> HRESULT {
    const METHOD: &str = "device method 12";
    // SAFETY: the program passes the object it calls the method on.
    let device = unsafe { pc_of_device(this, METHOD) };
    // SAFETY: the program passes a command allocator it got from retax, or null.
    let allocator = unsafe {
        object::pc_pointer::<ID3D12CommandAllocator>(allocator, Kind::CommandAllocator, METHOD)
    };
    // SAFETY: the program passes a pipeline state it got from retax, or null.
    let initial_state = unsafe {
        object::pc_pointer::<ID3D12PipelineState>(initial_state, Kind::PipelineState, METHOD)
    };
    let create = |riid: *const GUID, out: *mut *mut c_void| {
        let call = Interface::vtable(device).CreateCommandList;
        // SAFETY: `device` is live, `allocator` is a PC allocator or null, and `initial_state` a PC pipeline state or
        // null, which is allowed.
        unsafe {
            call(
                device.as_raw(),
                node_mask,
                kind,
                allocator,
                initial_state,
                riid,
                out,
            )
        }
    };
    // SAFETY: `riid` and `list` are as the PC method asks, and `create` asks the PC for that interface.
    unsafe { make::<ID3D12GraphicsCommandList>(Kind::CommandList, METHOD, riid, list, create) }
}

/// Source: observed: the PC position, and a heap description laid out as on the PC.
///
/// # Safety
///
/// As `create_command_queue`.
unsafe extern "system" fn create_descriptor_heap(
    this: *mut c_void,
    desc: *const D3D12_DESCRIPTOR_HEAP_DESC,
    riid: *const GUID,
    heap: *mut *mut c_void,
) -> HRESULT {
    const METHOD: &str = "device method 14";
    // SAFETY: the program passes the object it calls the method on.
    let device = unsafe { pc_of_device(this, METHOD) };
    let create = |riid: *const GUID, out: *mut *mut c_void| {
        let call = Interface::vtable(device).CreateDescriptorHeap;
        // SAFETY: `device` is live, and the other pointers are the program's or `make`'s own.
        unsafe { call(device.as_raw(), desc, riid, out) }
    };
    // SAFETY: `riid` and `heap` are as the PC method asks, and `create` asks the PC for that interface.
    unsafe { make::<ID3D12DescriptorHeap>(Kind::DescriptorHeap, METHOD, riid, heap, create) }
}

/// Source: assumed from PC `ID3D12Device::CreateRenderTargetView`, position 20.
///
/// # Safety
///
/// As `create_command_queue`.
unsafe extern "system" fn create_render_target_view(
    this: *mut c_void,
    resource: *mut c_void,
    desc: *const D3D12_RENDER_TARGET_VIEW_DESC,
    view: D3D12_CPU_DESCRIPTOR_HANDLE,
) {
    const METHOD: &str = "device method 20";
    // SAFETY: the program passes the object it calls the method on.
    let device = unsafe { pc_of_device(this, METHOD) };
    // SAFETY: the program passes a resource it got from retax, or null.
    let resource =
        unsafe { object::pc_pointer::<ID3D12Resource>(resource, Kind::Resource, METHOD) };
    let call = Interface::vtable(device).CreateRenderTargetView;
    // SAFETY: `device` is live, `resource` is a PC resource or null, and the rest is as the program passed it.
    unsafe { call(device.as_raw(), resource, desc, view) };
}

/// Source: assumed from PC `ID3D12Device::CreateCommittedResource`, position 27.
///
/// # Safety
///
/// As `create_command_queue`.
unsafe extern "system" fn create_committed_resource(
    this: *mut c_void,
    heap: *const D3D12_HEAP_PROPERTIES,
    heap_flags: D3D12_HEAP_FLAGS,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
    clear_value: *const D3D12_CLEAR_VALUE,
    riid: *const GUID,
    resource: *mut *mut c_void,
) -> HRESULT {
    const METHOD: &str = "device method 27";
    // SAFETY: the program passes the object it calls the method on.
    let device = unsafe { pc_of_device(this, METHOD) };
    let create = |riid: *const GUID, out: *mut *mut c_void| {
        let call = Interface::vtable(device).CreateCommittedResource;
        // SAFETY: `device` is live, and the other pointers are the program's or `make`'s own.
        unsafe {
            call(
                device.as_raw(),
                heap,
                heap_flags,
                desc,
                state,
                clear_value,
                riid,
                out,
            )
        }
    };
    // SAFETY: `riid` and `resource` are as the PC method asks, and `create` asks the PC for that interface.
    unsafe { make::<ID3D12Resource>(Kind::Resource, METHOD, riid, resource, create) }
}

/// Source: assumed from PC `ID3D12Device::CreateFence`, position 36.
///
/// # Safety
///
/// As `create_command_queue`.
unsafe extern "system" fn create_fence(
    this: *mut c_void,
    value: u64,
    flags: D3D12_FENCE_FLAGS,
    riid: *const GUID,
    fence: *mut *mut c_void,
) -> HRESULT {
    const METHOD: &str = "device method 36";
    // SAFETY: the program passes the object it calls the method on.
    let device = unsafe { pc_of_device(this, METHOD) };
    let create = |riid: *const GUID, out: *mut *mut c_void| {
        let call = Interface::vtable(device).CreateFence;
        // SAFETY: `device` is live, and the other pointers are `make`'s own.
        unsafe { call(device.as_raw(), value, flags, riid, out) }
    };
    // SAFETY: `riid` and `fence` are as the PC method asks, and `create` asks the PC for that interface.
    unsafe { make::<ID3D12Fence>(Kind::Fence, METHOD, riid, fence, create) }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Device11};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
        DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIFactory4,
    };
    use windows::core::{GUID, HRESULT, Interface};

    use super::{amd_adapter_present, create_device, factory, functions, set_device_choice};
    use crate::DeviceChoice;
    use crate::object::Wrapped;

    type CreateDevice = unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT;

    type RefMethod = unsafe extern "system" fn(*mut c_void) -> u32;

    /// The method at `position` of the table that `object` points to.
    fn method(object: *mut c_void, position: usize) -> RefMethod {
        // SAFETY: the object begins with the pointer to its table of 512 methods.
        let table = unsafe { object.cast::<*const [usize; 512]>().read() };
        // SAFETY: that table is a static array.
        let table = unsafe { &*table };
        // SAFETY: the positions asked for here are AddRef and Release, which have this signature.
        unsafe { std::mem::transmute::<usize, RefMethod>(table[position]) }
    }

    /// The references the PC object has, counted by taking one and giving it back.
    fn pc_count(pc: &ID3D12Device) -> u32 {
        let vtable = &Interface::vtable(pc).base__.base__;
        // SAFETY: `pc` is a live COM object, and the reference taken is given back below.
        unsafe { (vtable.AddRef)(pc.as_raw()) };
        // SAFETY: gives back the reference taken above.
        unsafe { (vtable.Release)(pc.as_raw()) }
    }

    #[test]
    fn references_taken_and_given_back_by_many_threads_cancel_out() {
        let mut device = null_mut();
        // SAFETY: both pointers are to locals of the right types.
        let result =
            unsafe { create_device(DeviceChoice::Software, &ID3D12Device::IID, &raw mut device) };
        assert_eq!(result.0, 0);
        let (add_ref, release) = (method(device, 1), method(device, 2));

        let address = device.expose_provenance();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(move || {
                    let device = std::ptr::with_exposed_provenance_mut::<c_void>(address);
                    for _ in 0..10_000 {
                        // SAFETY: the test's own reference keeps the object alive.
                        unsafe { add_ref(device) };
                        // SAFETY: gives back the reference taken above.
                        unsafe { release(device) };
                    }
                });
            }
        });

        // SAFETY: the test still holds its one reference.
        assert_eq!(unsafe { add_ref(device) }, 2);
        // SAFETY: gives back the reference taken above.
        assert_eq!(unsafe { release(device) }, 1);
        // SAFETY: the last reference; `device` is not used again.
        assert_eq!(unsafe { release(device) }, 0);
    }

    #[test]
    fn a_null_result_pointer_gives_s_false() {
        // SAFETY: a null result pointer is allowed.
        let result =
            unsafe { create_device(DeviceChoice::Software, &ID3D12Device::IID, null_mut()) };
        assert_eq!(result.0, 1);
    }

    /// Whether the PC device behind `device` is Windows' software device.
    fn is_software(device: *mut c_void) -> bool {
        // SAFETY: `device` is a live object that retax made as a `Wrapped<ID3D12Device>`.
        let pc = unsafe { &(*device.cast::<Wrapped<ID3D12Device>>()).pc };
        let factory = factory().unwrap();
        // SAFETY: the factory is live.
        let warp = unsafe { factory.EnumWarpAdapter::<IDXGIAdapter1>() }.unwrap();
        // SAFETY: `warp` is a live adapter.
        let warp = unsafe { warp.GetDesc1() }.unwrap().AdapterLuid;
        // SAFETY: `pc` is a live device.
        let luid = unsafe { pc.GetAdapterLuid() };
        luid == warp
    }

    /// The LUID of the adapter that the PC device behind `device` was created on.
    fn pc_luid(device: *mut c_void) -> LUID {
        // SAFETY: `device` is a live object that retax made as a `Wrapped<ID3D12Device>`.
        let pc = unsafe { &(*device.cast::<Wrapped<ID3D12Device>>()).pc };
        // SAFETY: `pc` is a live device.
        unsafe { pc.GetAdapterLuid() }
    }

    /// The LUID of the first graphics card with vendor 0x1002 that is not a software device. The loop is the test's
    /// own, so the code under test does not decide what is expected; `None` when there is none.
    fn first_amd_card_luid() -> Option<LUID> {
        // SAFETY: the call has no pointer arguments; the binding owns the factory it returns.
        let factory: IDXGIFactory4 =
            unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.unwrap();
        for index in 0..u32::MAX {
            // SAFETY: any index may be asked for; one past the last adapter gives `DXGI_ERROR_NOT_FOUND`.
            let adapter = match unsafe { factory.EnumAdapters1(index) } {
                Ok(adapter) => adapter,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => return None,
                Err(error) => panic!("listing the adapters failed: {error}"),
            };
            // SAFETY: `adapter` is a live adapter.
            let description = unsafe { adapter.GetDesc1() }.unwrap();
            // The vendor ID is written here, not taken from the crate.
            if description.VendorId == 0x1002
                && (description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned()) == 0
            {
                return Some(description.AdapterLuid);
            }
        }
        None
    }

    #[test]
    fn the_console_call_creates_the_device_that_was_chosen_first() {
        set_device_choice(DeviceChoice::Software);
        set_device_choice(DeviceChoice::Amd);
        let (_, address) = functions()
            .into_iter()
            .find(|(name, _)| *name == "D3D12XboxCreateDevice")
            .unwrap();
        // SAFETY: that name's address is a function of this type.
        let stand_in = unsafe {
            std::mem::transmute::<*const (), CreateDevice>(std::ptr::with_exposed_provenance(
                address,
            ))
        };

        let mut device = null_mut();
        // SAFETY: the unused arguments may be null, and the others point to locals of the right types.
        let result = unsafe {
            stand_in(
                null_mut(),
                std::ptr::null(),
                &ID3D12Device11::IID,
                &raw mut device,
            )
        };
        assert_eq!(result.0, 0);
        assert!(is_software(device));
        // SAFETY: the last reference; `device` is not used again.
        assert_eq!(unsafe { method(device, 2)(device) }, 0);
    }

    #[test]
    fn only_an_amd_card_is_used_when_the_software_device_is_not_asked_for() {
        let mut device = null_mut();
        // SAFETY: both pointers are to locals of the right types.
        let result =
            unsafe { create_device(DeviceChoice::Amd, &ID3D12Device::IID, &raw mut device) };
        if let Some(luid) = first_amd_card_luid() {
            assert_eq!(result.0, 0);
            assert_eq!(pc_luid(device), luid);
            assert!(amd_adapter_present());
            // SAFETY: the last reference; `device` is not used again.
            assert_eq!(unsafe { method(device, 2)(device) }, 0);
        } else {
            assert_eq!(result, DXGI_ERROR_NOT_FOUND);
            assert!(device.is_null());
            assert!(!amd_adapter_present());
        }
    }

    #[test]
    fn a_device_counts_its_references_and_releases_the_pc_device() {
        let mut device = null_mut();
        // SAFETY: both pointers are to locals of the right types.
        let result = unsafe {
            create_device(
                DeviceChoice::Software,
                &ID3D12Device11::IID,
                &raw mut device,
            )
        };
        assert_eq!(result.0, 0);
        assert!(!device.is_null());

        // SAFETY: `create_device` made this object as a `Wrapped<ID3D12Device>`, and it is still alive.
        let pc = unsafe { &(*device.cast::<Wrapped<ID3D12Device>>()).pc }.clone();
        let before = pc_count(&pc);

        // SAFETY: `device` is the live object.
        assert_eq!(unsafe { method(device, 1)(device) }, 2);
        // SAFETY: as above.
        assert_eq!(unsafe { method(device, 2)(device) }, 1);
        assert_eq!(pc_count(&pc), before);
        // SAFETY: the last reference; `device` is not used again.
        assert_eq!(unsafe { method(device, 2)(device) }, 0);
        assert_eq!(pc_count(&pc), before - 1);
    }
}
