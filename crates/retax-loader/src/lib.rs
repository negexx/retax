//! Loads a 64-bit Windows program into this process. Its unsafe code is here, apart from the one call to `Loaded::run`
//! in the `retax` command.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

mod checks;
mod error;
mod host;
mod image;
mod imports;
mod memory;
mod missing;
mod modules;
mod process;
mod stop;
mod threads;
mod tls;

pub use checks::{MAX_IMAGE_SIZE, check_library, check_supported, entry_rva, library_entry_rva};
pub use error::LoadError;
pub use host::{
    HOST_EXPORT, HOST_IMAGE_BASE, HOST_LOAD_FAILED, HOST_STACK_RESERVE, host_exe, program_tls,
};
pub use image::{Protection, exception_table, layout, protection_plan, relocate};
pub use imports::{
    Slot, StandIn, Symbol, missing_stand_ins, resolve_imports, resolve_libraries, system_resolver,
    write_slots,
};
pub use missing::LoadOptions;
pub use modules::{FindLibrary, MAX_MODULES, discovery_names, module_names};
pub use process::{Loaded, load, load_with_libraries, load_with_options, quiet_crash_dialogs};
pub use stop::end_now;
pub use threads::{
    DllEntry, HelperTls, TlsRoutine, forward_thread_events, load_helper, run_stop_routines,
    thread_events_open,
};
pub use tls::{
    HELPER_IMAGE_BASE, HELPER_INDEX_RVA, MAX_TLS_TEMPLATE, TlsPlan, helper_dll, tls_plan,
};
