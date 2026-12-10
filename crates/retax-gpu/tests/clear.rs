//! The objects the device makes, called through their method tables as a program calls them, on Windows' software device.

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
use std::mem::ManuallyDrop;
use std::ptr::{null, null_mut};

use retax_gpu::{DeviceChoice, create_device};
use windows::Win32::Foundation::{HANDLE, RECT};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_CLEAR_VALUE, D3D12_COMMAND_LIST_TYPE, D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_COMMAND_QUEUE_DESC, D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_DESCRIPTOR_HEAP_DESC,
    D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_FENCE_FLAG_NONE, D3D12_FENCE_FLAGS, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE, D3D12_HEAP_TYPE_DEFAULT,
    D3D12_HEAP_TYPE_READBACK, D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_RANGE,
    D3D12_RENDER_TARGET_VIEW_DESC, D3D12_RESOURCE_ALIASING_BARRIER, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
    D3D12_RESOURCE_BARRIER_TYPE_ALIASING, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
    D3D12_RESOURCE_BARRIER_TYPE_UAV, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_FLAGS,
    D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATES, D3D12_RESOURCE_TRANSITION_BARRIER,
    D3D12_RESOURCE_UAV_BARRIER, D3D12_SUBRESOURCE_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION,
    D3D12_TEXTURE_COPY_LOCATION_0, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
    D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
    D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12CommandAllocator, ID3D12CommandQueue, ID3D12DescriptorHeap,
    ID3D12Device, ID3D12Device11, ID3D12Fence, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::core::{GUID, HRESULT, Interface};

/// What a method returns when there is nothing to create the object into.
const S_FALSE: HRESULT = HRESULT(1);

/// The width and the height of the picture, in pixels.
const SIZE: u32 = 64;
/// The bytes from one row of the readback buffer to the next: 64 pixels of 4 bytes.
const ROW_PITCH: u32 = 256;

/// The method at `position` of the table that `object` points to.
///
/// # Safety
///
/// `object` must be a live object that retax made, and `F` the signature of its method at `position`.
unsafe fn method<F: Copy>(object: *mut c_void, position: usize) -> F {
    // SAFETY: the object begins with the pointer to its table of 512 methods.
    let table = unsafe { object.cast::<*const [usize; 512]>().read() };
    // SAFETY: that table is a static array.
    let table = unsafe { &*table };
    // SAFETY: the caller gives the signature of that method, which is the size of an address.
    unsafe { std::mem::transmute_copy(&table[position]) }
}

/// The start of an object that retax made, and the PC interface it owns. It mirrors the crate's `Wrapped<T>`, which
/// these tests cannot name.
#[allow(
    dead_code,
    reason = "only cast to, never built: a live object is read through the cast"
)]
#[repr(C)]
struct Object<T> {
    _table: *const c_void,
    _refs: u32,
    _free: *const c_void,
    pc: T,
}

/// Gives the reference back and expects it to have been the last one.
fn free(object: *mut c_void) {
    // SAFETY: position 2 of every object is `Release`.
    let release: unsafe extern "system" fn(*mut c_void) -> u32 = unsafe { method(object, 2) };
    // SAFETY: the test holds the only reference and does not use `object` again.
    assert_eq!(unsafe { release(object) }, 0);
}

/// Calls `call` with the place for a new object, expects it to succeed and gives the object.
fn created(call: impl FnOnce(*mut *mut c_void) -> HRESULT) -> *mut c_void {
    let mut object = null_mut();
    assert_eq!(call(&raw mut object), HRESULT(0));
    assert!(!object.is_null());
    object
}

fn device() -> *mut c_void {
    created(|out| {
        // SAFETY: the ID is a constant, and `out` is a local.
        unsafe { create_device(DeviceChoice::Software, &ID3D12Device11::IID, out) }
    })
}

