//! The console's device creation, made on a PC Direct3D 12 device.

use std::ffi::c_void;
use std::io::{self, Write};
use std::ptr::{self, null, null_mut};
use std::sync::OnceLock;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::{S_FALSE, S_OK};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_CLEAR_VALUE, D3D12_COMMAND_LIST_TYPE, D3D12_COMMAND_QUEUE_DESC,
    D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_DESCRIPTOR_HEAP_DESC, D3D12_FENCE_FLAGS,
    D3D12_GRAPHICS_PIPELINE_STATE_DESC, D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE,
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
use crate::memory;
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
    (26, get_custom_heap_properties as *const ()),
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
        (
            "D3D12ConfigureVirtualMemoryX",
            memory::configure_virtual_memory as *const () as usize,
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

/// How many `D3D12CreateDevice` calls `pc_device` has made. Only test builds count them.
#[cfg(test)]
static PC_CREATE_CALLS: AtomicUsize = AtomicUsize::new(0);

/// How many of those calls had a null output pointer, so that the PC had nothing to write a device to.
#[cfg(test)]
static PC_CREATE_NULL_OUTPUTS: AtomicUsize = AtomicUsize::new(0);

/// Makes the PC device on the adapter `choice` asks for, and writes it to `out` when `out` is given.
/// `Ok(false)` when there is no such adapter, so no device is made.
fn pc_device(
    choice: DeviceChoice,
    out: Option<&mut Option<ID3D12Device>>,
) -> windows::core::Result<bool> {
    let factory = factory()?;
    let adapter = match choice {
        DeviceChoice::Amd => amd_adapter(&factory)?,
        // SAFETY: the factory is live; the binding passes the interface ID that matches the type asked for.
        DeviceChoice::Software => Some(unsafe { factory.EnumWarpAdapter::<IDXGIAdapter1>() }?),
    };
    let Some(adapter) = adapter else {
        return Ok(false);
    };
    let out = match out {
        Some(device) => &raw mut *device,
        None => null_mut(),
    };
    #[cfg(test)]
    {
        PC_CREATE_CALLS.fetch_add(1, Ordering::SeqCst);
        if out.is_null() {
            PC_CREATE_NULL_OUTPUTS.fetch_add(1, Ordering::SeqCst);
        }
    }
    // SAFETY: `adapter` is a live adapter, and `out` is null or points to a live `Option` the binding writes to.
    unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, out) }?;
    Ok(true)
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
    let mut pc = None;
    // A null `device` only asks whether a device can be made, so the PC is given no pointer to write one to.
    match pc_device(choice, (!device.is_null()).then_some(&mut pc)) {
        // Only a missing AMD card gives no device: a successful `D3D12CreateDevice` always gives one.
        Ok(false) => {
            // Not `eprintln!`, which panics when stderr cannot be written.
            let _ = writeln!(io::stderr(), "error: {NO_AMD_CARD}");
            DXGI_ERROR_NOT_FOUND
        }
        Ok(true) => match pc {
            Some(pc) => {
                // SAFETY: `device` is not null, so the caller says it is valid for writing.
                unsafe { device.write(object::wrap(Kind::Device, pc)) };
                S_OK
            }
            // Nothing was written: the PC was only asked, and it would have made a device.
            None => S_FALSE,
        },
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

/// Source: observed: the PC position; the place for the result comes first and the device second, the console's plain C
/// rule for a result larger than 8 bytes. The structure is assumed to be laid out as on the PC.
///
/// # Safety
///
/// `this` is an object retax made, and `out` is valid for writing a `D3D12_HEAP_PROPERTIES`; a null `out` goes to
/// the PC unchanged and fails there.
unsafe extern "system" fn get_custom_heap_properties(
    out: *mut D3D12_HEAP_PROPERTIES,
    this: *mut c_void,
    node_mask: u32,
    heap_type: D3D12_HEAP_TYPE,
) -> *mut D3D12_HEAP_PROPERTIES {
    const METHOD: &str = "device method 26";
    // SAFETY: the program passes the object it calls the method on. It is checked before `out` goes anywhere.
    let device = unsafe { pc_of_device(this, METHOD) };
    let call = Interface::vtable(device).GetCustomHeapProperties;
    // SAFETY: `device` is live, and `out` is the program's, which only the PC method writes to.
    unsafe { call(device.as_raw(), out, node_mask, heap_type) };
    out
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
    use std::mem::ManuallyDrop;
    use std::ptr::null_mut;

    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::Win32::Graphics::Direct3D12::{
        D3D_ROOT_SIGNATURE_VERSION_1_0, D3D12_BLEND_DESC, D3D12_BLEND_ONE, D3D12_BLEND_OP_ADD,
        D3D12_BLEND_ZERO, D3D12_COMPARISON_FUNC_ALWAYS, D3D12_COMPARISON_FUNC_LESS,
        D3D12_CPU_PAGE_PROPERTY, D3D12_CULL_MODE_NONE, D3D12_DEPTH_STENCIL_DESC,
        D3D12_DEPTH_STENCILOP_DESC, D3D12_FILL_MODE_SOLID, D3D12_GRAPHICS_PIPELINE_STATE_DESC,
        D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_READBACK,
        D3D12_HEAP_TYPE_UPLOAD, D3D12_LOGIC_OP_NOOP, D3D12_MEMORY_POOL,
        D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_RASTERIZER_DESC,
        D3D12_RENDER_TARGET_BLEND_DESC, D3D12_ROOT_SIGNATURE_DESC, D3D12_SHADER_BYTECODE,
        D3D12_STENCIL_OP_KEEP, D3D12_VERSIONED_ROOT_SIGNATURE_DESC,
        D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0, ID3D12Device, ID3D12Device11, ID3D12PipelineState,
        ID3D12RootSignature,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
        DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIFactory4,
    };
    use windows::core::{GUID, HRESULT, Interface, PCSTR, s};

    use std::sync::atomic::Ordering;

    use super::{
        PC_CREATE_CALLS, PC_CREATE_NULL_OUTPUTS, amd_adapter_present, create_device, factory,
        functions, set_device_choice,
    };
    use crate::DeviceChoice;
    use crate::child::in_child;
    use crate::object::Wrapped;
    use crate::pipeline::d3d12_serialize_versioned_root_signature;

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
        if in_child("device::tests::references_taken_and_given_back_by_many_threads_cancel_out") {
            return;
        }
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
        if in_child("device::tests::a_null_result_pointer_gives_s_false") {
            return;
        }
        // SAFETY: a null result pointer is allowed.
        let result =
            unsafe { create_device(DeviceChoice::Software, &ID3D12Device::IID, null_mut()) };
        assert_eq!(result.0, 1);
    }

    #[test]
    fn a_null_result_pointer_makes_no_pc_device() {
        if in_child("device::tests::a_null_result_pointer_makes_no_pc_device") {
            return;
        }
        // SAFETY: a null result pointer is allowed.
        let result =
            unsafe { create_device(DeviceChoice::Software, &ID3D12Device::IID, null_mut()) };
        assert_eq!(result.0, 1);
        // The one PC call must receive a null output, so that the PC has nothing to write a device to.
        assert_eq!(PC_CREATE_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(PC_CREATE_NULL_OUTPUTS.load(Ordering::SeqCst), 1);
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
        if in_child("device::tests::the_console_call_creates_the_device_that_was_chosen_first") {
            return;
        }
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
        if in_child(
            "device::tests::only_an_amd_card_is_used_when_the_software_device_is_not_asked_for",
        ) {
            return;
        }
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
        if in_child("device::tests::a_device_counts_its_references_and_releases_the_pc_device") {
            return;
        }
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

    type CreateRootSignature = unsafe extern "system" fn(
        *mut c_void,
        u32,
        *const c_void,
        usize,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT;

    type CreatePipelineState = unsafe extern "system" fn(
        *mut c_void,
        *const D3D12_GRAPHICS_PIPELINE_STATE_DESC,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT;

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

    /// Two entry points that compile as the shaders of a triangle. Only that they compile matters here.
    const SHADERS: &str = "
        float4 vs(uint vertex : SV_VertexID) : SV_Position { return float4(0.0, 0.0, 0.0, 1.0); }
        float4 ps() : SV_Target { return float4(1.0, 0.0, 0.0, 1.0); }
    ";

    /// The bytecode of the entry point `entry` in `SHADERS`, compiled for `target` by `D3DCompile`.
    fn compile(entry: PCSTR, target: PCSTR) -> Vec<u8> {
        let mut code = None;
        // SAFETY: the source is a static string whose length is passed, the names end with a zero byte, and `code` is a local.
        let result = unsafe {
            D3DCompile(
                SHADERS.as_ptr().cast(),
                SHADERS.len(),
                s!("pipeline.hlsl"),
                None,
                None,
                entry,
                target,
                0,
                0,
                &raw mut code,
                None,
            )
        };
        result.expect("the test shaders compile");
        let blob: ID3DBlob = code.expect("a compiled shader");
        // SAFETY: `blob` is live, and the pointer is to its buffer, which lasts as long as `blob`.
        let start = unsafe { blob.GetBufferPointer() };
        // SAFETY: `blob` is live.
        let size = unsafe { blob.GetBufferSize() };
        // SAFETY: the buffer holds `size` bytes, and `blob` is still alive while they are copied.
        unsafe { std::slice::from_raw_parts(start.cast::<u8>(), size) }.to_vec()
    }

    /// An empty root signature: retax serializes it, and the device's `CreateRootSignature` makes it, as the program does.
    fn root_signature(device: *mut c_void) -> *mut c_void {
        let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
            Version: D3D_ROOT_SIGNATURE_VERSION_1_0,
            Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                Desc_1_0: D3D12_ROOT_SIGNATURE_DESC::default(),
            },
        };
        let mut serialized = null_mut();
        // SAFETY: `desc` lives across the call, and no error blob is asked for.
        let result = unsafe {
            d3d12_serialize_versioned_root_signature(
                &raw const desc,
                &raw mut serialized,
                null_mut(),
            )
        };
        assert_eq!(result.0, 0);
        // SAFETY: the call gave a new reference to the blob, which this function owns from here on.
        let blob = unsafe { ID3DBlob::from_raw(serialized) };
        // SAFETY: `blob` is live, and the pointer is to its buffer, which lasts as long as `blob`.
        let bytes = unsafe { blob.GetBufferPointer() };
        // SAFETY: `blob` is live.
        let length = unsafe { blob.GetBufferSize() };

        // SAFETY: position 16 of a device is `CreateRootSignature`.
        let create: CreateRootSignature = unsafe { method_as(device, 16) };
        let mut root = null_mut();
        // SAFETY: the device is live, and the bytes and the place for the signature live across the call.
        let result = unsafe {
            create(
                device,
                0,
                bytes.cast_const(),
                length,
                &ID3D12RootSignature::IID,
                &raw mut root,
            )
        };
        assert_eq!(result.0, 0);
        root
    }

    /// A retax object in the place where a PC structure holds a root signature, as the program fills it in.
    fn as_root_signature(object: *mut c_void) -> ManuallyDrop<Option<ID3D12RootSignature>> {
        // SAFETY: both are one pointer wide, and the value is never used as an interface nor dropped.
        unsafe { std::mem::transmute(object) }
    }

    /// The pointer in the place where a PC structure holds a root signature.
    fn address_of(root: &ManuallyDrop<Option<ID3D12RootSignature>>) -> *mut c_void {
        root.as_ref().map_or(null_mut(), Interface::as_raw)
    }

    /// A shader's bytes, which the description points to without copying them.
    fn shader(bytes: &[u8]) -> D3D12_SHADER_BYTECODE {
        D3D12_SHADER_BYTECODE {
            pShaderBytecode: bytes.as_ptr().cast(),
            BytecodeLength: bytes.len(),
        }
    }

    /// A description of a triangle with `root` as its root signature. Every field the PC checks has a valid value, as the
    /// graphics program sets them.
    fn triangle(
        root: *mut c_void,
        vertex: &[u8],
        pixel: &[u8],
    ) -> D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        let target = D3D12_RENDER_TARGET_BLEND_DESC {
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ZERO,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ZERO,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            // Every colour channel is written.
            RenderTargetWriteMask: 0b1111,
            ..Default::default()
        };
        let face = D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        };
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: as_root_signature(root),
            VS: shader(vertex),
            PS: shader(pixel),
            BlendState: D3D12_BLEND_DESC {
                RenderTarget: [target; 8],
                ..Default::default()
            },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                DepthFunc: D3D12_COMPARISON_FUNC_LESS,
                FrontFace: face,
                BackFace: face,
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        };
        desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
        desc
    }

    /// Calls `CreateGraphicsPipelineState` twice with one description that names retax's root signature. The call must
    /// leave the description naming it, or the second call would pass the PC's own root signature where retax's is expected.
    #[test]
    fn the_pipeline_description_still_names_the_root_signature_after_the_call() {
        if in_child(
            "device::tests::the_pipeline_description_still_names_the_root_signature_after_the_call",
        ) {
            return;
        }
        let mut device = null_mut();
        // SAFETY: both pointers are to locals of the right types.
        let result =
            unsafe { create_device(DeviceChoice::Software, &ID3D12Device::IID, &raw mut device) };
        assert_eq!(result.0, 0);

        let root = root_signature(device);
        let vertex = compile(s!("vs"), s!("vs_5_0"));
        let pixel = compile(s!("ps"), s!("ps_5_0"));
        let desc = triangle(root, &vertex, &pixel);
        // SAFETY: position 10 of a device is `CreateGraphicsPipelineState`.
        let create: CreatePipelineState = unsafe { method_as(device, 10) };

        let mut first = null_mut();
        // SAFETY: the device is live, and the description and the place for the pipeline live across the call.
        let result = unsafe {
            create(
                device,
                &raw const desc,
                &ID3D12PipelineState::IID,
                &raw mut first,
            )
        };
        assert_eq!(result.0, 0);
        assert_eq!(
            address_of(&desc.pRootSignature),
            root,
            "the call changed the program's description"
        );

        let mut second = null_mut();
        // SAFETY: the device is live, and the description is the one the first call read, still naming retax's root signature.
        let result = unsafe {
            create(
                device,
                &raw const desc,
                &ID3D12PipelineState::IID,
                &raw mut second,
            )
        };
        assert_eq!(result.0, 0);

        for pipeline in [first, second] {
            // SAFETY: the test holds the only reference to each pipeline state, and does not use it again.
            assert_eq!(unsafe { method(pipeline, 2)(pipeline) }, 0);
        }
        // SAFETY: the test holds the only reference to the root signature.
        assert_eq!(unsafe { method(root, 2)(root) }, 0);
        // SAFETY: the last reference; `device` is not used again.
        assert_eq!(unsafe { method(device, 2)(device) }, 0);
    }

    type GetCustomHeapProperties = unsafe extern "system" fn(
        *mut D3D12_HEAP_PROPERTIES,
        *mut c_void,
        u32,
        D3D12_HEAP_TYPE,
    ) -> *mut D3D12_HEAP_PROPERTIES;

    #[test]
    fn custom_heap_properties_are_the_pc_devices_own() {
        if in_child("device::tests::custom_heap_properties_are_the_pc_devices_own") {
            return;
        }
        let mut device = null_mut();
        // SAFETY: both pointers are to locals of the right types.
        let result =
            unsafe { create_device(DeviceChoice::Software, &ID3D12Device::IID, &raw mut device) };
        assert_eq!(result.0, 0);
        // SAFETY: `create_device` made this object as a `Wrapped<ID3D12Device>`, and it is still alive.
        let pc = unsafe { &(*device.cast::<Wrapped<ID3D12Device>>()).pc };
        // SAFETY: position 26 of a device is `GetCustomHeapProperties`.
        let get: GetCustomHeapProperties = unsafe { method_as(device, 26) };

        for heap_type in [
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_HEAP_TYPE_UPLOAD,
            D3D12_HEAP_TYPE_READBACK,
        ] {
            // Values that the PC does not give, so a result that is not written does not compare equal.
            let mut properties = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE(-1),
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY(-1),
                MemoryPoolPreference: D3D12_MEMORY_POOL(-1),
                CreationNodeMask: u32::MAX,
                VisibleNodeMask: u32::MAX,
            };
            let out = &raw mut properties;
            // SAFETY: the device is live, and `properties` is a local that lives across the call.
            let returned = unsafe { get(out, device, 1, heap_type) };
            assert_eq!(returned, out);
            // SAFETY: `pc` is a live device.
            let expected = unsafe { pc.GetCustomHeapProperties(1, heap_type) };
            assert_eq!(properties, expected);
        }

        // SAFETY: the last reference; `device` and `pc` are not used again.
        assert_eq!(unsafe { method(device, 2)(device) }, 0);
    }
}
