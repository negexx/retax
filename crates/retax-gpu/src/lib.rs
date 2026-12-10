//! Graphics for retax: the console's Direct3D 12 calls, made on a PC Direct3D 12 device, which is on an AMD card
//! unless Windows' software device is asked for. The program gets retax's own objects, whose method tables have the
//! console's shape; a method retax does not implement stops the run.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

mod adapter;
#[cfg(test)]
mod child;
mod device;
mod kind;
mod list;
mod memory;
mod object;
mod pipeline;
mod queue;
mod resource;
mod stop;

pub use adapter::{AMD_VENDOR_ID, AdapterInfo, DeviceChoice, NO_AMD_CARD, pick_amd};
pub use device::{LIBRARY, amd_adapter_present, create_device, functions, set_device_choice};
pub use stop::set_stop_hook;
