//! A stop waits for the thread notifications that are running on other threads before it calls the process detach, so
//! that a module does not get the two calls at once. It does not wait for a notification of its own thread. This file
//! holds one test, because forwarding is process-wide and this test must be the one that starts it.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use retax_loader::{TlsRoutine, forward_thread_events, run_stop_routines, thread_events_open};
use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_DETACH, DLL_THREAD_DETACH};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// How long the slow routine stays inside its thread detach.
const SLOW: Duration = Duration::from_millis(200);

/// The id of the thread whose exit the routine under test acts on. Zero is no thread.
static TARGET: AtomicU32 = AtomicU32::new(0);

/// Set when the slow routine is inside the thread detach of the target thread, and when it is about to leave it.
static ENTERED: AtomicBool = AtomicBool::new(false);
static LEFT: AtomicBool = AtomicBool::new(false);

/// Set by the slow routine's process detach: that it was called, and whether the thread detach had been left by then.
static STOPPED: AtomicBool = AtomicBool::new(false);
static LEFT_BEFORE_STOP: AtomicBool = AtomicBool::new(false);

/// How long the stop that was made from inside a notification took, in milliseconds. `u64::MAX` until it returns.
static OWN_STOP_MILLIS: AtomicU64 = AtomicU64::new(u64::MAX);

/// A routine whose thread detach, on the target thread, takes `SLOW`.
///
/// # Safety
///
/// Forwarding calls this with the arguments that `forward_thread_events` documents. It reads neither pointer.
unsafe extern "system" fn slow(_module: *mut c_void, reason: u32, _reserved: *mut c_void) {
    if reason == DLL_THREAD_DETACH && current_thread() == TARGET.load(Ordering::SeqCst) {
        ENTERED.store(true, Ordering::SeqCst);
        thread::sleep(SLOW);
        LEFT.store(true, Ordering::SeqCst);
    } else if reason == DLL_PROCESS_DETACH {
        LEFT_BEFORE_STOP.store(LEFT.load(Ordering::SeqCst), Ordering::SeqCst);
        STOPPED.store(true, Ordering::SeqCst);
    }
}

/// A routine that stops forwarding from inside the thread detach of the target thread, and times the stop.
///
/// # Safety
///
/// Forwarding calls this with the arguments that `forward_thread_events` documents. It reads neither pointer.
unsafe extern "system" fn stops(_module: *mut c_void, reason: u32, _reserved: *mut c_void) {
    if reason == DLL_THREAD_DETACH && current_thread() == TARGET.load(Ordering::SeqCst) {
        let start = Instant::now();
        let stopped = run_stop_routines();
        let millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        if stopped {
            OWN_STOP_MILLIS.store(millis, Ordering::SeqCst);
        }
    }
}

#[test]
fn a_stop_waits_for_the_notifications_of_other_threads_and_not_for_its_own() {
    // SAFETY: `slow` is sound to call on any thread until the process ends: it only uses atomics and sleeps. The module
    // value is passed on and never read.
    unsafe { forward_thread_events(0x1234, vec![slow as TlsRoutine]) }.expect("forwarding starts");
    thread_events_open();

    let leaving = thread::spawn(|| TARGET.store(current_thread(), Ordering::SeqCst));
    let start = Instant::now();
    while !ENTERED.load(Ordering::SeqCst) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the thread's detach reaches the routine"
        );
        thread::sleep(Duration::from_millis(1));
    }
    assert!(run_stop_routines(), "the stop runs the routines");
    assert!(
        STOPPED.load(Ordering::SeqCst),
        "the process detach is called"
    );
    assert!(
        LEFT_BEFORE_STOP.load(Ordering::SeqCst),
        "the process detach comes after the running thread detach has returned"
    );
    leaving.join().expect("the thread does not panic");

    // SAFETY: `stops` is sound to call on any thread until the process ends: it uses atomics and stops forwarding,
    // which may be done from inside a routine. The module value is passed on and never read.
    unsafe { forward_thread_events(0x1234, vec![stops as TlsRoutine]) }
        .expect("forwarding restarts after the stop");
    thread_events_open();
    thread::spawn(|| TARGET.store(current_thread(), Ordering::SeqCst))
        .join()
        .expect("the thread does not panic");
    let millis = OWN_STOP_MILLIS.load(Ordering::SeqCst);
    assert!(
        millis < 2000,
        "a stop from inside a notification does not wait for itself: {millis} ms"
    );
}

/// The id of the calling thread.
fn current_thread() -> u32 {
    // SAFETY: GetCurrentThreadId takes no arguments and only reads the calling thread's id.
    unsafe { GetCurrentThreadId() }
}
