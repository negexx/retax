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

use std::arch::x86_64::_mm_sfence;
use std::cell::Cell;
use std::env;
use std::ffi::c_void;
use std::fmt::{self, Display, Formatter};
use std::io::{self, Write};
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::slice;
use std::thread;
use std::time::{Duration, Instant};

use retax_xmem::{Failed, PAGE, PageTester};
use windows::Win32::Foundation::{E_FAIL, HANDLE};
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
use windows::core::{HRESULT, Interface};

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

/// How long the parent waits, after a kill, for the child to be gone before it starts the next case.
const REAP_WAIT: Duration = Duration::from_secs(10);

/// How long the risky case waits for one copy before it gives up on it.
const COPY_LIMIT: Duration = Duration::from_secs(10);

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

/// The text of a copy that the card did not finish within `limit`.
fn timed_out(limit: Duration) -> String {
    format!("timed out after {} s", limit.as_secs())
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
    fill_at(bytes, seed, 0);
}

/// Fills `bytes`, which start `start` bytes into a block, with the pattern of `seed` for those offsets.
fn fill_at(bytes: &mut [u8], seed: u8, start: usize) {
    for (offset, byte) in bytes.iter_mut().enumerate() {
        *byte = pattern(seed, start + offset);
    }
}

/// The offset of the first byte that is not the one `fill` puts there for `seed`.
fn first_wrong(bytes: &[u8], seed: u8) -> Option<usize> {
    first_wrong_at(bytes, seed, 0)
}

/// The offset from the start of a block of the first byte of `bytes` that is not the pattern of `seed`, where `bytes`
/// start `start` bytes into the block.
fn first_wrong_at(bytes: &[u8], seed: u8, start: usize) -> Option<usize> {
    bytes
        .iter()
        .enumerate()
        .find(|&(offset, &byte)| byte != pattern(seed, start + offset))
        .map(|(offset, _)| start + offset)
}

/// `ok`, or where the bytes first differ from the pattern of `seed`.
fn verdict(bytes: &[u8], seed: u8) -> String {
    first_wrong(bytes, seed).map_or_else(|| "ok".to_owned(), |at| format!("wrong at {at}"))
}

/// Calls `visit` with each piece of the `bytes` bytes from `memory`, and the offset of its first byte from `memory`. A
/// piece never runs across a page: each page of `retax-xmem` is a view of its own, so a slice over two pages would span
/// two allocations. The first piece may start part way into a page, and the last may end part way into one.
///
/// # Safety
///
/// `memory` starts `bytes` bytes that the CPU can read and write, and nothing else uses them while `visit` runs.
unsafe fn each_piece(memory: *mut u8, bytes: usize, mut visit: impl FnMut(usize, &mut [u8])) {
    let mut start = 0;
    while start < bytes {
        // The piece ends at the next page boundary, or at the end of the bytes.
        let len = (PAGE - memory.addr().wrapping_add(start) % PAGE).min(bytes - start);
        // SAFETY: the `len` bytes from `start` lie within one page, which the caller says is writable, and no
        // other slice covers them while `visit` runs.
        let piece = unsafe { slice::from_raw_parts_mut(memory.wrapping_add(start), len) };
        visit(start, piece);
        start += len;
    }
}

/// Fills the `bytes` bytes from `memory` with the pattern of `seed`, a page at a time. Each byte has the pattern of its
/// offset from `memory`, as `fill` gives it in one slice, so a page that is in the wrong place is found.
///
/// # Safety
///
/// As `each_piece`.
unsafe fn fill_memory(memory: *mut u8, bytes: usize, seed: u8) {
    // SAFETY: the caller says what `each_piece` asks for.
    unsafe { each_piece(memory, bytes, |start, piece| fill_at(piece, seed, start)) };
}

/// `ok`, or the offset from `memory` of the first byte that is not the pattern of `seed`, checked a page at a time.
///
/// # Safety
///
/// As `each_piece`, and nothing writes the bytes while this runs.
unsafe fn verdict_memory(memory: *mut u8, bytes: usize, seed: u8) -> String {
    let mut wrong = None;
    // SAFETY: the caller says what `each_piece` asks for.
    unsafe {
        each_piece(memory, bytes, |start, piece| {
            wrong = wrong.or_else(|| first_wrong_at(piece, seed, start));
        });
    }
    wrong.map_or_else(|| "ok".to_owned(), |at| format!("wrong at {at}"))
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
    // SAFETY: the buffer is an upload or readback buffer, which the CPU may map, and `data` is a local that receives
    // the address. For a null read range (`None`), the `Map` page says: "A null pointer indicates the entire
    // subresource might be read by the CPU."
    // (learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12resource-map)
    unsafe { buffer.Map(0, None, Some(&raw mut data)) }.expect("the buffer is mapped");
    data.cast()
}

/// Orders the CPU's writes before the card's reads. Write-combined memory and upload buffers need it, because their writes
/// may still sit in CPU buffers that the card's copy does not wait for.
fn store_fence() {
    // SAFETY: `_mm_sfence` takes no arguments, and it needs only SSE, which every x86_64 processor has.
    unsafe { _mm_sfence() };
}

