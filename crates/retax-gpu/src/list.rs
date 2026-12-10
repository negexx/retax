//! The command list's methods. A structure that holds objects is copied, and the copy gets the PC objects.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::{self, null};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_BOX, D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_TYPE_ALIASING, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
    D3D12_RESOURCE_BARRIER_TYPE_UAV, D3D12_TEXTURE_COPY_LOCATION, ID3D12GraphicsCommandList,
    ID3D12Resource,
};
use windows::core::{HRESULT, Interface};

use crate::kind::Kind;
use crate::object::{self, Table};
use crate::stop::stop;

pub(crate) static COMMAND_LIST_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
    (9, close as *const ()),
    (16, copy_texture_region as *const ()),
    (26, resource_barrier as *const ()),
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

// `swap_resource` reads and writes the whole field as one pointer, so the field must be exactly one pointer wide.
const _: () = assert!(
    std::mem::size_of::<ManuallyDrop<Option<ID3D12Resource>>>()
        == std::mem::size_of::<*mut c_void>()
);

/// Replaces the retax resource that `field` of a copied structure holds with the PC resource it stands for. A null stays
/// null.
///
/// # Safety
///
/// `field` must hold null or a pointer that the program passed as a resource.
unsafe fn swap_resource(field: &mut ManuallyDrop<Option<ID3D12Resource>>, method: &str) {
    // The field is one pointer wide, and null is its `None`.
    let field = ptr::from_mut(field).cast::<*mut c_void>();
    // SAFETY: `field` is borrowed here, so it can be read.
    let resource = unsafe { field.read() };
    // SAFETY: the caller says what the field holds.
    let pc = unsafe { object::pc_pointer::<ID3D12Resource>(resource, Kind::Resource, method) };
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
    unsafe { swap_resource(&mut copy.pResource, method) };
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
        match barrier.Type {
            D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => {
                // SAFETY: the type says that the union holds a transition.
                let transition = unsafe { &mut barrier.Anonymous.Transition };
                // SAFETY: the program filled in the transition's resource.
                unsafe { swap_resource(&mut transition.pResource, METHOD) };
            }
            D3D12_RESOURCE_BARRIER_TYPE_ALIASING => {
                // SAFETY: the type says that the union holds an aliasing barrier.
                let aliasing = unsafe { &mut barrier.Anonymous.Aliasing };
                // SAFETY: the program filled in the resource before.
                unsafe { swap_resource(&mut aliasing.pResourceBefore, METHOD) };
                // SAFETY: the program filled in the resource after.
                unsafe { swap_resource(&mut aliasing.pResourceAfter, METHOD) };
            }
            D3D12_RESOURCE_BARRIER_TYPE_UAV => {
                // SAFETY: the type says that the union holds an unordered access barrier.
                let uav = unsafe { &mut barrier.Anonymous.UAV };
                // SAFETY: the program filled in the barrier's resource.
                unsafe { swap_resource(&mut uav.pResource, METHOD) };
            }
            // What the union holds is not known, so no object in it could be swapped.
            other => stop(&format!(
                "{METHOD} was passed a barrier of type {}, which is not implemented",
                other.0
            )),
        }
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
