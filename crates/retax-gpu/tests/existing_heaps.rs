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
use std::ffi::c_void;
use std::fmt::{self, Display, Formatter};
use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::ptr;
use std::slice;
use std::thread;
use std::time::{Duration, Instant};

use retax_xmem::{Failed, PAGE, PageTester};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_QUEUE_DESC, D3D12_FEATURE_DATA_EXISTING_HEAPS,
    D3D12_FEATURE_EXISTING_HEAPS, D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_READBACK,
    D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_FLAGS,
    D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_GENERIC_READ,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12CreateDevice, ID3D12CommandAllocator, ID3D12CommandList,
    ID3D12CommandQueue, ID3D12Device3, ID3D12Device13, ID3D12Fence, ID3D12GraphicsCommandList,
    ID3D12Heap, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIDevice, IDXGIFactory4,
};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, PAGE_WRITECOMBINE,
    VirtualAlloc, VirtualFree,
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

/// How long the risky case waits for one copy. Its text in the printed lines is `COPY_TIMED_OUT`.
const COPY_LIMIT: Duration = Duration::from_secs(10);
const COPY_TIMED_OUT: &str = "timed out after 10 s";

/// What the program's memory holds when a case starts.
const A: u8 = 0x11;
/// What the card writes into it.
const B: u8 = 0x5A;
/// What the program writes into it after the heap is open.
const C: u8 = 0xC3;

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

/// The byte at `offset` of a block filled with `seed`. It repeats every 251 bytes, a prime, so a copy that is shifted by
/// a page or another power of two does not match.
fn pattern(seed: u8, offset: usize) -> u8 {
    u8::try_from(offset % 251).unwrap_or(0) ^ seed
}

fn fill(bytes: &mut [u8], seed: u8) {
    for (offset, byte) in bytes.iter_mut().enumerate() {
        *byte = pattern(seed, offset);
    }
}

/// The offset of the first byte that is not the one `fill` puts there for `seed`.
fn first_wrong(bytes: &[u8], seed: u8) -> Option<usize> {
    bytes
        .iter()
        .enumerate()
        .position(|(offset, &byte)| byte != pattern(seed, offset))
}

/// `ok`, or where the bytes first differ from the pattern of `seed`.
fn verdict(bytes: &[u8], seed: u8) -> String {
    first_wrong(bytes, seed).map_or_else(|| "ok".to_owned(), |at| format!("wrong at {at}"))
}

/// The speed of `bytes` bytes in `time`, where a gigabyte is 1,000,000,000 bytes.
fn gigabytes_a_second(bytes: u64, time: Duration) -> f64 {
    let bytes = u32::try_from(bytes).expect("a size under 4 GiB");
    f64::from(bytes) / time.as_secs_f64() / 1e9
}

fn buffer_desc(bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
    }
}

/// The address of the bytes of `buffer`, an upload or readback buffer. It stays mapped until the buffer is released.
fn map(buffer: &ID3D12Resource) -> *mut u8 {
    let mut data = ptr::null_mut();
    // SAFETY: the buffer is one the CPU can reach, and `data` is a local that receives the address. No range says the
    // CPU may read all of it.
    unsafe { buffer.Map(0, None, Some(&raw mut data)) }.expect("the buffer is mapped");
    data.cast()
}

/// What the card's copies need: a direct queue, one list that is recorded again for each copy, and a fence.
struct Gpu {
    device: ID3D12Device3,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    /// The fence value of the copy before.
    next: u64,
}

