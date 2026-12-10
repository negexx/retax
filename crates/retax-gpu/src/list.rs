//! The command list's methods. A structure that holds objects is copied, and the copy gets the PC objects.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::{self, null};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_BOX, D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_TYPE_ALIASING, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
    D3D12_RESOURCE_BARRIER_TYPE_UAV, D3D12_TEXTURE_COPY_LOCATION, D3D12_VIEWPORT,
    ID3D12GraphicsCommandList, ID3D12RootSignature,
};
use windows::core::{BOOL, HRESULT, Interface};

use crate::kind::Kind;
use crate::object::{self, Table};
use crate::stop::stop;

pub(crate) static COMMAND_LIST_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
    (9, close as *const ()),
    (12, draw_instanced as *const ()),
    (16, copy_texture_region as *const ()),
    (20, ia_set_primitive_topology as *const ()),
    (21, rs_set_viewports as *const ()),
    (22, rs_set_scissor_rects as *const ()),
    (26, resource_barrier as *const ()),
    (30, set_graphics_root_signature as *const ()),
    (46, om_set_render_targets as *const ()),
    (48, clear_render_target_view as *const ()),
]);

/// The PC command list behind `this`.
///
/// # Safety
///
/// As `object::pc_of`.
unsafe fn pc_of_list<'a>(this: *mut c_void, method: &str) -> &'a ID3D12GraphicsCommandList {
    // SAFETY: the caller keeps the contract, and a command list wraps an `ID3D12GraphicsCommandList`.
    unsafe { object::this_of(this, Kind::CommandList, method) }
}

/// Replaces the retax object of `kind` that `field` of a copied structure, or an argument, holds with the PC object it
/// stands for. A null stays null.
///
/// # Safety
///
/// `field` must hold null or a pointer that the program passed as an object of `kind`, and `T` must be the type retax
/// wraps for `kind`.
pub(crate) unsafe fn swap<T: Interface>(
    field: &mut ManuallyDrop<Option<T>>,
    kind: Kind,
    method: &str,
) {
    // The field is read and written as one pointer, so it must be exactly one pointer wide. Null is its `None`.
    const { assert!(size_of::<ManuallyDrop<Option<T>>>() == size_of::<*mut c_void>()) };
    let field = ptr::from_mut(field).cast::<*mut c_void>();
    // SAFETY: `field` is borrowed here, so it can be read.
    let object = unsafe { field.read() };
    // SAFETY: the caller says what the field holds.
    let pc = unsafe { object::pc_pointer::<T>(object, kind, method) };
    // SAFETY: `field` is borrowed here, so it can be written. The value is never dropped, so the pointer in it needs
    // no reference of its own.
    unsafe { field.write(pc) };
}

/// A copy of `location` that names the PC resource; `None` for null.
///
/// # Safety
///
/// `location` must be null or point to a location as the program filled it in.
unsafe fn copy_location(
    location: *const D3D12_TEXTURE_COPY_LOCATION,
    method: &str,
) -> Option<D3D12_TEXTURE_COPY_LOCATION> {
    if location.is_null() {
        return None;
    }
    // SAFETY: `location` is not null, so it can be read. The copy owns nothing, and the read does not assume alignment.
    let mut copy = unsafe { location.read_unaligned() };
    // SAFETY: the program filled in the resource of its location.
    unsafe { swap(&mut copy.pResource, Kind::Resource, method) };
    Some(copy)
}

/// Source: observed: the PC position.
///
/// # Safety
///
/// `this` is an object retax made.
unsafe extern "system" fn close(this: *mut c_void) -> HRESULT {
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, "command list method 9") };
    let call = Interface::vtable(list).Close;
    // SAFETY: `list` is live.
    unsafe { call(list.as_raw()) }
}

