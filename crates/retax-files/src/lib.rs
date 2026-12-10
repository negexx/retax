//! The title drive `G:` of a console, for Windows x64. A title finds the files of its package there, and under retax they
//! are the files of the program's folder. `route` is the rule that says which paths are on the drive, and where in the
//! folder each one is.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

mod path;

pub use path::{Route, route};
