//! The helper DLL is loaded for real. Windows must set up its per-thread data on a thread that existed
//! before the load, on the loading thread, and on a thread created after the load.

#![allow(
    clippy::expect_used,
    reason = "the helpers below are not test functions, so clippy.toml's test allowances do not cover them; a failed setup should stop the test"
)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::mpsc;
use std::thread;

use retax_loader::{HelperTls, load_helper};

#[test]
fn per_thread_data_reaches_threads_before_and_after_the_load() {
    let template: Vec<u8> = (1..=48).collect();

    // Thread A exists before the load. It reports that it is running, so the load cannot start before
    // Windows has finished setting up A's thread. It hands the handle back, so the module stays loaded.
    let (ready_tx, ready_rx) = mpsc::channel();
    let (handle_tx, handle_rx) = mpsc::channel::<HelperTls>();
    let thread_a = thread::spawn(move || {
        ready_tx
            .send(())
            .expect("the test waits for the ready signal");
        let helper = handle_rx.recv().expect("the test sends the handle");
        // SAFETY: thread A was started by `thread::spawn`, a normal thread start, before the load.
        let data = unsafe { helper.data_on_this_thread() };
        (data, helper)
    });
    ready_rx.recv().expect("thread A is running");

    let folder = fresh_dir();
    let first = load_helper(&folder, &template, 0).expect("the helper DLL loads");
    // SAFETY: the test body runs on a thread that Rust's test harness started, a normal thread start.
    let on_loader = unsafe { first.data_on_this_thread() };
    assert_eq!(
        on_loader,
        Some(template.clone()),
        "the loading thread has the data"
    );

    handle_tx
        .send(first)
        .expect("thread A is waiting for the handle");
    let (on_thread_a, first) = thread_a.join().expect("thread A does not panic");
    assert_eq!(
        on_thread_a,
        Some(template.clone()),
        "a thread created before the load has the data"
    );

    // Thread B gets the handle too, and hands it back, so the module stays loaded until the test ends.
    let thread_b = thread::spawn(move || {
        // SAFETY: thread B was started by `thread::spawn` after the load, a normal thread start.
        let data = unsafe { first.data_on_this_thread() };
        (data, first)
    });
    let (on_thread_b, first) = thread_b.join().expect("thread B does not panic");
    assert_eq!(
        on_thread_b,
        Some(template.clone()),
        "a thread created after the load has the data"
    );

    let second_template = vec![0x77u8; 16];
    let second = load_helper(&folder, &second_template, 0).expect("a second helper DLL loads");
    assert_ne!(
        second.slot(),
        first.slot(),
        "the second module has its own slot"
    );
    // SAFETY: the test body runs on a thread that Rust's test harness started, a normal thread start.
    let on_second = unsafe { second.data_on_this_thread() };
    assert_eq!(on_second, Some(second_template));

    let third = load_helper(&folder, &[], 0).expect("a helper DLL with no data loads");
    assert_ne!(
        third.slot(),
        first.slot(),
        "the third module has its own slot"
    );
    assert_ne!(
        third.slot(),
        second.slot(),
        "the third module has its own slot"
    );
    // SAFETY: the test body runs on a thread that Rust's test harness started, a normal thread start.
    let on_third = unsafe { third.data_on_this_thread() };
    assert_eq!(on_third, Some(Vec::new()));

    assert_eq!(dll_count(&folder), 3, "each load wrote one DLL");
}

#[test]
fn two_helper_dlls_keep_their_own_per_thread_data() {
    let first_template: Vec<u8> = (1..=48).collect();
    let second_template = vec![0x77u8; 16];

    let folder = fresh_dir();
    let first = load_helper(&folder, &first_template, 0).expect("the first helper DLL loads");
    let second = load_helper(&folder, &second_template, 0).expect("the second helper DLL loads");
    assert_ne!(
        first.slot(),
        second.slot(),
        "the two helper DLLs have different slots"
    );

    // SAFETY: the test body runs on a thread that Rust's test harness started, a normal thread start.
    let first_on_loader = unsafe { first.data_on_this_thread() };
    assert_eq!(
        first_on_loader,
        Some(first_template.clone()),
        "the loading thread has the first DLL's data"
    );
    // SAFETY: the test body runs on a thread that Rust's test harness started, a normal thread start.
    let second_on_loader = unsafe { second.data_on_this_thread() };
    assert_eq!(
        second_on_loader,
        Some(second_template.clone()),
        "the loading thread has the second DLL's data"
    );

    // Thread C is created after both loads. Both handles move into it and come back, so both modules
    // stay loaded until the test ends.
    let thread_c = thread::spawn(move || {
        // SAFETY: thread C was started by `thread::spawn` after both loads, a normal thread start.
        let first_data = unsafe { first.data_on_this_thread() };
        // SAFETY: thread C was started by `thread::spawn` after both loads, a normal thread start.
        let second_data = unsafe { second.data_on_this_thread() };
        (first_data, second_data, first, second)
    });
    let (first_on_thread, second_on_thread, _first, _second) =
        thread_c.join().expect("thread C does not panic");
    assert_eq!(
        first_on_thread,
        Some(first_template.clone()),
        "a thread created after the loads has the first DLL's data"
    );
    assert_eq!(
        second_on_thread,
        Some(second_template.clone()),
        "a thread created after the loads has the second DLL's data"
    );
    assert_ne!(
        first_on_thread, second_on_thread,
        "the two DLLs do not share data"
    );
}

/// A new, empty folder under this test target's temp folder, which Cargo sets for integration tests.
/// The DLLs are unloaded when the test's handles drop, after the checks, so this test does not remove the folder.
fn fresh_dir() -> PathBuf {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(base).expect("the test temp folder can be created");
    (0..100)
        .map(|n| base.join(format!("helper-load-{}-{n}", process::id())))
        .find(|dir| fs::create_dir(dir).is_ok())
        .expect("a free folder name is found")
}

/// The number of `.dll` files directly in `folder`.
fn dll_count(folder: &Path) -> usize {
    fs::read_dir(folder)
        .expect("the folder can be listed")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().and_then(OsStr::to_str) == Some("dll"))
        .count()
}