/// Source: assumed from PC `ID3D12GraphicsCommandList::CopyTextureRegion`, position 16.
///
/// # Safety
///
/// `this` is an object retax made, and the other pointers are as the PC method asks, with retax's resources in the
/// locations.
unsafe extern "system" fn copy_texture_region(
    this: *mut c_void,
    destination: *const D3D12_TEXTURE_COPY_LOCATION,
    x: u32,
    y: u32,
    z: u32,
    source: *const D3D12_TEXTURE_COPY_LOCATION,
    source_box: *const D3D12_BOX,
) {
    const METHOD: &str = "command list method 16";
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, METHOD) };
    // SAFETY: the program passes its destination location.
    let destination = unsafe { copy_location(destination, METHOD) };
    // SAFETY: the program passes its source location.
    let source = unsafe { copy_location(source, METHOD) };
    let call = Interface::vtable(list).CopyTextureRegion;
    // SAFETY: `list` is live, each location is a live copy or null, and the box is as the program passed it.
    unsafe {
        call(
            list.as_raw(),
            destination.as_ref().map_or(null(), ptr::from_ref),
            x,
            y,
            z,
            source.as_ref().map_or(null(), ptr::from_ref),
            source_box,
        );
    }
}

/// Replaces the retax resources that `barrier` names with the PC ones, in the members that its type says the union holds.
/// A barrier of another type stops the run, because nothing in its union can be swapped.
///
/// # Safety
///
/// The members of `barrier` that its type names are null or hold pointers that the program passed as resources.
unsafe fn swap_barrier(barrier: &mut D3D12_RESOURCE_BARRIER, method: &str) {
    match barrier.Type {
        D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => {
            // SAFETY: the type says that the union holds a transition.
            let transition = unsafe { &mut barrier.Anonymous.Transition };
            // SAFETY: the program filled in the transition's resource.
            unsafe { swap(&mut transition.pResource, Kind::Resource, method) };
        }
        D3D12_RESOURCE_BARRIER_TYPE_ALIASING => {
            // SAFETY: the type says that the union holds an aliasing barrier.
            let aliasing = unsafe { &mut barrier.Anonymous.Aliasing };
            // SAFETY: the program filled in the resource before.
            unsafe { swap(&mut aliasing.pResourceBefore, Kind::Resource, method) };
            // SAFETY: the program filled in the resource after.
            unsafe { swap(&mut aliasing.pResourceAfter, Kind::Resource, method) };
        }
        D3D12_RESOURCE_BARRIER_TYPE_UAV => {
            // SAFETY: the type says that the union holds an unordered access barrier.
            let uav = unsafe { &mut barrier.Anonymous.UAV };
            // SAFETY: the program filled in the barrier's resource.
            unsafe { swap(&mut uav.pResource, Kind::Resource, method) };
        }
        // What the union holds is not known, so no object in it could be swapped.
        other => stop(&format!(
            "{method} was passed a barrier of type {}, which is not implemented",
            other.0
        )),
    }
}

/// Source: assumed from PC `ID3D12GraphicsCommandList::ResourceBarrier`, position 26.
///
/// # Safety
///
/// `this` is an object retax made, and `barriers` is null or holds `count` barriers with retax's resources in them.
unsafe extern "system" fn resource_barrier(
    this: *mut c_void,
    count: u32,
    barriers: *const D3D12_RESOURCE_BARRIER,
) {
    const METHOD: &str = "command list method 26";
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, METHOD) };
    // SAFETY: the program passes `count` barriers, and a barrier owns nothing.
    let mut barriers = unsafe { object::copied(barriers, count, METHOD) };
    for barrier in &mut barriers {
        // SAFETY: the program passes each barrier with retax's resources in the members its type names.
        unsafe { swap_barrier(barrier, METHOD) };
    }
    // There are no more barriers than `count`, so the length fits.
    let count = u32::try_from(barriers.len()).unwrap_or_default();
    let call = Interface::vtable(list).ResourceBarrier;
    // SAFETY: `list` is live, and the array holds `count` barriers that name PC resources.
    unsafe { call(list.as_raw(), count, barriers.as_ptr()) };
}

/// Source: assumed from PC `ID3D12GraphicsCommandList::ClearRenderTargetView`, position 48.
///
/// # Safety
///
/// `this` is an object retax made, and the other arguments are as the PC method asks.
unsafe extern "system" fn clear_render_target_view(
    this: *mut c_void,
    view: D3D12_CPU_DESCRIPTOR_HANDLE,
    color: *const f32,
    count: u32,
    rects: *const RECT,
) {
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, "command list method 48") };
    let call = Interface::vtable(list).ClearRenderTargetView;
    // SAFETY: `list` is live, and the other arguments hold no objects, so they are as the program passed them.
    unsafe { call(list.as_raw(), view, color, count, rects) };
}