type CreateCommandQueue = unsafe extern "system" fn(
    *mut c_void,
    *const D3D12_COMMAND_QUEUE_DESC,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

type CreateCommandAllocator = unsafe extern "system" fn(
    *mut c_void,
    D3D12_COMMAND_LIST_TYPE,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

type CreateCommandList = unsafe extern "system" fn(
    *mut c_void,
    u32,
    D3D12_COMMAND_LIST_TYPE,
    *mut c_void,
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

type CreateDescriptorHeap = unsafe extern "system" fn(
    *mut c_void,
    *const D3D12_DESCRIPTOR_HEAP_DESC,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

type CreateRenderTargetView = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *const D3D12_RENDER_TARGET_VIEW_DESC,
    D3D12_CPU_DESCRIPTOR_HANDLE,
);

type CreateCommittedResource = unsafe extern "system" fn(
    *mut c_void,
    *const D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_FLAGS,
    *const D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_STATES,
    *const D3D12_CLEAR_VALUE,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

type CreateFence = unsafe extern "system" fn(
    *mut c_void,
    u64,
    D3D12_FENCE_FLAGS,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

const QUEUE_DESC: D3D12_COMMAND_QUEUE_DESC = D3D12_COMMAND_QUEUE_DESC {
    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
    Priority: 0,
    Flags: windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_QUEUE_FLAG_NONE,
    NodeMask: 0,
};

const HEAP_DESC: D3D12_DESCRIPTOR_HEAP_DESC = D3D12_DESCRIPTOR_HEAP_DESC {
    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
    NumDescriptors: 1,
    Flags: windows::Win32::Graphics::Direct3D12::D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
    NodeMask: 0,
};

fn queue(device: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: position 8 of a device is `CreateCommandQueue`.
    let create: CreateCommandQueue = unsafe { method(device, 8) };
    // SAFETY: the device is live, and the pointers live across the call.
    unsafe { create(device, &QUEUE_DESC, &ID3D12CommandQueue::IID, out) }
}

fn allocator(device: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: position 9 of a device is `CreateCommandAllocator`.
    let create: CreateCommandAllocator = unsafe { method(device, 9) };
    // SAFETY: the device is live, and the pointers live across the call.
    unsafe {
        create(
            device,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            &ID3D12CommandAllocator::IID,
            out,
        )
    }
}

/// A command list with no initial pipeline state. It starts open.
fn list(device: *mut c_void, allocator: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: position 12 of a device is `CreateCommandList`.
    let create: CreateCommandList = unsafe { method(device, 12) };
    // SAFETY: the device and the allocator are live, and the pointers live across the call.
    unsafe {
        create(
            device,
            0,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            allocator,
            null_mut(),
            &ID3D12GraphicsCommandList::IID,
            out,
        )
    }
}

fn descriptor_heap(device: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: position 14 of a device is `CreateDescriptorHeap`.
    let create: CreateDescriptorHeap = unsafe { method(device, 14) };
    // SAFETY: the device is live, and the pointers live across the call.
    unsafe { create(device, &HEAP_DESC, &ID3D12DescriptorHeap::IID, out) }
}

/// A new resource of `desc` in a heap of the type `heap`, in the state `state`.
fn resource(
    device: *mut c_void,
    heap: D3D12_HEAP_TYPE,
    desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
    out: *mut *mut c_void,
) -> HRESULT {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: heap,
        ..Default::default()
    };
    // SAFETY: position 27 of a device is `CreateCommittedResource`.
    let create: CreateCommittedResource = unsafe { method(device, 27) };
    // SAFETY: the device is live, the pointers live across the call, and a null clear value is allowed.
    unsafe {
        create(
            device,
            &raw const heap,
            D3D12_HEAP_FLAG_NONE,
            desc,
            state,
            null(),
            &ID3D12Resource::IID,
            out,
        )
    }
}

fn fence(device: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: position 36 of a device is `CreateFence`.
    let create: CreateFence = unsafe { method(device, 36) };
    // SAFETY: the device is live, and the pointers live across the call.
    unsafe { create(device, 0, D3D12_FENCE_FLAG_NONE, &ID3D12Fence::IID, out) }
}

fn buffer(bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
    }
}

fn picture() -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: u64::from(SIZE),
        Height: SIZE,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    }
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

fn barrier(list: *mut c_void, barriers: &[D3D12_RESOURCE_BARRIER]) {
    // SAFETY: position 26 of a command list is `ResourceBarrier`.
    let record: unsafe extern "system" fn(*mut c_void, u32, *const D3D12_RESOURCE_BARRIER) =
        unsafe { method(list, 26) };
    let count = u32::try_from(barriers.len()).expect("a few barriers");
    // SAFETY: the list is open, and the array holds `count` barriers.
    unsafe { record(list, count, barriers.as_ptr()) };
}

/// Closes `list`, runs it on `queue` and waits until the GPU has done it.
fn run(queue: *mut c_void, list: *mut c_void, fence: *mut c_void) {
    // SAFETY: position 9 of a command list is `Close`.
    let close: unsafe extern "system" fn(*mut c_void) -> HRESULT = unsafe { method(list, 9) };
    // SAFETY: position 10 of a queue is `ExecuteCommandLists`.
    let execute: unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void) =
        unsafe { method(queue, 10) };
    // SAFETY: position 14 of a queue is `Signal`.
    let signal: unsafe extern "system" fn(*mut c_void, *mut c_void, u64) -> HRESULT =
        unsafe { method(queue, 14) };
    // SAFETY: position 8 of a fence is `GetCompletedValue`.
    let completed: unsafe extern "system" fn(*mut c_void) -> u64 = unsafe { method(fence, 8) };
    // SAFETY: position 9 of a fence is `SetEventOnCompletion`.
    let wait: unsafe extern "system" fn(*mut c_void, u64, HANDLE) -> HRESULT =
        unsafe { method(fence, 9) };

    // SAFETY: the list is open.
    assert_eq!(unsafe { close(list) }, HRESULT(0));
    let lists = [list];
    // SAFETY: the array holds the one closed list.
    unsafe { execute(queue, 1, lists.as_ptr()) };
    assert_eq!(lists, [list], "the program's array changed");
    // SAFETY: the queue and the fence are live.
    assert_eq!(unsafe { signal(queue, fence, 1) }, HRESULT(0));
    // SAFETY: the fence is live; with no event the call returns once the value is reached.
    assert_eq!(unsafe { wait(fence, 1, HANDLE::default()) }, HRESULT(0));
    // SAFETY: the fence is live.
    assert_eq!(unsafe { completed(fence) }, 1);
}

/// Writes a view of `target` into `heap` and gives its handle.
fn view_of(
    device: *mut c_void,
    heap: *mut c_void,
    target: *mut c_void,
) -> D3D12_CPU_DESCRIPTOR_HANDLE {
    // SAFETY: position 9 of a heap is `GetCPUDescriptorHandleForHeapStart`, by the console's rule.
    let heap_start: unsafe extern "system" fn(*mut c_void) -> u64 = unsafe { method(heap, 9) };
    // SAFETY: the heap is live.
    let start = unsafe { heap_start(heap) };
    let view = D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: usize::try_from(start).expect("a handle is an address"),
    };
    // SAFETY: position 20 of a device is `CreateRenderTargetView`.
    let create_view: CreateRenderTargetView = unsafe { method(device, 20) };
    // SAFETY: the device and the target are live, and a null description views the whole resource.
    unsafe { create_view(device, target, null(), view) };
    view
}