impl Gpu {
    fn new(device: ID3D12Device3) -> Self {
        let desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        };
        // SAFETY: `desc` is a local that lives across the call.
        let queue: ID3D12CommandQueue =
            unsafe { device.CreateCommandQueue(&raw const desc) }.expect("a queue");
        // SAFETY: the call has no pointer arguments.
        let allocator: ID3D12CommandAllocator =
            unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
                .expect("an allocator");
        // SAFETY: the allocator is a live one of the list's type, and there is no first pipeline state.
        let list: ID3D12GraphicsCommandList = unsafe {
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
        }
        .expect("a command list");
        // A new list is open, and each copy starts by opening it again.
        // SAFETY: the list is open.
        unsafe { list.Close() }.expect("the list closes");
        // SAFETY: the call has no pointer arguments.
        let fence: ID3D12Fence =
            unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence");
        Self {
            device,
            queue,
            allocator,
            list,
            fence,
            next: 0,
        }
    }

    /// A committed buffer, in the state that its heap type starts in.
    fn buffer(&self, heap: D3D12_HEAP_TYPE, bytes: u64) -> ID3D12Resource {
        let properties = D3D12_HEAP_PROPERTIES {
            Type: heap,
            ..Default::default()
        };
        let desc = buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE);
        let state = match heap {
            D3D12_HEAP_TYPE_UPLOAD => D3D12_RESOURCE_STATE_GENERIC_READ,
            D3D12_HEAP_TYPE_READBACK => D3D12_RESOURCE_STATE_COPY_DEST,
            _ => D3D12_RESOURCE_STATE_COMMON,
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: the structures are locals that live across the call, and `buffer` receives the new resource.
        unsafe {
            self.device.CreateCommittedResource(
                &raw const properties,
                D3D12_HEAP_FLAG_NONE,
                &raw const desc,
                state,
                None,
                &raw mut buffer,
            )
        }
        .expect("a committed buffer");
        buffer.expect("a buffer was returned")
    }

    /// A buffer that is the first `bytes` bytes of `heap`. A heap of existing memory is a cross-adapter heap, which takes
    /// only resources with that flag.
    fn placed(&self, heap: &ID3D12Heap, bytes: u64) -> ID3D12Resource {
        let desc = buffer_desc(bytes, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER);
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: the heap is live, `desc` lives across the call, and `buffer` receives the new resource.
        unsafe {
            self.device.CreatePlacedResource(
                heap,
                0,
                &raw const desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &raw mut buffer,
            )
        }
        .expect("a buffer in the heap");
        buffer.expect("a buffer was returned")
    }

    /// A heap over the allocation that `address` is in.
    fn open(&self, address: *const c_void) -> windows::core::Result<ID3D12Heap> {
        // SAFETY: the call only looks the address up; what is not memory it can open gives an error.
        unsafe { self.device.OpenExistingHeapFromAddress(address) }
    }

    /// Records a copy of the first `bytes` bytes of `from` to `to` and hands it to the queue, which signals `next` when
    /// the card has done it. Gives the time of the handing over. Buffers need no barriers here: one in `COMMON` is promoted
    /// by its first use in a list, and decays when the list has run.
    fn submit(&mut self, from: &ID3D12Resource, to: &ID3D12Resource, bytes: u64) -> Instant {
        // SAFETY: every copy before this one is done: `copy` waits for it, and after a `copy_polled` that gave up no
        // further copy is made.
        unsafe { self.allocator.Reset() }.expect("the allocator is reset");
        // SAFETY: the list is closed, and the allocator is the live one it was made with.
        unsafe { self.list.Reset(&self.allocator, None) }.expect("the list is opened");
        // SAFETY: the list is open, and both buffers are live and hold at least `bytes` bytes.
        unsafe { self.list.CopyBufferRegion(to, 0, from, 0, bytes) };
        // SAFETY: the list is open.
        unsafe { self.list.Close() }.expect("the list closes");
        let lists = [Some(
            self.list
                .cast::<ID3D12CommandList>()
                .expect("a list is a command list"),
        )];
        self.next += 1;
        let start = Instant::now();
        // SAFETY: the one list is closed, and the caller keeps the buffers it copies until the card is done with them.
        unsafe { self.queue.ExecuteCommandLists(&lists) };
        // SAFETY: the fence is live.
        unsafe { self.queue.Signal(&self.fence, self.next) }.expect("the fence is signalled");
        start
    }

    /// Copies as `submit` does and waits for the card. The time is from handing the list to the queue until the card has
    /// done it.
    fn copy(&mut self, from: &ID3D12Resource, to: &ID3D12Resource, bytes: u64) -> Duration {
        let start = self.submit(from, to, bytes);
        // SAFETY: the fence is live; with no event the call returns once the value is reached.
        unsafe {
            self.fence
                .SetEventOnCompletion(self.next, HANDLE::default())
        }
        .expect("the copy is waited for");
        start.elapsed()
    }

    /// Copies as `submit` does and looks every 10 ms, for up to `limit`, whether the card has done it. It never blocks
    /// for longer. After `false` the list is still in use, so no further copy may be made. A removed device counts as
    /// done, because its fence reads `u64::MAX`.
    fn copy_polled(
        &mut self,
        from: &ID3D12Resource,
        to: &ID3D12Resource,
        bytes: u64,
        limit: Duration,
    ) -> bool {
        let start = self.submit(from, to, bytes);
        loop {
            // SAFETY: the fence is live.
            if unsafe { self.fence.GetCompletedValue() } >= self.next {
                return true;
            }
            if start.elapsed() >= limit {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// GB/s from the fastest of 5 copies.
    fn best_of_5(&mut self, from: &ID3D12Resource, to: &ID3D12Resource, bytes: u64) -> f64 {
        let fastest = (0..5)
            .map(|_| self.copy(from, to, bytes))
            .min()
            .expect("5 copies were made");
        gigabytes_a_second(bytes, fastest)
    }
}

/// Prints whether the card's device is still there.
fn device_line(case: &str, device: &ID3D12Device3) {
    // SAFETY: the call has no pointer arguments.
    match unsafe { device.GetDeviceRemovedReason() } {
        Ok(()) => report(case, "device", "ok"),
        Err(error) => report(
            case,
            "device",
            format_args!("removed {:#010x}", error.code().0),
        ),
    }
}

/// Prints that no heap could be opened.
fn open_failed(case: &str, error: &windows::core::Error) {
    report(
        case,
        "open",
        format_args!("failed {:#010x}", error.code().0),
    );
}

/// Opens a heap over the program's memory and checks that the program and the card see each other's bytes.
///
/// # Safety
///
/// `memory` must be the start of an allocation of `bytes` bytes that the CPU can read and write, that holds pattern `A`
/// and that nothing else uses until this returns.
unsafe fn check_heap(case: &str, gpu: &mut Gpu, memory: *mut u8, bytes: usize) {
    let open = |gpu: &Gpu| gpu.open(memory.cast_const().cast());
    // SAFETY: the caller says what `check_heap_with` asks for, and the heap of an allocation's address is over it.
    unsafe { check_heap_with(case, gpu, memory, bytes, A, open) };
}

/// The checks of `check_heap`, over the heap that `open` makes.
///
/// # Safety
///
/// `memory` must be the start of `bytes` bytes that the CPU can read and write, that hold the pattern of `first_seed`
/// and that nothing else uses until this returns. The heap that `open` makes must be over those bytes.
unsafe fn check_heap_with(
    case: &str,
    gpu: &mut Gpu,
    memory: *mut u8,
    bytes: usize,
    first_seed: u8,
    open: impl Fn(&Gpu) -> windows::core::Result<ID3D12Heap>,
) {
    let size = u64::try_from(bytes).expect("the size fits");
    report(case, "memory before", memory_line());
    let start = Instant::now();
    let opened = open(gpu);
    let time = start.elapsed();
    let heap = match opened {
        Ok(heap) => heap,
        Err(error) => {
            open_failed(case, &error);
            return;
        }
    };
    // SAFETY: the heap is live.
    let desc = unsafe { heap.GetDesc() };
    report(
        case,
        "open",
        format_args!(
            "ok in {} us, heap {} bytes",
            time.as_micros(),
            desc.SizeInBytes
        ),
    );
    report(case, "memory open", memory_line());

    // The buffers are dropped at the end of this block, so the memory line after it does not count them.
    {
        let placed = gpu.placed(&heap, size);
        let readback = gpu.buffer(D3D12_HEAP_TYPE_READBACK, size);
        let read = map(&readback).cast_const();
        gpu.copy(&placed, &readback, size);
        // SAFETY: the mapped buffer holds `bytes` bytes, and the card has finished writing them.
        let out = verdict(unsafe { slice::from_raw_parts(read, bytes) }, first_seed);
        report(case, "bytes out", out);

        let upload = gpu.buffer(D3D12_HEAP_TYPE_UPLOAD, size);
        // SAFETY: the mapped buffer holds `bytes` bytes, and the card does not use it yet.
        fill(unsafe { slice::from_raw_parts_mut(map(&upload), bytes) }, B);
        gpu.copy(&upload, &placed, size);
        // SAFETY: the caller's memory holds `bytes` bytes, and the card has finished writing them.
        let back = verdict(unsafe { slice::from_raw_parts(memory, bytes) }, B);
        report(case, "bytes back", back);

        // SAFETY: the caller's memory holds `bytes` bytes, and the card is idle.
        fill(unsafe { slice::from_raw_parts_mut(memory, bytes) }, C);
        gpu.copy(&placed, &readback, size);
        // SAFETY: the mapped buffer holds `bytes` bytes, and the card has finished writing them.
        let after = verdict(unsafe { slice::from_raw_parts(read, bytes) }, C);
        report(case, "writes after open", after);

        let video = gpu.buffer(D3D12_HEAP_TYPE_DEFAULT, size);
        let rate = gpu.best_of_5(&placed, &video, size);
        report(
            case,
            "in place read",
            format_args!("{rate:.2} GB/s ({bytes} bytes, best of 5)"),
        );
    }
    drop(heap);
    report(case, "memory released", memory_line());
    device_line(case, &gpu.device);
}

/// The speeds of the other way, with the card's own memory: how fast it reads there, and how fast the program's bytes get
/// there through an upload buffer.
///
/// # Safety
///
/// `memory` must be the start of `bytes` bytes that the CPU can read and that nothing writes until this returns.
unsafe fn video_memory(case: &str, gpu: &mut Gpu, memory: *const u8, bytes: usize) {
    let size = u64::try_from(bytes).expect("the size fits");
    let video = gpu.buffer(D3D12_HEAP_TYPE_DEFAULT, size);
    let other = gpu.buffer(D3D12_HEAP_TYPE_DEFAULT, size);
    let rate = gpu.best_of_5(&video, &other, size);
    report(case, "video memory read", format_args!("{rate:.2} GB/s"));

    let upload = gpu.buffer(D3D12_HEAP_TYPE_UPLOAD, size);
    let mapped = map(&upload);
    let fastest = (0..5)
        .map(|_| {
            let start = Instant::now();
            // SAFETY: both hold `bytes` bytes and do not overlap, and the card is idle.
            unsafe { ptr::copy_nonoverlapping(memory, mapped, bytes) };
            gpu.copy(&upload, &video, size);
            start.elapsed()
        })
        .min()
        .expect("5 copies were made");
    let rate = gigabytes_a_second(size, fastest);
    report(
        case,
        "copy into video memory",
        format_args!("{rate:.2} GB/s"),
    );
}

/// Measures `bytes` bytes from `VirtualAlloc` with `protect`. The 256 MB ordinary case also measures the card's own
/// memory.
fn ordinary(case: &str, gpu: &mut Gpu, bytes: usize, protect: PAGE_PROTECTION_FLAGS) {
    // SAFETY: new memory at a place that Windows chooses.
    let memory =
        unsafe { VirtualAlloc(None, bytes, MEM_COMMIT | MEM_RESERVE, protect) }.cast::<u8>();
    assert!(
        !memory.is_null(),
        "VirtualAlloc failed: {}",
        windows::core::Error::from_thread()
    );
    // SAFETY: the allocation holds `bytes` bytes that can be written, and only this function knows it.
    fill(unsafe { slice::from_raw_parts_mut(memory, bytes) }, A);
    // SAFETY: as above, and it now holds pattern A.
    unsafe { check_heap(case, gpu, memory, bytes) };
    if case == "plain-256m" {
        // SAFETY: the allocation holds `bytes` bytes, and nothing writes them now.
        unsafe { video_memory(case, gpu, memory, bytes) };
    }
    // SAFETY: `memory` starts the allocation, and the heap over it is released.
    unsafe { VirtualFree(memory.cast(), 0, MEM_RELEASE) }.expect("the memory is freed");
}

/// 64 KB pages of `retax-xmem` mapped in a row, which is how a program's memory looks under retax. What is reserved and
/// allocated stays until the process ends.
struct Row {
    tester: PageTester,
    base: usize,
    count: usize,
    numbers: Vec<u32>,
}

impl Row {
    /// `count` new pages, mapped read-write in a reservation of their own.
    fn new(count: usize) -> Self {
        let mut tester = PageTester::default();
        let base = tester
            .reserve(0, count * PAGE, false, PAGE_READWRITE.0)
            .expect("the pages are given a reservation");
        let numbers = tester.allocate(count).expect("the pages are allocated");
        tester
            .map_row(base, count, Some(&numbers))
            .expect("the pages are mapped");
        Self {
            tester,
            base,
            count,
            numbers,
        }
    }

    /// The address of the first page.
    fn memory(&self) -> *mut u8 {
        ptr::with_exposed_provenance_mut(self.base)
    }

    /// The bytes in the row.
    fn len(&self) -> usize {
        self.count * PAGE
    }

    /// Unmaps the pages. They keep their bytes, and `map_again` puts them back.
    fn try_unmap(&mut self) -> Result<(), Failed> {
        self.tester.map_row(self.base, self.count, None)
    }

    /// Maps the same pages at the same address.
    fn map_again(&mut self) -> Result<(), Failed> {
        self.tester
            .map_row(self.base, self.count, Some(&self.numbers))
    }

    fn unmap(mut self) {
        self.try_unmap().expect("the pages are unmapped");
    }
}

/// `ok`, or why the pages could not be mapped or unmapped.
fn map_verdict(result: Result<(), Failed>) -> String {
    result.map_or_else(|failed| format!("{failed:?}"), |()| "ok".to_owned())
}

/// Measures one page.
fn page_one(case: &str, gpu: &mut Gpu) {
    let row = Row::new(1);
    // SAFETY: the page is mapped read-write, and only this function knows it.
    fill(
        unsafe { slice::from_raw_parts_mut(row.memory(), row.len()) },
        A,
    );
    // SAFETY: as above, and it now holds pattern A.
    unsafe { check_heap(case, gpu, row.memory(), row.len()) };
    row.unmap();
}

/// Measures whether one heap can cover 4 pages mapped in a row: first how much `OpenExistingHeapFromAddress` covers, then
/// `OpenExistingHeapFromAddress1`, which takes a size, where the runtime has it.
fn pages_row(case: &str, gpu: &mut Gpu) {
    let row = Row::new(4);
    let memory = row.memory();
    let bytes = row.len();
    // SAFETY: the pages are mapped read-write, and only this function knows them.
    fill(unsafe { slice::from_raw_parts_mut(memory, bytes) }, A);
    match gpu.open(memory.cast_const().cast()) {
        Ok(heap) => {
            // SAFETY: the heap is live.
            let desc = unsafe { heap.GetDesc() };
            report(
                case,
                "one call",
                format_args!("covers {} bytes", desc.SizeInBytes),
            );
        }
        Err(error) => open_failed(case, &error),
    }
    match gpu.device.cast::<ID3D12Device13>() {
        Ok(device) => {
            let open = |_: &Gpu| {
                // SAFETY: the call only looks the range up; what is not memory it can open gives an error.
                unsafe { device.OpenExistingHeapFromAddress1(memory.cast_const().cast(), bytes) }
            };
            // SAFETY: the pages hold pattern A, only this function knows them, and the heap is over the same range.
            unsafe { check_heap_with(case, gpu, memory, bytes, A, open) };
        }
        Err(_) => report(case, "OpenExistingHeapFromAddress1", "not in this runtime"),
    }
    row.unmap();
}

/// Measures how long one heap for each of 10,000 pages takes to open and release.
fn pages_many(case: &str, gpu: &Gpu) {
    const COUNT: usize = 10_000;
    let row = Row::new(COUNT);
    report(case, "memory before", memory_line());
    let mut heaps = Vec::with_capacity(COUNT);
    let mut failure = None;
    let start = Instant::now();
    for page in 0..COUNT {
        let address = row.memory().wrapping_add(page * PAGE);
        match gpu.open(address.cast_const().cast()) {
            Ok(heap) => heaps.push(heap),
            Err(error) => {
                failure.get_or_insert((error.code().0, page));
            }
        }
    }
    let time = start.elapsed();
    report(
        case,
        "opened",
        format_args!("{} of {COUNT} in {} ms", heaps.len(), time.as_millis()),
    );
    if let Some((code, page)) = failure {
        report(
            case,
            "first failure",
            format_args!("{code:#010x} at page {page}"),
        );
    }
    report(case, "memory open", memory_line());
    let start = Instant::now();
    drop(heaps);
    let time = start.elapsed();
    report(case, "released", format_args!("in {} ms", time.as_millis()));
    report(case, "memory released", memory_line());
    device_line(case, &gpu.device);
    row.unmap();
}

/// Measures a page that is unmapped and mapped again between two heaps over it.
fn page_remap(case: &str, gpu: &mut Gpu) {
    let mut row = Row::new(1);
    let memory = row.memory();
    let bytes = row.len();
    // SAFETY: the page is mapped read-write, and only this function knows it.
    fill(unsafe { slice::from_raw_parts_mut(memory, bytes) }, A);
    // SAFETY: as above, and it now holds pattern A.
    unsafe { check_heap(case, gpu, memory, bytes) };
    // The heap is released by now. The page ends the checks holding pattern C.
    let again = row.try_unmap().and_then(|()| row.map_again());
    let mapped = again.is_ok();
    report(case, "map again", map_verdict(again));
    if !mapped {
        return;
    }
    let open = |gpu: &Gpu| gpu.open(memory.cast_const().cast());
    // SAFETY: the page is mapped read-write at the same address, holds pattern C and only this function knows it.
    unsafe { check_heap_with(case, gpu, memory, bytes, C, open) };
    row.unmap();
}

/// What a copy of a page left in a readback buffer that held pattern `C` before it: the page's pattern `A` (`same`),
/// zeros, nothing at all (`unwritten`), or something else, with the offset of the first byte that is not pattern `A`.
fn readback_verdict(bytes: &[u8]) -> String {
    let Some(at) = first_wrong(bytes, A) else {
        return "same".to_owned();
    };
    if bytes.iter().all(|&byte| byte == 0) {
        "zero".to_owned()
    } else if first_wrong(bytes, C).is_none() {
        "unwritten".to_owned()
    } else {
        format!("other at {at}")
    }
}

/// Copies the page's buffer to `readback` with a limit, and prints whether the card finished, the device, and what
/// arrived. `when` names the copy in the lines. Gives whether the card finished.
fn copy_and_report(
    case: &str,
    gpu: &mut Gpu,
    placed: &ID3D12Resource,
    readback: &ID3D12Resource,
    when: &str,
) -> bool {
    let read = map(readback);
    // SAFETY: the mapped buffer holds `PAGE` bytes, and the card does not use it now.
    fill(unsafe { slice::from_raw_parts_mut(read, PAGE) }, C);
    let size = u64::try_from(PAGE).expect("the size fits");
    let done = gpu.copy_polled(placed, readback, size, COPY_LIMIT);
    let outcome = if done { "done" } else { COPY_TIMED_OUT };
    report(case, &format!("copy {when}"), outcome);
    device_line(case, &gpu.device);
    if done {
        // SAFETY: the mapped buffer holds `PAGE` bytes, and the card has finished with it.
        let arrived = readback_verdict(unsafe { slice::from_raw_parts(read, PAGE) });
        report(case, &format!("bytes {when}"), arrived);
    }
    done
}

/// Measures what happens when a page is unmapped while a heap is open over it. This may remove the device or reset the
/// display driver, so it runs last, and every line is printed as soon as it is known.
fn page_unmap_open(case: &str, gpu: &mut Gpu) {
    let mut row = Row::new(1);
    let bytes = row.len();
    let size = u64::try_from(bytes).expect("the size fits");
    // SAFETY: the page is mapped read-write, and only this function knows it.
    fill(unsafe { slice::from_raw_parts_mut(row.memory(), bytes) }, A);
    let heap = match gpu.open(row.memory().cast_const().cast()) {
        Ok(heap) => heap,
        Err(error) => {
            open_failed(case, &error);
            return;
        }
    };
    let placed = gpu.placed(&heap, size);
    let readback = gpu.buffer(D3D12_HEAP_TYPE_READBACK, size);
    gpu.copy(&placed, &readback, size);
    // SAFETY: the mapped buffer holds `bytes` bytes, and the card has finished writing them.
    let out = verdict(unsafe { slice::from_raw_parts(map(&readback), bytes) }, A);
    report(case, "bytes out", out);

    // From here on the CPU does not touch the page while it is unmapped.
    report(case, "unmap while open", map_verdict(row.try_unmap()));
    let done = copy_and_report(case, gpu, &placed, &readback, "after unmap");

    report(case, "map again", map_verdict(row.map_again()));
    // A list that is still in use cannot be recorded again, and a removed device takes no more work.
    // SAFETY: the call has no pointer arguments.
    if done && unsafe { gpu.device.GetDeviceRemovedReason() }.is_ok() {
        copy_and_report(case, gpu, &placed, &readback, "after map again");
    } else {
        print_line(format_args!("{case}: copy after map again skipped"));
    }
    drop(placed);
    drop(heap);
    print_line(format_args!("{case}: released"));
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
    let write_combined = PAGE_READWRITE | PAGE_WRITECOMBINE;
    let gpu = || Gpu::new(device(&adapter));
    match case {
        "feature" => feature(case, &device(&adapter)),
        "plain-64k" => ordinary(case, &mut gpu(), 0x1_0000, PAGE_READWRITE),
        "plain-256m" => ordinary(case, &mut gpu(), 0x1000_0000, PAGE_READWRITE),
        "write-combined-64k" => ordinary(case, &mut gpu(), 0x1_0000, write_combined),
        "write-combined-256m" => ordinary(case, &mut gpu(), 0x1000_0000, write_combined),
        "page-one" => page_one(case, &mut gpu()),
        "pages-row" => pages_row(case, &mut gpu()),
        "pages-many" => pages_many(case, &gpu()),
        "page-remap" => page_remap(case, &mut gpu()),
        "page-unmap-open" => page_unmap_open(case, &mut gpu()),
        _ => panic!("no code runs the case {case}"),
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

#[test]
fn the_pattern_repeats_every_251_bytes_and_differs_by_seed() {
    assert_eq!(pattern(A, 0), A);
    assert_eq!(pattern(A, 1), A ^ 1);
    assert_eq!(pattern(A, 251), A);
    assert_ne!(pattern(A, 7), pattern(B, 7));
    assert_ne!(pattern(B, 7), pattern(C, 7));
}

#[test]
fn the_first_wrong_byte_is_found() {
    let mut bytes = vec![0; 1000];
    fill(&mut bytes, B);
    assert_eq!(first_wrong(&bytes, B), None);
    assert_eq!(first_wrong(&bytes, C), Some(0));
    bytes[600] ^= 1;
    bytes[900] ^= 1;
    assert_eq!(first_wrong(&bytes, B), Some(600));
}

#[test]
fn pages_mapped_in_a_row_are_one_run_of_bytes() {
    let row = Row::new(2);
    assert_eq!(row.len(), 2 * PAGE);
    // SAFETY: the 2 pages are mapped read-write, and only this test knows them.
    let bytes = unsafe { slice::from_raw_parts_mut(row.memory(), row.len()) };
    fill(bytes, A);
    assert_eq!(first_wrong(bytes, A), None);
    row.unmap();
}

#[test]
fn a_page_mapped_again_holds_its_bytes() {
    let mut row = Row::new(1);
    // SAFETY: the page is mapped read-write, and only this test knows it.
    fill(
        unsafe { slice::from_raw_parts_mut(row.memory(), row.len()) },
        A,
    );
    assert_eq!(row.try_unmap(), Ok(()));
    assert_eq!(row.map_again(), Ok(()));
    // SAFETY: the page is mapped again, and only this test knows it.
    let bytes = unsafe { slice::from_raw_parts(row.memory(), row.len()) };
    assert_eq!(first_wrong(bytes, A), None);
    row.unmap();
}

#[test]
fn what_a_copy_left_in_the_readback_buffer_is_named() {
    let mut bytes = vec![0; 1000];
    assert_eq!(readback_verdict(&bytes), "zero");
    fill(&mut bytes, A);
    assert_eq!(readback_verdict(&bytes), "same");
    bytes[600] ^= 1;
    assert_eq!(readback_verdict(&bytes), "other at 600");
    fill(&mut bytes, C);
    assert_eq!(readback_verdict(&bytes), "unwritten");
}

/// On the software device, with ordinary buffers. The queue first waits on a gate, so the copy cannot finish.
#[test]
fn a_polled_copy_gives_up_at_its_limit() {
    const BYTES: usize = 256;
    // SAFETY: the call has no pointer arguments; the binding owns the factory it returns.
    let factory: IDXGIFactory4 =
        unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.expect("a factory");
    // SAFETY: the call has no pointer arguments.
    let warp = unsafe { factory.EnumWarpAdapter::<IDXGIAdapter1>() }.expect("a software adapter");
    let mut gpu = Gpu::new(device(&warp));
    let size = u64::try_from(BYTES).expect("the size fits");
    let upload = gpu.buffer(D3D12_HEAP_TYPE_UPLOAD, size);
    let readback = gpu.buffer(D3D12_HEAP_TYPE_READBACK, size);
    // SAFETY: the mapped buffer holds `BYTES` bytes, and the card does not use it yet.
    fill(unsafe { slice::from_raw_parts_mut(map(&upload), BYTES) }, B);
    // SAFETY: the call has no pointer arguments.
    let gate: ID3D12Fence =
        unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a gate");
    // SAFETY: the gate is live until the queue has passed it.
    unsafe { gpu.queue.Wait(&gate, 1) }.expect("the queue waits");
    assert!(!gpu.copy_polled(&upload, &readback, size, Duration::from_millis(50)));

    // SAFETY: the gate is live.
    unsafe { gate.Signal(1) }.expect("the gate opens");
    // The first copy is waited for before the list is recorded again.
    // SAFETY: the fence is live.
    while unsafe { gpu.fence.GetCompletedValue() } < gpu.next {
        thread::sleep(Duration::from_millis(10));
    }
    // SAFETY: the mapped buffer holds `BYTES` bytes, and the card is idle.
    fill(
        unsafe { slice::from_raw_parts_mut(map(&readback), BYTES) },
        C,
    );
    assert!(gpu.copy_polled(&upload, &readback, size, Duration::from_secs(10)));
    // SAFETY: the mapped buffer holds `BYTES` bytes, and the card has finished writing them.
    let bytes = unsafe { slice::from_raw_parts(map(&readback), BYTES) };
    assert_eq!(first_wrong(bytes, B), None);
}

#[test]
fn a_rate_is_in_gigabytes_a_second() {
    let rate = gigabytes_a_second(500_000_000, Duration::from_millis(250));
    assert!((rate - 2.0).abs() < 1e-9, "{rate}");
}