/// Source: assumed from PC `ID3D12GraphicsCommandList::DrawInstanced`, position 12.
///
/// # Safety
///
/// `this` is an object retax made.
unsafe extern "system" fn draw_instanced(
    this: *mut c_void,
    vertices: u32,
    instances: u32,
    first_vertex: u32,
    first_instance: u32,
) {
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, "command list method 12") };
    let call = Interface::vtable(list).DrawInstanced;
    // SAFETY: `list` is live, and the other arguments are numbers.
    unsafe {
        call(
            list.as_raw(),
            vertices,
            instances,
            first_vertex,
            first_instance,
        );
    }
}

/// Source: assumed from PC `ID3D12GraphicsCommandList::IASetPrimitiveTopology`, position 20.
///
/// # Safety
///
/// `this` is an object retax made.
unsafe extern "system" fn ia_set_primitive_topology(
    this: *mut c_void,
    topology: D3D_PRIMITIVE_TOPOLOGY,
) {
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, "command list method 20") };
    let call = Interface::vtable(list).IASetPrimitiveTopology;
    // SAFETY: `list` is live, and the topology is a number.
    unsafe { call(list.as_raw(), topology) };
}

/// Source: assumed from PC `ID3D12GraphicsCommandList::RSSetViewports`, position 21.
///
/// # Safety
///
/// `this` is an object retax made, and the other arguments are as the PC method asks.
unsafe extern "system" fn rs_set_viewports(
    this: *mut c_void,
    count: u32,
    viewports: *const D3D12_VIEWPORT,
) {
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, "command list method 21") };
    let call = Interface::vtable(list).RSSetViewports;
    // SAFETY: `list` is live, and the viewports hold no objects, so they are as the program passed them.
    unsafe { call(list.as_raw(), count, viewports) };
}

/// Source: assumed from PC `ID3D12GraphicsCommandList::RSSetScissorRects`, position 22.
///
/// # Safety
///
/// As `rs_set_viewports`.
unsafe extern "system" fn rs_set_scissor_rects(this: *mut c_void, count: u32, rects: *const RECT) {
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, "command list method 22") };
    let call = Interface::vtable(list).RSSetScissorRects;
    // SAFETY: `list` is live, and the rectangles hold no objects, so they are as the program passed them.
    unsafe { call(list.as_raw(), count, rects) };
}

/// Source: assumed from PC `ID3D12GraphicsCommandList::SetGraphicsRootSignature`, position 30.
///
/// # Safety
///
/// `this` is an object retax made, and `signature` one or null.
unsafe extern "system" fn set_graphics_root_signature(this: *mut c_void, signature: *mut c_void) {
    const METHOD: &str = "command list method 30";
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, METHOD) };
    // SAFETY: the program passes a root signature it got from retax, or null.
    let signature = unsafe {
        object::pc_pointer::<ID3D12RootSignature>(signature, Kind::RootSignature, METHOD)
    };
    let call = Interface::vtable(list).SetGraphicsRootSignature;
    // SAFETY: `list` is live, and `signature` is a PC root signature or null.
    unsafe { call(list.as_raw(), signature) };
}

/// The handles are the PC's own, which `GetCPUDescriptorHandleForHeapStart` gave, so they are passed as they are.
///
/// Source: assumed from PC `ID3D12GraphicsCommandList::OMSetRenderTargets`, position 46.
///
/// # Safety
///
/// `this` is an object retax made, and the other arguments are as the PC method asks.
unsafe extern "system" fn om_set_render_targets(
    this: *mut c_void,
    count: u32,
    views: *const D3D12_CPU_DESCRIPTOR_HANDLE,
    single_range: BOOL,
    depth_view: *const D3D12_CPU_DESCRIPTOR_HANDLE,
) {
    // SAFETY: the program passes the object it calls the method on.
    let list = unsafe { pc_of_list(this, "command list method 46") };
    let call = Interface::vtable(list).OMSetRenderTargets;
    // SAFETY: `list` is live, and the other arguments hold no objects, so they are as the program passed them.
    unsafe { call(list.as_raw(), count, views, single_range, depth_view) };
}

