//! The command queue's methods.

use std::ffi::c_void;

use windows::Win32::Graphics::Direct3D12::{
    ID3D12CommandQueue, ID3D12Fence, ID3D12GraphicsCommandList,
};
use windows::core::{HRESULT, Interface};

use crate::kind::Kind;
use crate::object::{self, Table};

pub(crate) static COMMAND_QUEUE_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
    (10, execute_command_lists as *const ()),
    (14, signal as *const ()),
]);

/// The PC queue behind `this`.
///
/// # Safety
///
/// As `object::pc_of`.
unsafe fn pc_of_queue<'a>(this: *mut c_void, method: &str) -> &'a ID3D12CommandQueue {
    // SAFETY: the caller keeps the contract, and a queue wraps an `ID3D12CommandQueue`.
    unsafe { object::this_of(this, Kind::CommandQueue, method) }
}

/// Source: assumed from PC `ID3D12CommandQueue::ExecuteCommandLists`, position 10.
///
/// # Safety
///
/// `this` is an object retax made, and `lists` is null or holds `count` command lists.
unsafe extern "system" fn execute_command_lists(
    this: *mut c_void,
    count: u32,
    lists: *const *mut c_void,
) {
    const METHOD: &str = "command queue method 10";
    // SAFETY: the program passes the object it calls the method on.
    let queue = unsafe { pc_of_queue(this, METHOD) };
    // SAFETY: the program passes `count` pointers at `lists`, and a pointer owns nothing.
    let lists = unsafe { object::copied(lists, count, METHOD) };
    let lists: Vec<*mut c_void> = lists
        .into_iter()
        .map(|list| {
            // SAFETY: each is a command list the program got from retax, or null. The PC pointer of an
            // `ID3D12GraphicsCommandList` is also its `ID3D12CommandList` pointer, which it inherits.
            unsafe {
                object::pc_pointer::<ID3D12GraphicsCommandList>(list, Kind::CommandList, METHOD)
            }
        })
        .collect();
    // There are no more lists than `count`, so the length fits.
    let count = u32::try_from(lists.len()).unwrap_or_default();
    let call = Interface::vtable(queue).ExecuteCommandLists;
    // SAFETY: `queue` is live, and the array holds `count` PC lists or nulls.
    unsafe { call(queue.as_raw(), count, lists.as_ptr()) };
}

/// Source: assumed from PC `ID3D12CommandQueue::Signal`, position 14.
///
/// # Safety
///
/// `this` is an object retax made, and `fence` one or null.
unsafe extern "system" fn signal(this: *mut c_void, fence: *mut c_void, value: u64) -> HRESULT {
    const METHOD: &str = "command queue method 14";
    // SAFETY: the program passes the object it calls the method on.
    let queue = unsafe { pc_of_queue(this, METHOD) };
    // SAFETY: the program passes a fence it got from retax, or null.
    let fence = unsafe { object::pc_pointer::<ID3D12Fence>(fence, Kind::Fence, METHOD) };
    let call = Interface::vtable(queue).Signal;
    // SAFETY: `queue` is live, and `fence` is a PC fence or null.
    unsafe { call(queue.as_raw(), fence, value) }
}
