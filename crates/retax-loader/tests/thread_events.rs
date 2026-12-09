//! Forwards thread starts and exits to a program's routines through retax's own TLS callback. This file
//! holds one test, because forwarding starts once per process and this test must be the one that starts it.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;

use retax_loader::{
    LoadError, TlsRoutine, forward_thread_events, run_stop_routines, thread_events_open,
};
use windows_sys::Win32::System::SystemServices::{
    DLL_PROCESS_DETACH, DLL_THREAD_ATTACH, DLL_THREAD_DETACH,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// The most events that `record` keeps. Later events are dropped.
const CAPACITY: usize = 64;

/// Each event that `record` stored: the reason in the high 32 bits and the thread id in the low 32 bits.
static EVENTS: [AtomicU64; CAPACITY] = [const { AtomicU64::new(0) }; CAPACITY];

/// How many times `record` has been called. This can be more than `CAPACITY`.
static CURSOR: AtomicUsize = AtomicUsize::new(0);

/// The routine under test. It stores the reason and the calling thread's id. It only uses atomics, so it
/// does not panic, allocate or block.
///
/// # Safety
///
/// Forwarding calls this with the arguments that `forward_thread_events` documents. It reads neither pointer.
unsafe extern "system" fn record(_module: *mut c_void, reason: u32, _reserved: *mut c_void) {
    let slot = CURSOR.fetch_add(1, Ordering::AcqRel);
    if let Some(event) = EVENTS.get(slot) {
        event.store(pack(reason, current_thread()), Ordering::Release);
    }
}

#[test]
fn routines_see_thread_starts_and_exits_once_forwarding_starts() {
    // Windows runs a new thread's TLS callbacks before the thread's own code. Thread E reports from its own
    // code, so its start event has already happened when forwarding begins, and it cannot be forwarded.
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let early = thread::spawn(move || {
        ready_tx
            .send(())
            .expect("the test waits for the ready report");
        release_rx.recv().expect("the test releases thread E");
        current_thread()
    });
    ready_rx.recv().expect("thread E is running");

    // SAFETY: `record` is sound to call on any thread until the process ends, which is what forwarding needs.
    // The module value is passed on and never read.
    unsafe { forward_thread_events(0x1234, vec![record as TlsRoutine]) }
        .expect("forwarding starts");
    // `run` opens thread events once the process-start routines have returned. This test has no process-start
    // call, so it opens them here, after forwarding starts.
    thread_events_open();

    let late = thread::spawn(current_thread)
        .join()
        .expect("thread N does not panic");
    release_tx.send(()).expect("thread E is waiting");
    let early_id = early.join().expect("thread E does not panic");

    let seen = events();
    assert!(
        seen.contains(&(DLL_THREAD_ATTACH, late)),
        "a thread started after forwarding gets an attach event: {seen:?}"
    );
    assert!(
        seen.contains(&(DLL_THREAD_DETACH, late)),
        "a thread that exits gets a detach event: {seen:?}"
    );
    assert!(
        seen.contains(&(DLL_THREAD_DETACH, early_id)),
        "a thread started before forwarding gets a detach event when it exits: {seen:?}"
    );
    assert!(
        !seen.contains(&(DLL_THREAD_ATTACH, early_id)),
        "a thread started before forwarding gets no attach event: {seen:?}"
    );

    // A second start is refused while the first is active. The stop below clears the stored routines, so a
    // start after the stop would succeed and this check has to come first.
    // SAFETY: the same routine and contract as above. The call must be refused and install nothing.
    let second = unsafe { forward_thread_events(0x5678, vec![record as TlsRoutine]) };
    assert_eq!(
        second,
        Err(LoadError::Refused(
            "a program has already been loaded in this process".to_string()
        )),
        "a second forwarding is refused"
    );

    let test_thread = current_thread();
    assert!(run_stop_routines(), "the stop runs the routines once");
    let after_stop = events();
    assert!(
        after_stop.contains(&(DLL_PROCESS_DETACH, test_thread)),
        "the stop reaches the routines with reason 0 on the calling thread: {after_stop:?}"
    );
    assert!(!run_stop_routines(), "a second stop finds nothing to run");
    assert_eq!(events(), after_stop, "a second stop adds no event");

    // A start after the last stop is accepted, and the stop after it reaches the routines again.
    // SAFETY: `record` is sound to call on any thread until the process ends, which is what forwarding needs.
    // The module value is passed on and never read.
    unsafe { forward_thread_events(0x9abc, vec![record as TlsRoutine]) }
        .expect("a start after a stop is accepted");
    assert!(
        run_stop_routines(),
        "the stop after the restart runs the routines once"
    );
}

/// The events that `record` has stored so far, as `(reason, thread id)` pairs, in the order they were stored.
fn events() -> Vec<(u32, u32)> {
    let count = CURSOR.load(Ordering::Acquire).min(CAPACITY);
    EVENTS
        .iter()
        .take(count)
        .map(|event| unpack(event.load(Ordering::Acquire)))
        .collect()
}

/// Packs a reason and a thread id into one event.
fn pack(reason: u32, thread: u32) -> u64 {
    (u64::from(reason) << 32) | u64::from(thread)
}

/// Splits an event back into its reason and its thread id.
#[allow(
    clippy::expect_used,
    reason = "pack puts one u32 in each half of the event, so neither conversion can fail"
)]
fn unpack(event: u64) -> (u32, u32) {
    let reason = u32::try_from(event >> 32).expect("the high 32 bits hold the reason");
    let thread =
        u32::try_from(event & u64::from(u32::MAX)).expect("the low 32 bits hold the thread id");
    (reason, thread)
}

/// The id of the calling thread.
fn current_thread() -> u32 {
    // SAFETY: GetCurrentThreadId takes no arguments and only reads the calling thread's id.
    unsafe { GetCurrentThreadId() }
}
