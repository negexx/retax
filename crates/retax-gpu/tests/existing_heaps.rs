//! Measures whether Direct3D 12 lets the graphics card of this PC use memory that a program made. It is run by hand,
//! never in CI, and its printed lines are what ADR 0007 records.
//!
//! The test runs this binary again once for each case, with `RETAX_HEAP_CASE` set, so a case that removes the device or
//! hangs does not lose the results printed before it. With the variable set by hand, only that case runs.
//!
//! Run it with `--nocapture`. Without it the test harness captures the lines printed here, and shows none of them:
//! `cargo test -p retax-gpu --release --test existing_heaps -- --ignored --exact existing_heaps_on_this_pc --nocapture`

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "the helpers fail loudly, as test functions do, and multiply sizes that Windows reports"
)]

use std::env;
use std::fmt::{self, Display, Formatter};
use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_DATA_EXISTING_HEAPS, D3D12_FEATURE_EXISTING_HEAPS, D3D12CreateDevice,
    ID3D12Device3,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIDevice, IDXGIFactory4,
};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::core::Interface;

/// Names the case a child runs. Unset, the test is the parent that runs every case.
const CASE: &str = "RETAX_HEAP_CASE";

/// Names what the stand-in child does, in the tests of `run_child`. Unset, the stand-in does nothing.
const STAND_IN: &str = "RETAX_HEAP_STAND_IN";

/// The cases, in the order they run. The last one unmaps a page under an open heap, so it runs after the others.
const CASES: [&str; 10] = [
    "feature",
    "plain-64k",
    "plain-256m",
    "write-combined-64k",
    "write-combined-256m",
    "page-one",
    "pages-row",
    "pages-many",
    "page-remap",
    "page-unmap-open",
];

/// How long the parent waits for one case before it kills it.
const CASE_LIMIT: Duration = Duration::from_secs(300);

fn print_line(text: impl Display) {
    println!("{text}");
    io::stdout().flush().expect("stdout is flushed");
}

/// Prints one result of `case`.
fn report(case: &str, key: &str, value: impl Display) {
    print_line(format_args!("{case}: {key} {value}"));
}

/// The physical memory that is free, and the memory that every process together has committed.
fn memory_line() -> String {
    const MIB: u32 = 1024 * 1024;
    let mut status = MEMORYSTATUSEX {
        dwLength: u32::try_from(size_of::<MEMORYSTATUSEX>()).expect("the size fits"),
        ..Default::default()
    };
    // SAFETY: `status` is a local whose length field holds its size.
    unsafe { GlobalMemoryStatusEx(&raw mut status) }.expect("the memory status is read");
    let size = u32::try_from(size_of::<PERFORMANCE_INFORMATION>()).expect("the size fits");
    let mut performance = PERFORMANCE_INFORMATION {
        cb: size,
        ..Default::default()
    };
    // SAFETY: `performance` is a local whose `cb` field holds the size passed.
    unsafe { GetPerformanceInfo(&raw mut performance, size) }.expect("the commit total is read");
    format!(
        "avail {} MiB, commit {} MiB",
        status.ullAvailPhys / u64::from(MIB),
        // The total is in pages.
        performance.CommitTotal * performance.PageSize / MIB as usize
    )
}

/// The first graphics card with vendor 0x1002 that is not a software device, or `None` when there is none. The loop is
/// the test's own, because the measurement is about Direct3D 12 and does not go through retax. A failure to list the
/// cards is returned.
fn amd_adapter() -> windows::core::Result<Option<IDXGIAdapter1>> {
    // SAFETY: the call has no pointer arguments; the binding owns the factory it returns.
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
    for index in 0..u32::MAX {
        // SAFETY: any index may be asked for; one past the last adapter gives `DXGI_ERROR_NOT_FOUND`.
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => return Err(error),
        };
        // SAFETY: `adapter` is a live adapter.
        let description = unsafe { adapter.GetDesc1() }?;
        if description.VendorId == 0x1002
            && (description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned()) == 0
        {
            return Ok(Some(adapter));
        }
    }
    Ok(None)
}