fn clear_green(list: *mut c_void, view: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let green: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
    // SAFETY: position 48 of a command list is `ClearRenderTargetView`.
    let clear: unsafe extern "system" fn(
        *mut c_void,
        D3D12_CPU_DESCRIPTOR_HANDLE,
        *const f32,
        u32,
        *const RECT,
    ) = unsafe { method(list, 48) };
    // SAFETY: the list is open, and `green` holds four numbers.
    unsafe { clear(list, view, green.as_ptr(), 0, null()) };
}

/// Records the copy of the picture in `target` to the buffer `readback`.
fn copy_to(list: *mut c_void, target: *mut c_void, readback: *mut c_void) {
    let destination = D3D12_TEXTURE_COPY_LOCATION {
        pResource: as_resource(readback),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    Width: SIZE,
                    Height: SIZE,
                    Depth: 1,
                    RowPitch: ROW_PITCH,
                },
            },
        },
    };
    let source = D3D12_TEXTURE_COPY_LOCATION {
        pResource: as_resource(target),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    // SAFETY: position 16 of a command list is `CopyTextureRegion`.
    let copy: unsafe extern "system" fn(
        *mut c_void,
        *const D3D12_TEXTURE_COPY_LOCATION,
        u32,
        u32,
        u32,
        *const D3D12_TEXTURE_COPY_LOCATION,
        *const c_void,
    ) = unsafe { method(list, 16) };
    // SAFETY: the list is open, both locations live across the call, and a null box copies everything.
    unsafe {
        copy(
            list,
            &raw const destination,
            0,
            0,
            0,
            &raw const source,
            null(),
        );
    }
    assert_eq!(address_of(&destination.pResource), readback);
    assert_eq!(address_of(&source.pResource), target);
}

