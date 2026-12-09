//! Graphics for retax: the console's Direct3D 12 calls, made on a PC Direct3D 12 device. This part chooses the
//! graphics adapter: an AMD card, unless Windows' software device is asked for.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

mod adapter;

pub use adapter::{AMD_VENDOR_ID, AdapterInfo, DeviceChoice, NO_AMD_CARD, pick_amd};