fn device(adapter: &IDXGIAdapter1) -> ID3D12Device3 {
    let mut device: Option<ID3D12Device3> = None;
    // SAFETY: the adapter is live, and `device` is a local that receives the new device.
    unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &raw mut device) }
        .expect("the card makes a device");
    device.expect("a device was returned")
}

/// Whether the card's driver says it can open memory that a program made.
fn feature(case: &str, device: &ID3D12Device3) {
    let mut data = D3D12_FEATURE_DATA_EXISTING_HEAPS::default();
    let size = u32::try_from(size_of_val(&data)).expect("the size fits");
    // SAFETY: `data` is a local of the structure that this feature fills, and `size` is its size.
    unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_EXISTING_HEAPS, (&raw mut data).cast(), size)
    }
    .expect("the feature is asked about");
    let answer = if data.Supported.as_bool() {
        "yes"
    } else {
        "no"
    };
    report(case, "supported", answer);
}

/// Runs one case in this process. A name that is not a case fails here, before the card is asked.
fn run_case(case: &str) {
    assert!(
        CASES.contains(&case),
        "RETAX_HEAP_CASE names no case: {case:?}; the cases are {CASES:?}"
    );
    let Some(adapter) = amd_adapter().expect("the graphics cards are listed") else {
        print_line(format_args!("{case}: no AMD card"));
        return;
    };
    match case {
        "feature" => feature(case, &device(&adapter)),
        _ => print_line(format_args!("{case}: not built yet")),
    }
}

/// Prints what the numbers were measured on. A part that cannot be read is printed as that, and the cases still run.
fn header() {
    match Command::new("cmd").args(["/c", "ver"]).output() {
        Ok(version) => print_line(format_args!(
            "header: windows {}",
            String::from_utf8_lossy(&version.stdout).trim()
        )),
        Err(error) => print_line(format_args!("header: windows unknown {error}")),
    }
    match amd_adapter() {
        Ok(Some(adapter)) => {
            // SAFETY: `adapter` is a live adapter.
            match unsafe { adapter.GetDesc1() } {
                Ok(description) => {
                    let name = description
                        .Description
                        .split(|&unit| unit == 0)
                        .next()
                        .unwrap_or_default();
                    print_line(format_args!(
                        "header: adapter {} device {:#06x}",
                        String::from_utf16_lossy(name),
                        description.DeviceId
                    ));
                }
                Err(error) => print_line(format_args!("header: adapter unknown {error}")),
            }
            // SAFETY: `adapter` is a live adapter, and the interface ID is a constant.
            match unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) } {
                Ok(driver) => {
                    let driver = driver.cast_unsigned();
                    print_line(format_args!(
                        "header: driver {}.{}.{}.{}",
                        driver >> 48,
                        (driver >> 32) & 0xFFFF,
                        (driver >> 16) & 0xFFFF,
                        driver & 0xFFFF
                    ));
                }
                Err(error) => print_line(format_args!(
                    "header: driver unknown {:#010x}",
                    error.code().0
                )),
            }
        }
        Ok(None) => print_line("header: adapter no AMD card"),
        Err(error) => print_line(format_args!("header: adapter unknown {error}")),
    }
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    print_line(format_args!("header: profile {profile}"));
}

/// How a child ended. The parent prints it after the name of the case.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// The child ended before its limit, with this code.
    Exited(i32),
    /// The child was still running at its limit, and was killed.
    TimedOut(Duration),
    /// The child was still running at its limit, and could not be killed.
    KillFailed(Duration, String),
    /// The child's state could not be read.
    WaitFailed(String),
}

