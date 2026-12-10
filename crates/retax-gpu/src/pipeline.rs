//! Root signatures and pipeline states. They have no method of their own yet, and the device makes them. The function
//! that writes a root signature out as bytes is here too.

use std::ffi::c_void;

use windows::Win32::Foundation::S_OK;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_VERSIONED_ROOT_SIGNATURE_DESC, D3D12SerializeVersionedRootSignature,
};
use windows::core::HRESULT;

use crate::object::{self, Table};

pub(crate) static ROOT_SIGNATURE_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
]);

pub(crate) static PIPELINE_STATE_TABLE: Table = object::table(&[
    (1, object::add_ref as *const ()),
    (2, object::release as *const ()),
]);

/// The description holds no objects, so it is passed as it is. The blobs are the PC's own, not wrapped.
///
/// Source: PC function of the same name; blob shape assumed PC.
///
/// # Safety
///
/// The arguments are as the PC function asks.
pub(crate) unsafe extern "system" fn d3d12_serialize_versioned_root_signature(
    desc: *const D3D12_VERSIONED_ROOT_SIGNATURE_DESC,
    blob: *mut *mut c_void,
    error_blob: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: the program passes the pointers the PC function takes. An `Option` of a blob is one pointer wide, with
    // null as `None`, so the program's places for the blobs have the layout the binding writes.
    let result =
        unsafe { D3D12SerializeVersionedRootSignature(desc, blob.cast(), Some(error_blob.cast())) };
    result.map_or_else(|error| error.code(), |()| S_OK)
}
