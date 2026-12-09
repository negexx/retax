//! Loads a 64-bit Windows program into this process. The only crate in retax with unsafe code.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

mod error;
mod tls;

pub use error::LoadError;
pub use tls::{HELPER_IMAGE_BASE, HELPER_INDEX_RVA, MAX_TLS_TEMPLATE, helper_dll};