/// The `bytes` bytes of the buffer `readback`, which the CPU can read.
fn read(readback: *mut c_void, bytes: usize) -> Vec<u8> {
    // SAFETY: position 8 of a resource is `Map`.
    let map: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *const D3D12_RANGE,
        *mut *mut c_void,
    ) -> HRESULT = unsafe { method(readback, 8) };
    // SAFETY: position 9 of a resource is `Unmap`.
    let unmap: unsafe extern "system" fn(*mut c_void, u32, *const D3D12_RANGE) =
        unsafe { method(readback, 9) };
    let whole = D3D12_RANGE {
        Begin: 0,
        End: bytes,
    };
    let mut data = null_mut();
    // SAFETY: the buffer can be read by the CPU, and the pointers live across the call.
    let mapped = unsafe { map(readback, 0, &raw const whole, &raw mut data) };
    assert_eq!(mapped, HRESULT(0));
    // SAFETY: the mapped buffer holds `bytes` bytes.
    let contents = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), bytes) }.to_vec();
    let nothing = D3D12_RANGE { Begin: 0, End: 0 };
    // SAFETY: the mapped bytes are not used again, and the empty range says nothing was written.
    unsafe { unmap(readback, 0, &raw const nothing) };
    contents
}

#[test]
fn a_cleared_picture_is_read_back() {
    let device = device();
    let queue = created(|out| queue(device, out));
    let allocator = created(|out| allocator(device, out));
    let list = created(|out| list(device, allocator, out));
    let heap = created(|out| descriptor_heap(device, out));
    let target = created(|out| {
        resource(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            &picture(),
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            out,
        )
    });
    let bytes = (ROW_PITCH * SIZE) as usize;
    let readback = created(|out| {
        resource(
            device,
            D3D12_HEAP_TYPE_READBACK,
            &buffer(u64::from(ROW_PITCH * SIZE), D3D12_RESOURCE_FLAG_NONE),
            D3D12_RESOURCE_STATE_COPY_DEST,
            out,
        )
    });
    let fence = created(|out| fence(device, out));

    let view = view_of(device, heap, target);

    clear_green(list, view);

    let transition = [D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: as_resource(target),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: D3D12_RESOURCE_STATE_RENDER_TARGET,
                StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
            }),
        },
        ..Default::default()
    }];
    barrier(list, &transition);

    copy_to(list, target, readback);

    run(queue, list, fence);

    let pixels = read(readback, bytes);
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [0, 0xFF, 0, 0xFF]),
        "{:?}",
        &pixels[..16]
    );

    for object in [
        fence, readback, target, heap, list, allocator, queue, device,
    ] {
        free(object);
    }
}

#[test]
fn the_heap_start_is_the_return_value() {
    let device = device();
    let heap = created(|out| descriptor_heap(device, out));
    // SAFETY: position 9 of a heap is `GetCPUDescriptorHandleForHeapStart`, which gets only the object.
    let heap_start: unsafe extern "system" fn(*mut c_void) -> u64 = unsafe { method(heap, 9) };

    // SAFETY: `heap` is a live object that retax made as a heap.
    let pc = unsafe { &(*heap.cast::<Object<ID3D12DescriptorHeap>>()).pc };
    // SAFETY: `pc` is a live heap.
    let expected = unsafe { pc.GetCPUDescriptorHandleForHeapStart() };
    assert_ne!(expected.ptr, 0);
    // SAFETY: the heap is live.
    assert_eq!(unsafe { heap_start(heap) }, expected.ptr as u64);

    free(heap);
    free(device);
}

/// Every kind of object counts its references in the same way: position 1 takes one and gives the new count, and
/// position 2 gives one back. The device is counted by its own test.
#[test]
fn every_kind_counts_its_references() {
    let device = device();
    let queue = created(|out| queue(device, out));
    let allocator = created(|out| allocator(device, out));
    let list = created(|out| list(device, allocator, out));
    let heap = created(|out| descriptor_heap(device, out));
    let target = created(|out| {
        resource(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            &picture(),
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            out,
        )
    });
    let fence = created(|out| fence(device, out));

    for object in [queue, allocator, list, heap, target, fence] {
        // SAFETY: position 1 of every object is `AddRef`, which takes one reference and gives the new count.
        let add_ref: unsafe extern "system" fn(*mut c_void) -> u32 = unsafe { method(object, 1) };
        // SAFETY: position 2 of every object is `Release`, which gives one reference back and gives the new count.
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = unsafe { method(object, 2) };
        // SAFETY: the test holds one reference, so the object is alive; this takes a second.
        assert_eq!(unsafe { add_ref(object) }, 2);
        // SAFETY: gives back the reference taken above, which leaves the test's own.
        assert_eq!(unsafe { release(object) }, 1);
    }

    for object in [fence, target, heap, list, allocator, queue, device] {
        free(object);
    }
}