/// Whether `fence` reaches `value` within `limit`. It looks every 10 ms, and gives up once `limit` has passed.
fn reaches(fence: &ID3D12Fence, value: u64, limit: Duration) -> bool {
    let start = Instant::now();
    loop {
        // SAFETY: the fence is live.
        if unsafe { fence.GetCompletedValue() } >= value {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Prints why the card may still use a copy's buffers, and exits with `CARD_BUSY_EXIT`, so no next case starts.
/// A panic would unwind and release those buffers while the card may still read or write them, so no panic is made on
/// this path. `exit` runs no destructors.
fn exit_card_busy(why: &str, error: &windows::core::Error) -> ! {
    note_card_busy(&mut io::stdout(), why, error);
    std::process::exit(CARD_BUSY_EXIT)
}

/// Writes the note that `exit_card_busy` gives, and flushes it. A write error is ignored: a panic here would unwind through
/// the caller and release the buffers of the copy while the card may still use them. The process ends with `CARD_BUSY_EXIT`
/// either way.
fn note_card_busy(out: &mut impl Write, why: &str, error: &windows::core::Error) {
    let _ = writeln!(
        out,
        "{why}: {error}; the card may still use the buffers, so the process ends without releasing them"
    );
    let _ = out.flush();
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
    /// the card has done it. Gives the time of the handing over, or the error that stopped it. No list is recorded while
    /// the copy before has not finished, because the allocator and the list are still in use then. Buffers need no
    /// barriers here: one in `COMMON` is promoted by its first use in a list, and decays when the list has run.
    fn submit(
        &mut self,
        from: &ID3D12Resource,
        to: &ID3D12Resource,
        bytes: u64,
    ) -> windows::core::Result<Instant> {
        // SAFETY: the fence is live.
        let finished = unsafe { self.fence.GetCompletedValue() };
        if finished < self.next {
            return Err(windows::core::Error::new(
                E_FAIL,
                "an earlier copy has not finished",
            ));
        }
        // SAFETY: the fence has reached the copy before, so the card is done with the allocator.
        unsafe { self.allocator.Reset() }?;
        // SAFETY: the list is closed, and the allocator is the live one it was made with.
        unsafe { self.list.Reset(&self.allocator, None) }?;
        // SAFETY: the list is open, and both buffers are live and hold at least `bytes` bytes.
        unsafe { self.list.CopyBufferRegion(to, 0, from, 0, bytes) };
        // SAFETY: the list is open.
        unsafe { self.list.Close() }?;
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
        unsafe { self.queue.Signal(&self.fence, self.next) }?;
        Ok(start)
    }

    /// Copies as `submit` does and waits for the card. The time is from handing the list to the queue until the card has
    /// done it. A failure ends the process, since the card may still use the buffers (see `exit_card_busy`).
    fn copy(&mut self, from: &ID3D12Resource, to: &ID3D12Resource, bytes: u64) -> Duration {
        let start = self
            .submit(from, to, bytes)
            .unwrap_or_else(|error| exit_card_busy("a copy failed", &error));
        // The wait is for `self.next` with a null event. Microsoft's `SetEventOnCompletion` page says: "If hEvent is a
        // null handle, then this API will not return until the specified fence value(s) have been reached."
        // (learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12fence-seteventoncompletion)
        // SAFETY: the fence is live.
        if let Err(error) = unsafe {
            self.fence
                .SetEventOnCompletion(self.next, HANDLE::default())
        } {
            exit_card_busy("the wait for a copy failed", &error);
        }
        start.elapsed()
    }

    /// Copies as `submit` does and looks, for up to `limit`, whether the card has done it. It never waits for longer.
    /// `false` means the list is still in use, so no further copy may be made. An error means the copy failed, and the
    /// list may have run, so the card may still use the buffers: the caller treats the copy as unfinished. A removed
    /// device reads its fence as reached, so a caller asks the device
    /// before it believes the fence. The page for `GetCompletedValue` says: "If the device has been removed, the return
    /// value will be `UINT64_MAX`."
    /// (learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12fence-getcompletedvalue)
    fn copy_polled(
        &mut self,
        from: &ID3D12Resource,
        to: &ID3D12Resource,
        bytes: u64,
        limit: Duration,
    ) -> windows::core::Result<bool> {
        self.submit(from, to, bytes)?;
        Ok(reaches(&self.fence, self.next, limit))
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

/// The code that `GetDeviceRemovedReason` gives once the device is gone, or `None` while it is there.
fn removal(device: &ID3D12Device3) -> Option<HRESULT> {
    // SAFETY: the call has no pointer arguments.
    unsafe { device.GetDeviceRemovedReason() }
        .err()
        .map(|error| error.code())
}

/// Prints whether the card's device is still there.
fn device_line(case: &str, device: &ID3D12Device3) {
    match removal(device) {
        None => report(case, "device", "ok"),
        Some(code) => report(case, "device", format_args!("removed {:#010x}", code.0)),
    }
}

/// Prints that the call `call` gave no heap, with its error.
fn open_failed(case: &str, call: &str, error: &windows::core::Error) {
    report(
        case,
        &format!("{call} failed"),
        format_args!("{:#010x}", error.code().0),
    );
}

/// Opens a heap with `open`, and prints the memory before and after the open, and either the open time and the heap's
/// size, or the error. `call` names the call in the lines. Gives the heap, when the call gave one.
fn open_reported(
    case: &str,
    gpu: &Gpu,
    call: &str,
    open: impl Fn(&Gpu) -> windows::core::Result<ID3D12Heap>,
) -> Option<ID3D12Heap> {
    report(case, "memory before", memory_line());
    let start = Instant::now();
    let opened = open(gpu);
    let time = start.elapsed();
    let heap = match opened {
        Ok(heap) => heap,
        Err(error) => {
            open_failed(case, call, &error);
            return None;
        }
    };
    // SAFETY: the heap is live.
    let desc = unsafe { heap.GetDesc() };
    report(
        case,
        call,
        format_args!(
            "ok in {} us, heap {} bytes",
            time.as_micros(),
            desc.SizeInBytes
        ),
    );
    report(case, "memory open", memory_line());
    Some(heap)
}

/// Opens a heap over the program's memory and checks that the program and the card see each other's bytes. Gives whether
/// the checks ran, which they do not when the heap does not open.
///
/// # Safety
///
/// `memory` must be the start of an allocation of `bytes` bytes that the CPU can read and write, that holds pattern `A`
/// and that nothing else uses until this returns.
unsafe fn check_heap(case: &str, gpu: &mut Gpu, memory: *mut u8, bytes: usize) -> bool {
    let open = |gpu: &Gpu| gpu.open(memory.cast_const().cast());
    // SAFETY: the caller says what `check_heap_with` asks for, and the heap of an allocation's address is over it.
    unsafe { check_heap_with(case, gpu, memory, bytes, A, "open", open) }
}

/// The checks of `check_heap`, over the heap that `open` makes, with `first_seed` as the pattern that the memory holds.
/// `call` names the open call in its lines. Gives whether the checks ran.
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
    call: &str,
    open: impl Fn(&Gpu) -> windows::core::Result<ID3D12Heap>,
) -> bool {
    let size = u64::try_from(bytes).expect("the size fits");
    let Some(heap) = open_reported(case, gpu, call, open) else {
        return false;
    };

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
        store_fence();
        gpu.copy(&upload, &placed, size);
        // SAFETY: the caller's memory holds `bytes` bytes, and the card has finished writing them.
        let back = unsafe { verdict_memory(memory, bytes, B) };
        report(case, "bytes back", back);

        // SAFETY: the caller's memory holds `bytes` bytes, and the card is idle.
        unsafe { fill_memory(memory, bytes, C) };
        store_fence();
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
    true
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
            store_fence();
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
    store_fence();
    // SAFETY: as above, and it now holds pattern A.
    unsafe { check_heap(case, gpu, memory, bytes) };
    if case == "plain-256m" {
        // SAFETY: the allocation holds `bytes` bytes, and nothing writes them now.
        unsafe { video_memory(case, gpu, memory, bytes) };
    }
    // SAFETY: `memory` starts the allocation, and the heap over it is released.
    unsafe { VirtualFree(memory.cast(), 0, MEM_RELEASE) }.expect("the memory is freed");
    device_line(case, &gpu.device);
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

/// Opens a heap over `bytes` bytes at `address` with `OpenExistingHeapFromAddress1`, and prints the result under `name`.
/// The heap is dropped at once.
fn open_control(case: &str, device: &ID3D12Device13, name: &str, address: *const u8, bytes: usize) {
    // SAFETY: the call only looks the range up; what is not memory it can open gives an error.
    match unsafe { device.OpenExistingHeapFromAddress1::<ID3D12Heap>(address.cast(), bytes) } {
        Ok(heap) => {
            // SAFETY: the heap is live.
            let desc = unsafe { heap.GetDesc() };
            report(
                case,
                name,
                format_args!("ok, heap {} bytes", desc.SizeInBytes),
            );
        }
        Err(error) => report(case, name, format_args!("failed {:#010x}", error.code().0)),
    }
}

/// Measures whether one heap can cover 4 pages mapped in a row. `OpenExistingHeapFromAddress` gives the size it covers, and
/// `OpenExistingHeapFromAddress1`, which takes a size, is run over the row. Two controls run it over one page at the same
/// address, and over a plain block of 4 pages that is not mapped from pages.
fn pages_row(case: &str, gpu: &mut Gpu) {
    let row = Row::new(4);
    let memory = row.memory();
    let bytes = row.len();
    // SAFETY: the pages are mapped read-write, and only this function knows them.
    unsafe { fill_memory(memory, bytes, A) };
    match gpu.open(memory.cast_const().cast()) {
        Ok(heap) => {
            // SAFETY: the heap is live.
            let desc = unsafe { heap.GetDesc() };
            report(
                case,
                "OpenExistingHeapFromAddress",
                format_args!("covers {} bytes", desc.SizeInBytes),
            );
        }
        Err(error) => open_failed(case, "OpenExistingHeapFromAddress", &error),
    }
    match gpu.device.cast::<ID3D12Device13>() {
        Ok(device) => {
            let open = |_: &Gpu| {
                // SAFETY: the call only looks the range up; what is not memory it can open gives an error.
                unsafe { device.OpenExistingHeapFromAddress1(memory.cast_const().cast(), bytes) }
            };
            // SAFETY: the pages hold pattern A, only this function knows them, and the heap is over the same range.
            unsafe {
                check_heap_with(
                    case,
                    gpu,
                    memory,
                    bytes,
                    A,
                    "OpenExistingHeapFromAddress1",
                    open,
                )
            };
            open_control(
                case,
                &device,
                "OpenExistingHeapFromAddress1 one page",
                memory.cast_const(),
                PAGE,
            );
            // SAFETY: new memory at a place that Windows chooses.
            let plain =
                unsafe { VirtualAlloc(None, 4 * PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) }
                    .cast::<u8>();
            assert!(
                !plain.is_null(),
                "VirtualAlloc failed: {}",
                windows::core::Error::from_thread()
            );
            open_control(
                case,
                &device,
                "OpenExistingHeapFromAddress1 plain block of 4 pages",
                plain.cast_const(),
                4 * PAGE,
            );
            // SAFETY: `plain` starts the allocation, and no heap over it is left.
            unsafe { VirtualFree(plain.cast(), 0, MEM_RELEASE) }.expect("the memory is freed");
        }
        Err(error) => report(
            case,
            "OpenExistingHeapFromAddress1",
            format_args!("not in this runtime, cast failed {:#010x}", error.code().0),
        ),
    }
    device_line(case, &gpu.device);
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

/// Measures a page that is unmapped and mapped again between two heaps over it. The second pass runs only when the first
/// one ran its checks, because only then does the page hold the pattern that the second pass starts with.
fn page_remap(case: &str, gpu: &mut Gpu) {
    let mut row = Row::new(1);
    let memory = row.memory();
    let bytes = row.len();
    // SAFETY: the page is mapped read-write, and only this function knows it.
    fill(unsafe { slice::from_raw_parts_mut(memory, bytes) }, A);
    // SAFETY: as above, and it now holds pattern A.
    let first = unsafe { check_heap(case, gpu, memory, bytes) };
    // The heap is released by now. When the checks ran, the page ends them holding pattern C.
    let unmapped = row.try_unmap();
    let unmap_ok = unmapped.is_ok();
    report(case, "unmap", map_verdict(unmapped));
    if !unmap_ok {
        print_line(format_args!("{case}: map again skipped, the unmap failed"));
        return;
    }
    let again = row.map_again();
    let mapped = again.is_ok();
    report(case, "map again", map_verdict(again));
    if !mapped {
        return;
    }
    if !first {
        print_line(format_args!(
            "{case}: second pass skipped, the first did not open"
        ));
        row.unmap();
        return;
    }
    let open = |gpu: &Gpu| gpu.open(memory.cast_const().cast());
    // SAFETY: the page is mapped read-write at the same address, holds pattern C and only this function knows it.
    unsafe { check_heap_with(case, gpu, memory, bytes, C, "open", open) };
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

/// How a polled copy ended. `Unfinished` is a copy that timed out, or that failed while the device was there: the card
/// may still use the buffers after it. `Removed` is a device that is gone, which does no more work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    Finished,
    Unfinished,
    Removed,
}

/// How a polled copy ended. A removed device ends it as removed, whatever the copy gave, because its fence reads as
/// reached (see `copy_polled`). Otherwise a copy is finished when its fence was reached, and unfinished when the wait
/// ran out of time or the copy failed.
fn copy_ended(removed: Option<HRESULT>, attempt: &windows::core::Result<bool>) -> Ended {
    match (removed, attempt) {
        (Some(_), _) => Ended::Removed,
        (None, Ok(true)) => Ended::Finished,
        (None, Ok(false) | Err(_)) => Ended::Unfinished,
    }
}

/// What a copy is said to have done in the lines that keep the objects: it did not finish, or it failed. A copy that
/// finished has no such state, so its text is empty.
fn copy_state(attempt: &windows::core::Result<bool>) -> &'static str {
    match attempt {
        Ok(true) => "",
        Ok(false) => "did not finish",
        Err(_) => "failed",
    }
}

/// Whether the card may still use a case's objects, given its copies: a copy that did not finish keeps them. A removed
/// device, a finished copy and a copy that was not made do not.
fn still_in_use(copies: &[Option<Ended>]) -> bool {
    copies.contains(&Some(Ended::Unfinished))
}

/// What a polled copy of the page's buffer came to. `poll_copy` prints nothing, so a case can give up its objects
/// before it prints the lines of a copy that did not finish.
struct Polled {
    ended: Ended,
    /// The text of the copy's line.
    copy: String,
    /// The text of the device's line.
    device: String,
    /// What the readback buffer holds, when the copy finished.
    bytes: Option<String>,
    /// What an unfinished copy is said to have done, in the lines that keep the objects (see `copy_state`).
    state: &'static str,
}

/// Makes a copy of the page's buffer to `readback`, and waits for it with a limit. `read` is the address that
/// `readback` is mapped at, and the bytes are read from it when the copy finished.
///
/// # Safety
///
/// `read` must be the mapping of `readback`, which holds `PAGE` bytes and stays mapped while `readback` lives. The card
/// must not use `readback` while this runs.
unsafe fn poll_copy(
    gpu: &mut Gpu,
    placed: &ID3D12Resource,
    readback: &ID3D12Resource,
    read: *mut u8,
) -> Polled {
    // SAFETY: as above, the mapped buffer holds `PAGE` bytes, and the card does not use it now.
    fill(unsafe { slice::from_raw_parts_mut(read, PAGE) }, C);
    let size = u64::try_from(PAGE).expect("the size fits");
    let attempt = gpu.copy_polled(placed, readback, size, COPY_LIMIT);
    // The device is asked before the copy's result is believed: a removed device may read its fence as reached.
    let removed = removal(&gpu.device);
    let ended = copy_ended(removed, &attempt);
    let copy = match (removed, &attempt) {
        (Some(code), _) => format!("device removed {:#010x}", code.0),
        (None, Ok(true)) => "done".to_owned(),
        (None, Ok(false)) => timed_out(COPY_LIMIT),
        (None, Err(error)) => format!("failed: {error}"),
    };
    let device = match removed {
        None => "ok".to_owned(),
        Some(code) => format!("removed {:#010x}", code.0),
    };
    let state = copy_state(&attempt);
    let bytes = (ended == Ended::Finished).then(|| {
        // SAFETY: as above, the copy finished, so the card has finished with the mapped buffer.
        readback_verdict(unsafe { slice::from_raw_parts(read, PAGE) })
    });
    Polled {
        ended,
        copy,
        device,
        bytes,
        state,
    }
}

/// Prints the lines of a polled copy: the copy, the device, and what the readback buffer holds when the copy finished.
fn report_polled(case: &str, when: &str, polled: &Polled) {
    report(case, &format!("copy {when}"), &polled.copy);
    report(case, "device", &polled.device);
    if let Some(bytes) = &polled.bytes {
        report(case, &format!("bytes {when}"), bytes);
    }
}

/// The text of a case's last line when its objects are kept.
const KEPT: &str = "kept the heap, buffers, page and device: the card may still use them";

/// The objects of `page_unmap_open`, which are released when the card cannot use them, and kept when it may.
struct Held {
    // The fields drop in this order: the buffers and the heap before the page, and the device last.
    placed: ID3D12Resource,
    readback: ID3D12Resource,
    _heap: ID3D12Heap,
    row: Row,
    gpu: Gpu,
}

impl Held {
    /// Keeps the objects when `in_use`, and releases them otherwise.
    /// Kept objects are leaked on purpose: the card may still use them, and the case ends with the process.
    fn settle(self, in_use: bool) {
        if in_use {
            std::mem::forget(self);
        }
    }
}

/// Ends a case's child with `CARD_BUSY_EXIT`, after its lines are printed, because the card may still use what it kept.
/// A normal end would exit 0, and the parent would count the child as gone.
fn end_with_kept_objects() -> ! {
    std::process::exit(CARD_BUSY_EXIT)
}

/// Measures what happens when a page is unmapped while a heap is open over it. This may remove the device or reset the
/// display driver, so it runs last, and every line is printed as soon as it is known. A heap, buffer or page that the card
/// may still use when the case ends is kept, not released.
fn page_unmap_open(case: &str, gpu: Gpu) {
    let row = Row::new(1);
    let bytes = row.len();
    let size = u64::try_from(bytes).expect("the size fits");
    // SAFETY: the page is mapped read-write, and only this function knows it.
    fill(unsafe { slice::from_raw_parts_mut(row.memory(), bytes) }, A);
    let Some(heap) = open_reported(case, &gpu, "open", |gpu: &Gpu| {
        gpu.open(row.memory().cast_const().cast())
    }) else {
        return;
    };
    let placed = gpu.placed(&heap, size);
    let readback = gpu.buffer(D3D12_HEAP_TYPE_READBACK, size);
    // The readback buffer is mapped once, before the unmap, and that pointer serves every copy. A map after the unmap
    // could fail, and the case would end before its lines are printed.
    let read = map(&readback);
    let mut held = Held {
        placed,
        readback,
        _heap: heap,
        row,
        gpu,
    };

    // SAFETY: no copy of this case has been made yet, so the card does not use the readback buffer.
    let before = unsafe { poll_copy(&mut held.gpu, &held.placed, &held.readback, read) };
    if before.ended != Ended::Finished {
        let in_use = still_in_use(&[Some(before.ended)]);
        held.settle(in_use);
        report_polled(case, "before unmap", &before);
        if in_use {
            print_line(format_args!(
                "{case}: stopped, the copy before the unmap {}",
                before.state
            ));
            print_line(format_args!("{case}: {KEPT}"));
            end_with_kept_objects();
        }
        print_line(format_args!(
            "{case}: stopped, the device was removed before the unmap"
        ));
        print_line(format_args!("{case}: released"));
        return;
    }
    report_polled(case, "before unmap", &before);

    // From here on the CPU does not touch the page while it is unmapped.
    let unmapped = held.row.try_unmap();
    let unmap_ok = unmapped.is_ok();
    report(case, "unmap while open", map_verdict(unmapped));
    let after_unmap = if unmap_ok {
        // SAFETY: the copy before it finished, so the card does not use the readback buffer now.
        let polled = unsafe { poll_copy(&mut held.gpu, &held.placed, &held.readback, read) };
        if still_in_use(&[Some(before.ended), Some(polled.ended)]) {
            // Mapping again is CPU-side. No further copy is made, and the objects are kept.
            let again = held.row.map_again();
            held.settle(true);
            report_polled(case, "after unmap", &polled);
            report(case, "map again", map_verdict(again));
            print_line(format_args!(
                "{case}: copy after map again skipped, the copy after the unmap {}",
                polled.state
            ));
            print_line(format_args!("{case}: {KEPT}"));
            end_with_kept_objects();
        }
        report_polled(case, "after unmap", &polled);
        Some(polled.ended)
    } else {
        print_line(format_args!(
            "{case}: copy after unmap skipped, the unmap failed"
        ));
        None
    };

    let again = held.row.map_again();
    let mapped = again.is_ok();
    report(case, "map again", map_verdict(again));
    let after_map_again = if !mapped {
        print_line(format_args!(
            "{case}: copy after map again skipped, mapping again failed"
        ));
        None
    } else if after_unmap.is_none() {
        print_line(format_args!(
            "{case}: copy after map again skipped, the unmap failed, so no copy followed it"
        ));
        None
    } else if after_unmap == Some(Ended::Removed) {
        print_line(format_args!(
            "{case}: copy after map again skipped, the device was removed"
        ));
        None
    } else {
        // SAFETY: the copy before it finished, so the card does not use the readback buffer now.
        let polled = unsafe { poll_copy(&mut held.gpu, &held.placed, &held.readback, read) };
        if still_in_use(&[Some(before.ended), after_unmap, Some(polled.ended)]) {
            held.settle(true);
            report_polled(case, "after map again", &polled);
            print_line(format_args!("{case}: {KEPT}"));
            end_with_kept_objects();
        }
        report_polled(case, "after map again", &polled);
        Some(polled.ended)
    };

    let in_use = still_in_use(&[Some(before.ended), after_unmap, after_map_again]);
    held.settle(in_use);
    if in_use {
        print_line(format_args!("{case}: {KEPT}"));
        end_with_kept_objects();
    }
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
        "page-unmap-open" => page_unmap_open(case, gpu()),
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

/// The exit code of a child that ends while the card may still use its buffers. A panic exits with 101 instead, so the
/// parent can tell the two apart.
const CARD_BUSY_EXIT: i32 = 75;

/// How a child ended. The parent prints it after the name of the case.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// The child ended before its limit, with this code.
    Exited(i32),
    /// The child was still running at its limit, so the parent tried to kill it. `kill` says what became of it.
    TimedOut { limit: Duration, kill: Kill },
    /// The child's state could not be read, so the parent tried to kill it. `kill` says what became of it.
    StateUnreadable { error: String, kill: Kill },
}

/// What became of a child that the parent tried to kill.
#[derive(Debug, PartialEq, Eq)]
enum Kill {
    /// The child was gone within `REAP_WAIT`.
    Gone,
    /// The child was still running `REAP_WAIT` after the kill, so the run stops here: the child may still run.
    StillThere,
    /// The child's state could not be read after the kill, so it is not known whether the child is gone.
    Unread(String),
    /// The kill failed.
    Failed(String),
}

impl Display for Outcome {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exited(code) => write!(f, "exit {code}"),
            Self::TimedOut {
                limit,
                kill: Kill::Gone,
            } => write!(f, "{}", timed_out(*limit)),
            Self::TimedOut { limit, kill } => write!(f, "{}, and {kill}", timed_out(*limit)),
            Self::StateUnreadable { error, kill } => {
                write!(f, "could not read the child's state: {error}; {kill}")
            }
        }
    }
}

impl Display for Kill {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gone => write!(f, "killed"),
            Self::StillThere => write!(f, "still running after the kill"),
            Self::Unread(error) => write!(f, "its state could not be read after the kill: {error}"),
            Self::Failed(error) => write!(f, "could not be killed: {error}"),
        }
    }
}

impl Outcome {
    /// Whether the child is known to be gone, so that the next case may start. A child that exited is gone, unless it ended
    /// with `CARD_BUSY_EXIT`: the card may still use its buffers then. A child that timed out, or whose state could not be
    /// read, is gone only when its kill confirmed it.
    fn child_gone(&self) -> bool {
        match self {
            Self::Exited(code) => *code != CARD_BUSY_EXIT,
            Self::TimedOut { kill, .. } | Self::StateUnreadable { kill, .. } => {
                matches!(kill, Kill::Gone)
            }
        }
    }

    /// Why a run stops after this outcome, for the line the parent prints. Only an outcome that is not gone stops a run, so
    /// an `Exited` here ended with `CARD_BUSY_EXIT`.
    fn stop_reason(&self) -> &'static str {
        match self {
            Self::Exited(_) => "the child ended without releasing buffers the card may still use",
            Self::TimedOut { .. } | Self::StateUnreadable { .. } => {
                "its process may still run on the card"
            }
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

/// The parts of a child process that the parent uses. The tests give a fake child, so that the failure paths run too.
trait Supervised {
    /// The exit code once the child has ended, or `None` while it runs.
    fn state(&mut self) -> io::Result<Option<i32>>;
    /// Kills the child.
    fn kill(&mut self) -> io::Result<()>;
}

impl Supervised for Child {
    fn state(&mut self) -> io::Result<Option<i32>> {
        self.try_wait()
            .map(|status| status.map(|status| status.code().unwrap_or(-1)))
    }

    fn kill(&mut self) -> io::Result<()> {
        Child::kill(self)
    }
}

/// Waits up to `limit` for the child to end, and kills it when it is still running then. A child whose state cannot be
/// read is killed too. A killed child is waited for up to `reap`, and the outcome says whether it was gone by then.
fn supervise(child: &mut impl Supervised, limit: Duration, reap: Duration) -> Outcome {
    let start = Instant::now();
    loop {
        // The state is read before the limit is checked, so a child that ended in the last interval is not a time-out.
        match child.state() {
            Ok(Some(code)) => return Outcome::Exited(code),
            Err(error) => {
                return Outcome::StateUnreadable {
                    error: error.to_string(),
                    kill: kill_and_reap(child, reap),
                };
            }
            Ok(None) if start.elapsed() >= limit => {
                return Outcome::TimedOut {
                    limit,
                    kill: kill_and_reap(child, reap),
                };
            }
            Ok(None) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Kills the child, then looks at it every 100 ms for up to `reap`, until it is gone. Gives what became of it. When the kill
/// fails there is no wait.
fn kill_and_reap(child: &mut impl Supervised, reap: Duration) -> Kill {
    if let Err(error) = child.kill() {
        return Kill::Failed(error.to_string());
    }
    let start = Instant::now();
    loop {
        match child.state() {
            Ok(Some(_)) => return Kill::Gone,
            Err(error) => return Kill::Unread(error.to_string()),
            Ok(None) if start.elapsed() >= reap => return Kill::StillThere,
            Ok(None) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Runs the child that `command` describes, and supervises it up to `limit`. The caller prints the outcome.
fn run_child(command: &mut Command, limit: Duration) -> Outcome {
    let mut child = command.spawn().expect("the child runs");
    supervise(&mut child, limit, REAP_WAIT)
}

/// Where `run_cases` stopped: after `after`, whose child is not gone, as `outcome` says, so the cases in `not_run` did not
/// start.
#[derive(Debug, PartialEq, Eq)]
struct Halt<'a> {
    after: &'a str,
    outcome: Outcome,
    not_run: &'a [&'a str],
}

/// Runs the cases in order, each with `run`, which prints the case's lines and gives its outcome. A case whose child is not
/// gone (see `Outcome::child_gone`) ends the run, so the cases after it do not start. Gives where the run stopped, or
/// `None` when every case ran.
fn run_cases<'a>(
    cases: &'a [&'a str],
    mut run: impl FnMut(&'a str) -> Outcome,
) -> Option<Halt<'a>> {
    for (position, &case) in cases.iter().enumerate() {
        let outcome = run(case);
        if !outcome.child_gone() {
            let not_run = cases.get(position + 1..).unwrap_or_default();
            return Some(Halt {
                after: case,
                outcome,
                not_run,
            });
        }
    }
    None
}

#[test]
#[ignore = "run by hand on a PC with an AMD card: docs/plans/2026-12-10-gpu-memory-setup.md"]
fn existing_heaps_on_this_pc() {
    if let Ok(case) = env::var(CASE) {
        run_case(&case);
        return;
    }
    header();
    let halt = run_cases(&CASES, |case| {
        if Some(&case) == CASES.last() {
            print_line(
                "--- every other case is done; the next case unmaps a page under an open heap",
            );
        }
        print_line(format_args!("--- {case}"));
        let outcome = run_child(&mut case_command(case), CASE_LIMIT);
        print_line(format_args!("{case}: {outcome}"));
        outcome
    });
    if let Some(halt) = halt {
        print_line(format_args!(
            "--- stopped after {}: {}, so no later case starts",
            halt.after,
            halt.outcome.stop_reason()
        ));
        if !halt.not_run.is_empty() {
            print_line(format_args!("--- not run: {}", halt.not_run.join(" ")));
        }
    }
}

/// The stand-in that the tests of `run_child` run as a child: this test binary, which ends with code 7, ends as a child
/// with a busy card or with kept objects does, or sleeps past any limit, as `STAND_IN` says. Unset, it does nothing, so a
/// normal run passes it.
#[test]
fn stand_in_child() {
    match env::var(STAND_IN).as_deref() {
        Ok("exit") => std::process::exit(7),
        Ok("sleep") => thread::sleep(Duration::from_secs(60)),
        Ok("card_busy") => {
            exit_card_busy("the stand-in", &windows::core::Error::from_hresult(E_FAIL))
        }
        Ok("kept") => end_with_kept_objects(),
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
fn a_child_that_ends_for_a_busy_card_exits_with_the_card_busy_code() {
    let outcome = run_child(&mut stand_in_command("card_busy"), Duration::from_secs(60));
    assert_eq!(outcome, Outcome::Exited(CARD_BUSY_EXIT));
}

#[test]
fn a_case_that_keeps_objects_ends_with_the_card_busy_code() {
    let outcome = run_child(&mut stand_in_command("kept"), Duration::from_secs(60));
    assert_eq!(outcome, Outcome::Exited(CARD_BUSY_EXIT));
}

/// A writer whose writes and flushes all fail, as stdout does when it is a pipe whose reader has closed.
struct BrokenPipe;

impl Write for BrokenPipe {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn a_write_error_in_the_card_busy_note_is_ignored() {
    // The test passes by returning: a panic here would unwind and release the buffers the card may still use.
    note_card_busy(
        &mut BrokenPipe,
        "a copy failed",
        &windows::core::Error::from_hresult(E_FAIL),
    );
}

#[test]
fn a_child_that_outlives_the_limit_is_killed() {
    let limit = Duration::from_millis(200);
    let outcome = run_child(&mut stand_in_command("sleep"), limit);
    assert_eq!(
        outcome,
        Outcome::TimedOut {
            limit,
            kill: Kill::Gone
        }
    );
}

/// A child for the tests of `supervise`: `state` is what the parent reads from it, and `kill` is what a kill does.
struct Fake<S, K> {
    state: S,
    kill: K,
}

impl<S, K> Supervised for Fake<S, K>
where
    S: FnMut() -> io::Result<Option<i32>>,
    K: FnMut() -> io::Result<()>,
{
    fn state(&mut self) -> io::Result<Option<i32>> {
        (self.state)()
    }

    fn kill(&mut self) -> io::Result<()> {
        (self.kill)()
    }
}

#[test]
fn a_child_whose_state_cannot_be_read_is_still_killed() {
    let kills = Cell::new(0);
    let mut reads = 0;
    let mut child = Fake {
        state: || {
            reads += 1;
            if reads == 1 {
                Err(io::Error::other("the state is gone"))
            } else {
                Ok(Some(0))
            }
        },
        kill: || {
            kills.set(kills.get() + 1);
            Ok(())
        },
    };
    let outcome = supervise(&mut child, Duration::from_secs(60), Duration::from_secs(1));
    assert_eq!(
        outcome,
        Outcome::StateUnreadable {
            error: "the state is gone".to_owned(),
            kill: Kill::Gone,
        }
    );
    assert_eq!(kills.get(), 1);
}

#[test]
fn a_child_that_cannot_be_killed_is_reported() {
    let mut child = Fake {
        state: || Ok(None),
        kill: || Err(io::Error::other("access is denied")),
    };
    let limit = Duration::from_millis(50);
    let outcome = supervise(&mut child, limit, Duration::from_millis(50));
    assert_eq!(
        outcome,
        Outcome::TimedOut {
            limit,
            kill: Kill::Failed("access is denied".to_owned()),
        }
    );
}

#[test]
fn a_killed_child_that_stays_is_said_to_be_still_running() {
    let mut child = Fake {
        state: || Ok(None),
        kill: || Ok(()),
    };
    let limit = Duration::from_millis(50);
    let outcome = supervise(&mut child, limit, Duration::from_millis(200));
    assert_eq!(
        outcome,
        Outcome::TimedOut {
            limit,
            kill: Kill::StillThere,
        }
    );
}

#[test]
fn a_state_that_stays_unreadable_after_the_kill_is_said_so() {
    let mut child = Fake {
        state: || Err(io::Error::other("no state")),
        kill: || Ok(()),
    };
    let outcome = supervise(&mut child, Duration::from_secs(60), Duration::from_secs(1));
    assert_eq!(
        outcome,
        Outcome::StateUnreadable {
            error: "no state".to_owned(),
            kill: Kill::Unread("no state".to_owned()),
        }
    );
}

#[test]
fn a_child_still_there_after_the_kill_is_said_so_in_its_line() {
    let line = Outcome::TimedOut {
        limit: Duration::from_secs(300),
        kill: Kill::StillThere,
    }
    .to_string();
    assert_eq!(
        line,
        "timed out after 300 s, and still running after the kill"
    );
}

#[test]
fn a_child_is_known_gone_only_when_it_exited_or_its_kill_confirmed_it() {
    let limit = Duration::from_secs(300);
    assert!(Outcome::Exited(0).child_gone());
    assert!(
        Outcome::TimedOut {
            limit,
            kill: Kill::Gone
        }
        .child_gone()
    );
    assert!(
        Outcome::StateUnreadable {
            error: "gone".to_owned(),
            kill: Kill::Gone
        }
        .child_gone()
    );
    let unconfirmed = || {
        [
            Kill::StillThere,
            Kill::Unread("no state".to_owned()),
            Kill::Failed("access is denied".to_owned()),
        ]
    };
    for kill in unconfirmed() {
        assert!(!Outcome::TimedOut { limit, kill }.child_gone());
    }
    for kill in unconfirmed() {
        assert!(
            !Outcome::StateUnreadable {
                error: "no state".to_owned(),
                kill
            }
            .child_gone()
        );
    }
}

#[test]
fn a_child_that_ends_with_the_card_busy_code_is_not_gone() {
    assert!(!Outcome::Exited(CARD_BUSY_EXIT).child_gone());
    // A panic exits with 101, and that child is gone, as before.
    assert!(Outcome::Exited(101).child_gone());
}

#[test]
fn a_child_that_ends_with_the_card_busy_code_ends_the_run() {
    let cases = ["one", "two", "three"];
    let mut started = Vec::new();
    let halt = run_cases(&cases, |case| {
        started.push(case);
        match case {
            "one" => Outcome::Exited(CARD_BUSY_EXIT),
            _ => Outcome::Exited(0),
        }
    });
    assert_eq!(started, ["one"]);
    let halt = halt.expect("the run stops after the card-busy child");
    assert_eq!(halt.after, "one");
    assert_eq!(halt.outcome, Outcome::Exited(CARD_BUSY_EXIT));
    assert_eq!(halt.not_run, ["two", "three"]);
}

#[test]
fn a_run_that_stops_says_what_became_of_the_child() {
    assert_eq!(
        Outcome::Exited(CARD_BUSY_EXIT).stop_reason(),
        "the child ended without releasing buffers the card may still use"
    );
    let limit = Duration::from_secs(300);
    assert_eq!(
        Outcome::TimedOut {
            limit,
            kill: Kill::StillThere,
        }
        .stop_reason(),
        "its process may still run on the card"
    );
}

#[test]
fn a_case_whose_child_may_still_run_ends_the_run_before_the_next_case() {
    let cases = ["one", "two", "three", "four"];
    let limit = Duration::from_secs(300);
    let mut started = Vec::new();
    let halt = run_cases(&cases, |case| {
        started.push(case);
        match case {
            // Killed and gone: the run goes on.
            "one" => Outcome::TimedOut {
                limit,
                kill: Kill::Gone,
            },
            // Still there after the kill: the run stops here.
            "two" => Outcome::TimedOut {
                limit,
                kill: Kill::StillThere,
            },
            _ => Outcome::Exited(0),
        }
    });
    assert_eq!(started, ["one", "two"]);
    assert_eq!(
        halt,
        Some(Halt {
            after: "two",
            outcome: Outcome::TimedOut {
                limit,
                kill: Kill::StillThere,
            },
            not_run: &["three", "four"],
        })
    );
}

#[test]
fn cases_whose_children_all_end_run_to_the_last_one() {
    let cases = ["one", "two"];
    let mut started = Vec::new();
    let halt = run_cases(&cases, |case| {
        started.push(case);
        Outcome::Exited(0)
    });
    assert_eq!(started, ["one", "two"]);
    assert_eq!(halt, None);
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
    unsafe { fill_memory(row.memory(), row.len(), A) };
    // SAFETY: as above, and the pages hold pattern A.
    assert_eq!(unsafe { verdict_memory(row.memory(), row.len(), A) }, "ok");
    row.unmap();
}

#[test]
fn a_piece_never_runs_across_a_page() {
    let mut block = vec![0_u8; 4 * PAGE];
    // The memory starts part way into a page, so the first piece is short.
    let start = block.as_mut_ptr().wrapping_add(0x1234);
    let bytes = 3 * PAGE;
    let mut pieces = Vec::new();
    let record = |offset: usize, piece: &mut [u8]| pieces.push((offset, piece.len()));
    // SAFETY: the `bytes` bytes from `start` lie in `block`, which only this test uses, and the pieces are not kept.
    unsafe { each_piece(start, bytes, record) };
    let mut next = 0;
    for (offset, len) in pieces {
        assert_eq!(offset, next, "the pieces follow one another");
        let first_byte = start.addr() + offset;
        assert_eq!(
            first_byte / PAGE,
            (first_byte + len - 1) / PAGE,
            "a piece of {len} bytes at {first_byte:#x} runs across a page"
        );
        next += len;
    }
    assert_eq!(next, bytes, "the pieces cover the bytes");
}

#[test]
fn a_page_in_the_wrong_place_is_found_at_its_offset() {
    let row = Row::new(2);
    // SAFETY: the 2 pages are mapped read-write, and only this test knows them.
    unsafe { fill_memory(row.memory(), row.len(), A) };
    // SAFETY: as above, and the pages hold pattern A.
    assert_eq!(unsafe { verdict_memory(row.memory(), row.len(), A) }, "ok");
    // Page 1 gets the bytes of page 0, so its first byte has the pattern of offset 0, not that of offset PAGE.
    // SAFETY: the copy stays within the two pages, each of which is mapped read-write, and only this test knows them.
    unsafe { ptr::copy_nonoverlapping(row.memory(), row.memory().wrapping_add(PAGE), PAGE) };
    // SAFETY: as above.
    let wrong = unsafe { verdict_memory(row.memory(), row.len(), A) };
    assert_eq!(wrong, format!("wrong at {PAGE}"));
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

#[test]
fn a_removed_device_ends_a_copy_as_removed_even_when_its_fence_reads_as_reached() {
    let failed = windows::core::Error::from_hresult(E_FAIL);
    assert_eq!(copy_ended(Some(E_FAIL), &Ok(true)), Ended::Removed);
    assert_eq!(copy_ended(Some(E_FAIL), &Ok(false)), Ended::Removed);
    assert_eq!(copy_ended(Some(E_FAIL), &Err(failed)), Ended::Removed);
}

#[test]
fn a_copy_on_a_present_device_ends_by_its_result() {
    let failed = windows::core::Error::from_hresult(E_FAIL);
    assert_eq!(copy_ended(None, &Ok(true)), Ended::Finished);
    assert_eq!(copy_ended(None, &Ok(false)), Ended::Unfinished);
    assert_eq!(copy_ended(None, &Err(failed)), Ended::Unfinished);
}

#[test]
fn objects_stay_in_use_while_a_copy_has_not_finished() {
    assert!(still_in_use(&[Some(Ended::Unfinished)]));
    assert!(still_in_use(&[
        Some(Ended::Finished),
        Some(Ended::Unfinished)
    ]));
    assert!(still_in_use(&[
        Some(Ended::Finished),
        None,
        Some(Ended::Unfinished)
    ]));
}

#[test]
fn objects_are_released_after_a_removal_or_finished_copies() {
    assert!(!still_in_use(&[]));
    assert!(!still_in_use(&[Some(Ended::Finished), None, None]));
    assert!(!still_in_use(&[
        Some(Ended::Finished),
        Some(Ended::Removed),
        None
    ]));
    assert!(!still_in_use(&[Some(Ended::Removed)]));
}

#[test]
fn an_unfinished_copy_is_said_to_have_not_finished_or_failed() {
    let failed = windows::core::Error::from_hresult(E_FAIL);
    assert_eq!(copy_state(&Ok(false)), "did not finish");
    assert_eq!(copy_state(&Err(failed)), "failed");
    assert_eq!(copy_state(&Ok(true)), "");
}

/// The number of bytes that the gated copy moves.
const GATED_BYTES: usize = 256;

/// A `Gpu` on the software device, for the tests that need no card.
fn warp_gpu() -> Gpu {
    // SAFETY: the call has no pointer arguments; the binding owns the factory it returns.
    let factory: IDXGIFactory4 =
        unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.expect("a factory");
    // SAFETY: the call has no pointer arguments.
    let warp = unsafe { factory.EnumWarpAdapter::<IDXGIAdapter1>() }.expect("a software adapter");
    Gpu::new(device(&warp))
}

/// A gpu with a copy queued behind a gate that is still closed, and the buffers that the copy uses. Dropping it opens the
/// gate and waits until the queue has finished the copy, and only then are the buffers released. So a test that fails
/// while the copy is queued releases nothing that the card may still use.
struct Gated {
    gpu: Gpu,
    upload: ID3D12Resource,
    readback: ID3D12Resource,
    gate: ID3D12Fence,
}

impl Gated {
    /// Opens the gate, unless it is open already.
    fn open(&self) {
        // SAFETY: the gate is live.
        if unsafe { self.gate.GetCompletedValue() } == 0 {
            // SAFETY: the gate is live.
            if let Err(error) = unsafe { self.gate.Signal(1) } {
                exit_card_busy("the gate did not open", &error);
            }
        }
    }
}

impl Drop for Gated {
    fn drop(&mut self) {
        self.open();
        // SAFETY: the fence is live, and a null event waits until its value is reached (see `Gpu::copy`).
        if let Err(error) = unsafe {
            self.gpu
                .fence
                .SetEventOnCompletion(self.gpu.next, HANDLE::default())
        } {
            exit_card_busy("the wait for the queue failed", &error);
        }
    }
}

/// On the software device: a copy from an upload buffer to a readback buffer, whose queue waits on a gate that is still
/// closed, so the copy cannot finish until the gate opens.
fn gated_copy() -> Gated {
    let gpu = warp_gpu();
    let size = u64::try_from(GATED_BYTES).expect("the size fits");
    let upload = gpu.buffer(D3D12_HEAP_TYPE_UPLOAD, size);
    let readback = gpu.buffer(D3D12_HEAP_TYPE_READBACK, size);
    // SAFETY: the mapped buffer holds `GATED_BYTES` bytes, and the card does not use it yet.
    fill(
        unsafe { slice::from_raw_parts_mut(map(&upload), GATED_BYTES) },
        B,
    );
    store_fence();
    // SAFETY: the call has no pointer arguments.
    let gate: ID3D12Fence =
        unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a gate");
    // SAFETY: the gate is live, and `Gated` keeps it until the queue has passed it.
    unsafe { gpu.queue.Wait(&gate, 1) }.expect("the queue waits");
    Gated {
        gpu,
        upload,
        readback,
        gate,
    }
}

/// A copy that the queue cannot start gives up at its limit, and the wait for it does not go on for ever.
#[test]
fn a_polled_copy_gives_up_at_its_limit() {
    let mut gated = gated_copy();
    let size = u64::try_from(GATED_BYTES).expect("the size fits");
    assert_eq!(
        gated
            .gpu
            .copy_polled(
                &gated.upload,
                &gated.readback,
                size,
                Duration::from_millis(50)
            )
            .ok(),
        Some(false)
    );

    gated.open();
    assert!(
        reaches(&gated.gpu.fence, gated.gpu.next, Duration::from_secs(10)),
        "the first copy did not finish"
    );
    // SAFETY: the mapped buffer holds `GATED_BYTES` bytes, and the card is idle.
    fill(
        unsafe { slice::from_raw_parts_mut(map(&gated.readback), GATED_BYTES) },
        C,
    );
    assert_eq!(
        gated
            .gpu
            .copy_polled(
                &gated.upload,
                &gated.readback,
                size,
                Duration::from_secs(10)
            )
            .ok(),
        Some(true)
    );
    // SAFETY: the mapped buffer holds `GATED_BYTES` bytes, and the card has finished writing them.
    let bytes = unsafe { slice::from_raw_parts(map(&gated.readback), GATED_BYTES) };
    assert_eq!(first_wrong(bytes, B), None);
}

/// No list is recorded over a copy that has not finished: the next copy is refused, and the one before still runs.
#[test]
fn a_copy_is_refused_while_an_earlier_copy_is_unfinished() {
    let mut gated = gated_copy();
    let size = u64::try_from(GATED_BYTES).expect("the size fits");
    assert_eq!(
        gated
            .gpu
            .copy_polled(
                &gated.upload,
                &gated.readback,
                size,
                Duration::from_millis(50)
            )
            .ok(),
        Some(false)
    );
    let refused = gated.gpu.copy_polled(
        &gated.upload,
        &gated.readback,
        size,
        Duration::from_millis(50),
    );
    let error = refused.expect_err("a list was recorded over a copy that has not finished");
    assert_eq!(error.message(), "an earlier copy has not finished");

    gated.open();
    assert!(
        reaches(&gated.gpu.fence, gated.gpu.next, Duration::from_secs(10)),
        "the first copy did not finish"
    );
}

/// Dropping a gated copy finishes the copy before its buffers are released, so a test that fails while the copy is queued
/// releases nothing that the card may still use.
#[test]
fn a_gated_copy_is_finished_when_it_is_dropped() {
    let mut gated = gated_copy();
    let size = u64::try_from(GATED_BYTES).expect("the size fits");
    assert_eq!(
        gated
            .gpu
            .copy_polled(
                &gated.upload,
                &gated.readback,
                size,
                Duration::from_millis(50)
            )
            .ok(),
        Some(false)
    );
    let fence = gated.gpu.fence.clone();
    drop(gated);
    // SAFETY: the fence is live, since this test holds a reference to it.
    let completed = unsafe { fence.GetCompletedValue() };
    assert_eq!(
        completed, 1,
        "the copy did not finish before it was dropped"
    );
}

/// A fence that is never signalled is not waited for longer than the limit.
#[test]
fn a_wait_for_a_fence_that_is_not_reached_gives_up_at_its_limit() {
    let gpu = warp_gpu();
    // SAFETY: the call has no pointer arguments.
    let fence: ID3D12Fence =
        unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence");
    assert!(!reaches(&fence, 1, Duration::from_millis(50)));
}

/// The checks of a heap that does not open are not run, and the function says so.
#[test]
fn checks_of_a_heap_that_does_not_open_say_they_did_not_run() {
    let mut gpu = warp_gpu();
    let mut bytes = vec![0_u8; 1000];
    fill(&mut bytes, A);
    let refused = |_: &Gpu| -> windows::core::Result<ID3D12Heap> {
        Err(windows::core::Error::from_hresult(E_FAIL))
    };
    // SAFETY: `bytes` holds 1000 bytes of pattern A that nothing else uses, and the heap is never made.
    let ran = unsafe {
        check_heap_with(
            "test",
            &mut gpu,
            bytes.as_mut_ptr(),
            bytes.len(),
            A,
            "open",
            refused,
        )
    };
    assert!(!ran);
}

#[test]
fn the_time_out_text_follows_the_limit() {
    assert_eq!(timed_out(Duration::from_secs(3)), "timed out after 3 s");
    assert_eq!(timed_out(COPY_LIMIT), "timed out after 10 s");
}

#[test]
fn a_rate_is_in_gigabytes_a_second() {
    let rate = gigabytes_a_second(500_000_000, Duration::from_millis(250));
    assert!((rate - 2.0).abs() < 1e-9, "{rate}");
}
