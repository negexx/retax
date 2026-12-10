//! The methods of the objects that hold memory or say when it is ready: resources, descriptor heaps and fences. Command
//! allocators, which have no method of their own yet, are here too.

use std::ffi::c_void;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_RANGE, ID3D12DescriptorHeap, ID3D12Fence, ID3D12Resource,
};
use windows::core::{HRESULT, Interface};

use crate::kind::Kind;
use crate::object::{self, Table};

pub(crate) static COMMAND_ALLOCATOR_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
]);

pub(crate) static DESCRIPTOR_HEAP_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
    (9, get_cpu_descriptor_handle_for_heap_start as *const ()),
]);

pub(crate) static RESOURCE_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
    (8, map as *const ()),
    (9, unmap as *const ()),
]);

pub(crate) static FENCE_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
    (8, get_completed_value as *const ()),
    (9, set_event_on_completion as *const ()),
]);

/// The handle is the return value, by the console's plain C rule. The PC writes it through a pointer.
///
/// Source: observed: the PC position, and a handle returned by the plain C rule.
///
/// # Safety
///
/// `this` is an object retax made.
unsafe extern "system" fn get_cpu_descriptor_handle_for_heap_start(this: *mut c_void) -> u64 {
    const METHOD: &str = "descriptor heap method 9";
    // SAFETY: the program passes the object it calls the method on, and a heap wraps an `ID3D12DescriptorHeap`.
    let heap: &ID3D12DescriptorHeap =
        unsafe { object::this_of(this, Kind::DescriptorHeap, METHOD) };
    let mut start = D3D12_CPU_DESCRIPTOR_HANDLE::default();
    let call = Interface::vtable(heap).GetCPUDescriptorHandleForHeapStart;
    // SAFETY: `heap` is live, and `start` is a local the PC writes the handle to.
    unsafe { call(heap.as_raw(), &raw mut start) };
    start.ptr as u64
}

/// Source: assumed from PC `ID3D12Resource::Map`, position 8.
///
/// # Safety
///
/// `this` is an object retax made, and the other pointers are as the PC method asks.
unsafe extern "system" fn map(
    this: *mut c_void,
    subresource: u32,
    read_range: *const D3D12_RANGE,
    data: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: the program passes the object it calls the method on, and a resource wraps an `ID3D12Resource`.
    let resource: &ID3D12Resource =
        unsafe { object::this_of(this, Kind::Resource, "resource method 8") };
    let call = Interface::vtable(resource).Map;
    // SAFETY: `resource` is live, and the other pointers are as the program passed them.
    unsafe { call(resource.as_raw(), subresource, read_range, data) }
}

/// Source: assumed from PC `ID3D12Resource::Unmap`, position 9.
///
/// # Safety
///
/// As `map`.
unsafe extern "system" fn unmap(
    this: *mut c_void,
    subresource: u32,
    written_range: *const D3D12_RANGE,
) {
    // SAFETY: the program passes the object it calls the method on, and a resource wraps an `ID3D12Resource`.
    let resource: &ID3D12Resource =
        unsafe { object::this_of(this, Kind::Resource, "resource method 9") };
    let call = Interface::vtable(resource).Unmap;
    // SAFETY: `resource` is live, and the range is as the program passed it.
    unsafe { call(resource.as_raw(), subresource, written_range) };
}

/// Source: assumed from PC `ID3D12Fence::GetCompletedValue`, position 8.
///
/// # Safety
///
/// `this` is an object retax made.
unsafe extern "system" fn get_completed_value(this: *mut c_void) -> u64 {
    // SAFETY: the program passes the object it calls the method on, and a fence wraps an `ID3D12Fence`.
    let fence: &ID3D12Fence = unsafe { object::this_of(this, Kind::Fence, "fence method 8") };
    let call = Interface::vtable(fence).GetCompletedValue;
    // SAFETY: `fence` is live.
    unsafe { call(fence.as_raw()) }
}

/// Source: assumed from PC `ID3D12Fence::SetEventOnCompletion`, position 9.
///
/// # Safety
///
/// `this` is an object retax made, and `event` is null or an event handle.
unsafe extern "system" fn set_event_on_completion(
    this: *mut c_void,
    value: u64,
    event: HANDLE,
) -> HRESULT {
    // SAFETY: the program passes the object it calls the method on, and a fence wraps an `ID3D12Fence`.
    let fence: &ID3D12Fence = unsafe { object::this_of(this, Kind::Fence, "fence method 9") };
    let call = Interface::vtable(fence).SetEventOnCompletion;
    // SAFETY: `fence` is live, and the event is the program's.
    unsafe { call(fence.as_raw(), value, event) }
}