#[cfg(test)]
mod tests {
    use std::ptr::null_mut;

    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT,
        D3D12_RESOURCE_ALIASING_BARRIER, D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_DESC,
        D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COMMON,
        D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12CreateDevice, ID3D12Device, ID3D12Resource,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
    };

    use super::*;
    use crate::child::in_child;

    /// A PC device on Windows' software device, which makes the resources of the test.
    fn pc_device() -> ID3D12Device {
        // SAFETY: the call has no pointer arguments; the binding owns the factory it returns.
        let factory: IDXGIFactory4 =
            unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.unwrap();
        // SAFETY: the factory is live, and the binding passes the interface ID for the type asked for.
        let warp = unsafe { factory.EnumWarpAdapter::<IDXGIAdapter1>() }.unwrap();
        let mut device = None;
        // SAFETY: `warp` is a live adapter, and `device` is a local the binding writes the device to.
        unsafe { D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_12_0, &raw mut device) }.unwrap();
        device.unwrap()
    }

    /// A new buffer of 256 bytes in the default heap.
    fn pc_resource(device: &ID3D12Device) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Alignment: 0,
            Width: 256,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_UNKNOWN,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };
        let mut resource = None;
        // SAFETY: the device is live, the descriptions live across the call, and no clear value is given.
        unsafe {
            device.CreateCommittedResource(
                &raw const heap,
                D3D12_HEAP_FLAG_NONE,
                &raw const desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &raw mut resource,
            )
        }
        .unwrap();
        resource.unwrap()
    }

    /// A retax object in the place where a PC structure holds a resource, as a program fills it in.
    fn as_resource(object: *mut c_void) -> ManuallyDrop<Option<ID3D12Resource>> {
        // SAFETY: both are one pointer wide, and the value is never used as an interface nor dropped.
        unsafe { std::mem::transmute(object) }
    }

    /// The pointer in the place where a PC structure holds a resource.
    fn address_of(resource: &ManuallyDrop<Option<ID3D12Resource>>) -> *mut c_void {
        resource.as_ref().map_or(null_mut(), Interface::as_raw)
    }

    /// An aliasing barrier whose resources are the retax objects `before` and `after`.
    fn aliasing(before: *mut c_void, after: *mut c_void) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Aliasing: ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                    pResourceBefore: as_resource(before),
                    pResourceAfter: as_resource(after),
                }),
            },
            ..Default::default()
        }
    }

    /// The PC rejects an aliasing barrier on committed resources, which retax can make, so the swap is tested on its own.
    #[test]
    fn an_aliasing_barrier_gives_the_pc_resource_of_each_of_its_two_resources() {
        // A wrong swap stops the run, so the test runs in a child process, which keeps the test binary going.
        if in_child(
            "list::tests::an_aliasing_barrier_gives_the_pc_resource_of_each_of_its_two_resources",
        ) {
            return;
        }
        let device = pc_device();
        let (before, after) = (pc_resource(&device), pc_resource(&device));
        let (pc_before, pc_after) = (before.as_raw(), after.as_raw());
        // Each PC resource is owned by a retax object, as a program holds the resources it gets from retax.
        let wrapped = [
            object::wrap(Kind::Resource, before),
            object::wrap(Kind::Resource, after),
        ];
        let mut barrier = aliasing(wrapped[0], wrapped[1]);

        // SAFETY: the barrier is aliasing, and its two resources are the retax objects that the test holds.
        unsafe { swap_barrier(&mut barrier, "command list method 26") };

        // SAFETY: the type of the barrier is aliasing, so its union holds an aliasing barrier.
        let fields = unsafe { &barrier.Anonymous.Aliasing };
        assert_eq!(address_of(&fields.pResourceBefore), pc_before);
        assert_eq!(address_of(&fields.pResourceAfter), pc_after);

        for wrapped_object in wrapped {
            let header = wrapped_object.cast::<object::Header>();
            // SAFETY: the test holds the only reference to each object, and does not use it after giving it back.
            assert_eq!(unsafe { object::release(header) }, 0);
        }
    }
}