/// The aliasing and the unordered access barriers that the PC accepts on committed resources.
#[test]
fn aliasing_and_uav_barriers_reach_the_pc() {
    let device = device();
    let queue = created(|out| queue(device, out));
    let allocator = created(|out| allocator(device, out));
    let list = created(|out| list(device, allocator, out));
    let desc = buffer(256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    let unordered = created(|out| {
        resource(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            out,
        )
    });
    let fence = created(|out| fence(device, out));

    let aliasing = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Aliasing: ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                pResourceBefore: as_resource(null_mut()),
                pResourceAfter: as_resource(null_mut()),
            }),
        },
        ..Default::default()
    };
    let uav = |object| D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: as_resource(object),
            }),
        },
        ..Default::default()
    };
    barrier(list, &[aliasing, uav(unordered), uav(null_mut())]);
    run(queue, list, fence);

    for object in [fence, unordered, list, allocator, queue, device] {
        free(object);
    }
}

/// What the PC answers differs from method to method: `d3d12.h` allows a null result pointer only for some of them. retax
/// gives each answer as it is.
#[test]
fn a_null_result_pointer_is_passed_to_the_pc() {
    let device = device();
    let allocator_object = created(|out| allocator(device, out));
    // SAFETY: `device` is a live object that retax made as a device.
    let pc = unsafe { &(*device.cast::<Object<ID3D12Device>>()).pc };
    // SAFETY: `allocator_object` is a live object that retax made as an allocator.
    let pc_allocator =
        unsafe { &(*allocator_object.cast::<Object<ID3D12CommandAllocator>>()).pc }.as_raw();
    let vtable = Interface::vtable(pc);
    let (this, nothing) = (pc.as_raw(), null_mut());
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = picture();
    let state = D3D12_RESOURCE_STATE_RENDER_TARGET;

    // SAFETY: the PC device is live, the description lives across the call, and the PC takes the null.
    let expected = unsafe {
        (vtable.CreateCommandQueue)(this, &QUEUE_DESC, &ID3D12CommandQueue::IID, nothing)
    };
    assert_eq!(queue(device, nothing), expected, "queue");

    // SAFETY: the PC device is live, and the PC takes the null.
    let expected = unsafe {
        (vtable.CreateCommandAllocator)(
            this,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            &ID3D12CommandAllocator::IID,
            nothing,
        )
    };
    assert_eq!(allocator(device, nothing), expected, "allocator");

    // SAFETY: the PC device and allocator are live, and the PC takes the null.
    let expected = unsafe {
        (vtable.CreateCommandList)(
            this,
            0,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            pc_allocator,
            null_mut(),
            &ID3D12GraphicsCommandList::IID,
            nothing,
        )
    };
    assert_eq!(list(device, allocator_object, nothing), expected, "list");

    // SAFETY: the PC device is live, the description lives across the call, and the PC takes the null.
    let expected = unsafe {
        (vtable.CreateDescriptorHeap)(this, &HEAP_DESC, &ID3D12DescriptorHeap::IID, nothing)
    };
    assert_eq!(expected, S_FALSE);
    assert_eq!(descriptor_heap(device, nothing), expected, "heap");

    // SAFETY: the PC device is live, the descriptions live across the call, and the PC takes the nulls.
    let expected = unsafe {
        (vtable.CreateCommittedResource)(
            this,
            &raw const heap,
            D3D12_HEAP_FLAG_NONE,
            &raw const desc,
            state,
            null(),
            &ID3D12Resource::IID,
            nothing,
        )
    };
    assert_eq!(expected, S_FALSE);
    assert_eq!(
        resource(device, D3D12_HEAP_TYPE_DEFAULT, &desc, state, nothing),
        expected,
        "resource"
    );

    // SAFETY: the PC device is live, and the PC takes the null.
    let expected =
        unsafe { (vtable.CreateFence)(this, 0, D3D12_FENCE_FLAG_NONE, &ID3D12Fence::IID, nothing) };
    assert_eq!(expected, S_FALSE);
    assert_eq!(fence(device, nothing), expected, "fence");

    free(allocator_object);
    free(device);
}
