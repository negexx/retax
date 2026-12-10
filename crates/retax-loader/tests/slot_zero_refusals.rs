//! `load_with_options` with `program_in_slot_zero`: the loads that are refused. Nothing runs, and a refused load leaves
//! neither memory nor the process's claim behind. A load takes the process while it works, and both tests use the same
//! address, so they take turns on `SERIAL`. The load that succeeds is in `slot_zero_load.rs`.

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

mod common;

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::ptr::with_exposed_provenance;
use std::sync::{Mutex, MutexGuard, PoisonError};

use common::program::{program, program_with_thread_routine, put};
use retax_loader::{LoadError, LoadOptions, Loaded, StandIn, Symbol, load_with_options};
use windows_sys::Win32::System::Memory::{
    MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc, VirtualFree,
};

/// The preferred base of the test program.
const PROGRAM_BASE: usize = 0x1_4000_0000;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The stand-in for `standin.dll` `Answer`. Every load here is refused, so nothing calls it.
extern "system" fn answer() -> u32 {
    0
}

/// Loads `program` to run in slot 0. A helper DLL, if the load wrote one, would be in `folder`.
fn load_in_slot_zero(program: &[u8], folder: &Path) -> Result<Loaded, LoadError> {
    let stand_ins = [StandIn {
        library: "standin.dll",
        symbol: Symbol::Name("Answer"),
        address: answer as *const () as usize,
    }];
    let options = LoadOptions {
        program_in_slot_zero: true,
        ..LoadOptions::default()
    };
    load_with_options(program, &stand_ins, &mut |_| Ok(None), folder, options)
}

/// A new, empty folder under this test target's temp folder. The name carries the test's name and the process id.
fn fresh_folder(name: &str) -> PathBuf {
    let folder =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("slot-zero-{name}-{}", process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the test folder can be created");
    folder
}

/// A reservation of the test's own, which is released when it drops.
struct Held(*mut c_void);

impl Held {
    fn at(address: usize) -> Self {
        // SAFETY: MEM_RESERVE takes free address space only. It fails on any other, so no memory in use is touched.
        let base = unsafe {
            VirtualAlloc(
                with_exposed_provenance(address),
                0x1000,
                MEM_RESERVE,
                PAGE_NOACCESS,
            )
        };
        assert_eq!(base.addr(), address, "the test reserves the address");
        Self(base)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: `self.0` is the reservation that `at` made, and nothing else frees it or holds a pointer into it.
        let _released = unsafe { VirtualFree(self.0, 0, MEM_RELEASE) };
    }
}

#[test]
fn a_program_whose_address_is_not_free_is_refused_by_name() {
    let _serial = serial();
    let _held = Held::at(PROGRAM_BASE);
    let folder = fresh_folder("taken");
    assert_eq!(
        load_in_slot_zero(&program(), &folder).expect_err("the address is held"),
        LoadError::Refused("the program's address 0x140000000 is not free".to_string())
    );
}

#[test]
fn a_program_with_an_image_base_of_zero_and_no_data_is_refused_by_name_and_gives_everything_back() {
    let _serial = serial();
    // The image base is the null address. This program has no per-thread data, so only the reservation is checked.
    let mut bytes = program();
    put(&mut bytes, 0x70, &0u64.to_le_bytes());
    let folder = fresh_folder("address-zero");
    let refused = LoadError::Refused(
        "the program's address 0x0 is null, so the image cannot be placed there".to_string(),
    );
    // A second load would be refused for the claim if the first kept it.
    for attempt in ["first", "second"] {
        assert_eq!(
            load_in_slot_zero(&bytes, &folder).expect_err("the null address is refused"),
            refused,
            "the {attempt} load"
        );
    }
    assert_eq!(
        fs::read_dir(&folder)
            .expect("the folder can be listed")
            .count(),
        0,
        "no helper DLL is written for the program"
    );
}

#[test]
fn a_program_whose_data_is_not_in_slot_zero_is_refused_and_gives_everything_back() {
    let _serial = serial();
    // The test binary owns slot 0, so it does not hold this program's data. The thread routine is in `.text`.
    let bytes = program_with_thread_routine(0x1_4000_1000);
    let folder = fresh_folder("other-data");
    let refused =
        LoadError::Refused("slot 0 does not hold the program's per-thread data".to_string());
    // A second load would be refused for the address if the first kept its memory, and for the claim if it kept that.
    for attempt in ["first", "second"] {
        assert_eq!(
            load_in_slot_zero(&bytes, &folder).expect_err("slot 0 belongs to the test binary"),
            refused,
            "the {attempt} load"
        );
    }
    assert_eq!(
        fs::read_dir(&folder)
            .expect("the folder can be listed")
            .count(),
        0,
        "no helper DLL is written for the program"
    );
}