impl Display for Outcome {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exited(code) => write!(f, "exit {code}"),
            Self::TimedOut(limit) => write!(f, "timed out after {} s", limit.as_secs()),
            Self::KillFailed(limit, error) => write!(
                f,
                "timed out after {} s, and could not be killed: {error}",
                limit.as_secs()
            ),
            Self::WaitFailed(error) => write!(f, "could not read the child's state: {error}"),
        }
    }
}

/// The command that runs `case` in a child: this test binary, once, with the case named.
fn case_command(case: &str) -> Command {
    let mut command = Command::new(env::current_exe().expect("the path of this test binary"));
    command
        .args([
            "existing_heaps_on_this_pc",
            "--exact",
            "--ignored",
            "--nocapture",
            "-q",
        ])
        .env(CASE, case);
    command
}

/// Runs the child that `command` describes, and waits up to `limit` for it to end. A child still running at the limit
/// is killed, and the outcome says whether that worked. The caller prints the outcome.
fn run_child(command: &mut Command, limit: Duration) -> Outcome {
    let mut child = command.spawn().expect("the child runs");
    let start = Instant::now();
    while start.elapsed() < limit {
        match child.try_wait() {
            Ok(Some(status)) => return Outcome::Exited(status.code().unwrap_or(-1)),
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(error) => return Outcome::WaitFailed(error.to_string()),
        }
    }
    // This look comes after the limit, so a child that ended in the last interval is not a time-out.
    match child.try_wait() {
        Ok(Some(status)) => Outcome::Exited(status.code().unwrap_or(-1)),
        Ok(None) => match child.kill() {
            Ok(()) => Outcome::TimedOut(limit),
            // A child that could not be killed is not waited for: the wait would block for ever.
            Err(error) => Outcome::KillFailed(limit, error.to_string()),
        },
        Err(error) => Outcome::WaitFailed(error.to_string()),
    }
}

#[test]
#[ignore = "run by hand on a PC with an AMD card: docs/plans/2026-12-10-gpu-memory-setup.md"]
fn existing_heaps_on_this_pc() {
    if let Ok(case) = env::var(CASE) {
        run_case(&case);
        return;
    }
    header();
    for case in CASES {
        if Some(&case) == CASES.last() {
            print_line(
                "--- every other case is done; the next case unmaps a page under an open heap",
            );
        }
        print_line(format_args!("--- {case}"));
        let outcome = run_child(&mut case_command(case), CASE_LIMIT);
        print_line(format_args!("{case}: {outcome}"));
    }
}

/// The stand-in that the tests of `run_child` run as a child: this test binary, which ends with code 7 or sleeps past any
/// limit, as `STAND_IN` says. Unset, it does nothing, so a normal run passes it.
#[test]
fn stand_in_child() {
    match env::var(STAND_IN).as_deref() {
        Ok("exit") => std::process::exit(7),
        Ok("sleep") => thread::sleep(Duration::from_secs(60)),
        _ => {}
    }
}

/// The command that runs the stand-in as a child, which does what `behaviour` names. Its output is dropped.
fn stand_in_command(behaviour: &str) -> Command {
    let mut command = Command::new(env::current_exe().expect("the path of this test binary"));
    command
        .args(["stand_in_child", "--exact"])
        .env(STAND_IN, behaviour)
        .stdout(Stdio::null());
    command
}

#[test]
fn a_child_that_ends_is_reported_with_its_code() {
    let outcome = run_child(&mut stand_in_command("exit"), Duration::from_secs(60));
    assert_eq!(outcome, Outcome::Exited(7));
}

#[test]
fn a_child_that_outlives_the_limit_is_killed() {
    let limit = Duration::from_millis(200);
    let outcome = run_child(&mut stand_in_command("sleep"), limit);
    assert_eq!(outcome, Outcome::TimedOut(limit));
}

#[test]
#[should_panic(expected = "names no case")]
fn an_unknown_case_is_refused_before_the_card_is_asked() {
    run_case("no-such-case");
}

#[test]
fn the_memory_line_reads_the_commit_total() {
    assert!(memory_line().contains(", commit "));
}
