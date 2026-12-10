//! Measures whether Direct3D 12 lets the graphics card of this PC use memory that a program made. It is run by hand,
//! never in CI, and its printed lines are what ADR 0007 records.
//!
//! The test runs this binary again once for each case, with `RETAX_HEAP_CASE` set, so a case that removes the device or
//! hangs does not lose the results printed before it. With the variable set by hand, only that case runs.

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
use std::fmt::Display;
use std::io::{self, Write};
use std::process::Command;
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
#[expect(dead_code, reason = "the cases that open a heap print it")]
fn memory_line() -> String {
    const MIB: u32 = 1024 * 1024;
    let mut status = MEMORYSTATUSEX {
        dwLength: u32::try_from(size_of::<MEMORYSTATUSEX>()).expect("the size fits"),
        ..Default::default()
    };
    // SAFETY: `status` is a local whose length field holds its size.
    unsafe { GlobalMemoryStatusEx(&raw mut status) }.expect("the memory status is read");
    let mut performance = PERFORMANCE_INFORMATION::default();
    let size = u32::try_from(size_of::<PERFORMANCE_INFORMATION>()).expect("the size fits");
    // SAFETY: `performance` is a local of the size passed.
    unsafe { GetPerformanceInfo(&raw mut performance, size) }.expect("the commit total is read");
    format!(
        "avail {} MiB, commit {} MiB",
        status.ullAvailPhys / u64::from(MIB),
        // The total is in pages.
        performance.CommitTotal * performance.PageSize / MIB as usize
    )
}

/// The first graphics card with vendor 0x1002 that is not a software device. The loop is the test's own, because the
/// measurement is about Direct3D 12 and does not go through retax.
fn amd_adapter() -> Option<IDXGIAdapter1> {
    // SAFETY: the call has no pointer arguments; the binding owns the factory it returns.
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }
        .expect("the DXGI factory is made");
    for index in 0..u32::MAX {
        // SAFETY: any index may be asked for; one past the last adapter gives `DXGI_ERROR_NOT_FOUND`.
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => panic!("listing the adapters failed: {error}"),
        };
        // SAFETY: `adapter` is a live adapter.
        let description = unsafe { adapter.GetDesc1() }.expect("the adapter's description is read");
        if description.VendorId == 0x1002
            && (description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0.cast_unsigned()) == 0
        {
            return Some(adapter);
        }
    }
    None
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

/// Runs one case in this process.
fn run_case(case: &str) {
    let Some(adapter) = amd_adapter() else {
        print_line(format_args!("{case}: no AMD card"));
        return;
    };
    match case {
        "feature" => feature(case, &device(&adapter)),
        _ => print_line(format_args!("{case}: not built yet")),
    }
}

/// Prints what the numbers were measured on.
fn header() {
    let version = Command::new("cmd")
        .args(["/c", "ver"])
        .output()
        .expect("cmd runs");
    print_line(format_args!(
        "header: windows {}",
        String::from_utf8_lossy(&version.stdout).trim()
    ));
    if let Some(adapter) = amd_adapter() {
        // SAFETY: `adapter` is a live adapter.
        let description = unsafe { adapter.GetDesc1() }.expect("the adapter's description is read");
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
    } else {
        print_line("header: adapter no AMD card");
    }
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    print_line(format_args!("header: profile {profile}"));
}

/// Runs `case` in a child process, which prints into this one's output, and says how the child ended.
fn run_child(case: &str) {
    let mut child = Command::new(env::current_exe().expect("the path of this test binary"))
        .args([
            "existing_heaps_on_this_pc",
            "--exact",
            "--ignored",
            "--nocapture",
            "-q",
        ])
        .env(CASE, case)
        .spawn()
        .expect("the test binary runs");
    let start = Instant::now();
    while start.elapsed() < CASE_LIMIT {
        if let Ok(Some(status)) = child.try_wait() {
            report(case, "exit", status.code().unwrap_or(-1));
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    // A child that ends between the last poll and here cannot be killed, which is not a failure.
    let _ = child.kill();
    let _ = child.wait();
    report(
        case,
        "timed out after",
        format_args!("{} s", CASE_LIMIT.as_secs()),
    );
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
        run_child(case);
    }
}
