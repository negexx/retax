//! Draws one red triangle on a blue 64x64 picture through the console's Direct3D 12 calls, reads the picture back and
//! returns `PASS` only if the pixels are right. A failed step returns its number.
//!
//! The calls and structures are declared here, from Microsoft's documentation of the PC's Direct3D 12 and the PC header
//! `d3d12.h`. One thing differs on the console: a method that returns a value follows the plain C rule, so a descriptor
//! handle is the return value, not written through a pointer as on the PC.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::hint::black_box;
use core::mem::{offset_of, transmute_copy, zeroed};
use core::panic::PanicInfo;
use core::ptr::{null, null_mut};

/// The code `start` returns when every step passes.
const PASS: u32 = 0x3D12;

/// The code `start` returns if the method that retax does not implement comes back.
const CONTINUED: u32 = 99;

#[link(name = "d3d12_xs", kind = "raw-dylib")]
unsafe extern "system" {
    // The console's device creation. The first argument is the adapter and the second a console-only structure.
    fn D3D12XboxCreateDevice(
        adapter: *const c_void,
        parameters: *const c_void,
        riid: *const Guid,
        device: *mut *mut c_void,
    ) -> i32;
    fn D3D12SerializeVersionedRootSignature(
        desc: *const VersionedRootSignatureDesc,
        blob: *mut *mut c_void,
        errors: *mut *mut c_void,
    ) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetEnvironmentVariableW(name: *const u16, buffer: *mut u16, size: u32) -> u32;
}

// The optimiser turns the zeroing of the pipeline description into a call to `memset`, and no C runtime is linked.
#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "C" {
    #[allow(dead_code, reason = "only calls that the compiler writes use it")]
    fn memset(destination: *mut c_void, value: i32, count: usize) -> *mut c_void;
}

// The positions of the methods in each object's table, as in `d3d12.h`.
// ID3D12Device
const CREATE_COMMAND_QUEUE: usize = 8;
const CREATE_COMMAND_ALLOCATOR: usize = 9;
const CREATE_GRAPHICS_PIPELINE_STATE: usize = 10;
const CREATE_COMMAND_LIST: usize = 12;
const CREATE_DESCRIPTOR_HEAP: usize = 14;
const CREATE_ROOT_SIGNATURE: usize = 16;
/// `CreateConstantBufferView`, which retax does not implement.
const UNIMPLEMENTED: usize = 17;
const CREATE_RENDER_TARGET_VIEW: usize = 20;
const CREATE_COMMITTED_RESOURCE: usize = 27;
const CREATE_FENCE: usize = 36;
// ID3D12CommandQueue
const EXECUTE_COMMAND_LISTS: usize = 10;
const SIGNAL: usize = 14;
// ID3D12GraphicsCommandList
const CLOSE: usize = 9;
const DRAW_INSTANCED: usize = 12;
const COPY_TEXTURE_REGION: usize = 16;
const SET_PRIMITIVE_TOPOLOGY: usize = 20;
const SET_VIEWPORTS: usize = 21;
const SET_SCISSOR_RECTS: usize = 22;
const RESOURCE_BARRIER: usize = 26;
const SET_GRAPHICS_ROOT_SIGNATURE: usize = 30;
const SET_RENDER_TARGETS: usize = 46;
const CLEAR_RENDER_TARGET_VIEW: usize = 48;
// ID3D12DescriptorHeap
const GET_CPU_HEAP_START: usize = 9;
// ID3D12Resource
const MAP: usize = 8;
const UNMAP: usize = 9;
// ID3D12Fence
const GET_COMPLETED_VALUE: usize = 8;
const SET_EVENT_ON_COMPLETION: usize = 9;
// ID3DBlob
const GET_BUFFER_POINTER: usize = 3;
const GET_BUFFER_SIZE: usize = 4;

/// An interface ID.
#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

// The game asks for the device as `ID3D12Device11`, and for the queue, the allocator and the heap by their PC IDs
// (observed). The other IDs are assumed to be the PC's IDs of each object's first interface. The game makes its command
// list with a console-only method and a non-PC ID, so the PC ID of the command list and its position 12 are assumed.
// The device call's second argument is a console-only structure, passed as null on purpose: retax does not read it.
const IID_DEVICE: Guid = Guid(
    0x5405_c344,
    0xd457,
    0x444e,
    [0xb4, 0xdd, 0x23, 0x66, 0xe4, 0x5a, 0xee, 0x39],
);
const IID_COMMAND_QUEUE: Guid = Guid(
    0x0ec8_70a6,
    0x5d7e,
    0x4c22,
    [0x8c, 0xfc, 0x5b, 0xaa, 0xe0, 0x76, 0x16, 0xed],
);
const IID_COMMAND_ALLOCATOR: Guid = Guid(
    0x6102_dee4,
    0xaf59,
    0x4b09,
    [0xb9, 0x99, 0xb4, 0x4d, 0x73, 0xf0, 0x9b, 0x24],
);
const IID_COMMAND_LIST: Guid = Guid(
    0x5b16_0d0f,
    0xac1b,
    0x4185,
    [0x8b, 0xa8, 0xb3, 0xae, 0x42, 0xa5, 0xa4, 0x55],
);
const IID_DESCRIPTOR_HEAP: Guid = Guid(
    0x8efb_471d,
    0x616c,
    0x4f49,
    [0x90, 0xf7, 0x12, 0x7b, 0xb7, 0x63, 0xfa, 0x51],
);
const IID_RESOURCE: Guid = Guid(
    0x6964_42be,
    0xa72e,
    0x4059,
    [0xbc, 0x79, 0x5b, 0x5c, 0x98, 0x04, 0x0f, 0xad],
);
const IID_FENCE: Guid = Guid(
    0x0a75_3dcf,
    0xc4d8,
    0x4b91,
    [0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76],
);
const IID_ROOT_SIGNATURE: Guid = Guid(
    0xc54a_6b66,
    0x72df,
    0x4ee8,
    [0x8b, 0xe5, 0xa9, 0x46, 0xa1, 0x42, 0x92, 0x14],
);
const IID_PIPELINE_STATE: Guid = Guid(
    0x765a_30f3,
    0xf624,
    0x4c6f,
    [0xa8, 0x28, 0xac, 0xe9, 0x48, 0x62, 0x24, 0x45],
);

// The values of the enumerations used below, as in `d3d12.h` and `dxgiformat.h`.
const COMMAND_LIST_TYPE_DIRECT: i32 = 0;
const ROOT_SIGNATURE_VERSION_1_0: u32 = 1;
const DESCRIPTOR_HEAP_TYPE_RTV: i32 = 2;
const BLEND_ZERO: u32 = 1;
const BLEND_ONE: u32 = 2;
const BLEND_OP_ADD: u32 = 1;
const LOGIC_OP_NOOP: u32 = 4;
const COLOR_WRITE_ENABLE_ALL: u8 = 0xF;
const COMPARISON_FUNC_LESS: u32 = 2;
const COMPARISON_FUNC_ALWAYS: u32 = 8;
const STENCIL_OP_KEEP: u32 = 1;
const FILL_MODE_SOLID: u32 = 3;
const CULL_MODE_NONE: u32 = 1;
const TOPOLOGY_TYPE_TRIANGLE: u32 = 3;
const TOPOLOGY_TRIANGLE_LIST: u32 = 4;
const FORMAT_UNKNOWN: u32 = 0;
const FORMAT_R8G8B8A8_UNORM: u32 = 28;
const HEAP_TYPE_DEFAULT: u32 = 1;
const HEAP_TYPE_READBACK: u32 = 3;
const RESOURCE_DIMENSION_BUFFER: u32 = 1;
const RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;
const TEXTURE_LAYOUT_UNKNOWN: u32 = 0;
const TEXTURE_LAYOUT_ROW_MAJOR: u32 = 1;
const RESOURCE_FLAG_NONE: u32 = 0;
const RESOURCE_FLAG_ALLOW_RENDER_TARGET: u32 = 1;
const STATE_RENDER_TARGET: u32 = 0x4;
const STATE_COPY_DEST: u32 = 0x400;
const STATE_COPY_SOURCE: u32 = 0x800;
const BARRIER_TYPE_TRANSITION: u32 = 0;
const ALL_SUBRESOURCES: u32 = u32::MAX;
const COPY_SUBRESOURCE_INDEX: u32 = 0;
const COPY_PLACED_FOOTPRINT: u32 = 1;

/// The width and the height of the picture, in pixels.
const SIZE: u32 = 64;
/// The bytes from one row of the readback buffer to the next: 64 pixels of 4 bytes.
const ROW_PITCH: u32 = 256;
/// The size of the readback buffer.
const READBACK_BYTES: usize = 64 * 256;

// The structures below are laid out as in `d3d12.h`. The checks after them compare sizes and offsets with the header's.

#[repr(C)]
struct CommandQueueDesc {
    kind: i32,
    priority: i32,
    flags: u32,
    node_mask: u32,
}

#[repr(C)]
struct DescriptorHeapDesc {
    kind: i32,
    count: u32,
    flags: u32,
    node_mask: u32,
}

#[repr(C)]
struct RootSignatureDesc {
    parameter_count: u32,
    parameters: *const c_void,
    sampler_count: u32,
    samplers: *const c_void,
    flags: u32,
}

/// `D3D12_VERSIONED_ROOT_SIGNATURE_DESC`, whose union holds the version 1.0 description here. Each member of the union
/// has the same size.
#[repr(C)]
struct VersionedRootSignatureDesc {
    version: u32,
    desc: RootSignatureDesc,
}

#[repr(C)]
struct ShaderBytecode {
    code: *const u8,
    length: usize,
}

#[repr(C)]
struct StreamOutputDesc {
    entries: *const c_void,
    entry_count: u32,
    strides: *const u32,
    stride_count: u32,
    rasterized_stream: u32,
}

#[repr(C)]
struct RenderTargetBlendDesc {
    blend_enable: i32,
    logic_op_enable: i32,
    src_blend: u32,
    dest_blend: u32,
    blend_op: u32,
    src_blend_alpha: u32,
    dest_blend_alpha: u32,
    blend_op_alpha: u32,
    logic_op: u32,
    write_mask: u8,
}

#[repr(C)]
struct BlendDesc {
    alpha_to_coverage: i32,
    independent_blend: i32,
    render_targets: [RenderTargetBlendDesc; 8],
}

#[repr(C)]
struct RasterizerDesc {
    fill_mode: u32,
    cull_mode: u32,
    front_counter_clockwise: i32,
    depth_bias: i32,
    depth_bias_clamp: f32,
    slope_scaled_depth_bias: f32,
    depth_clip: i32,
    multisample: i32,
    antialiased_line: i32,
    forced_sample_count: u32,
    conservative_raster: u32,
}

#[repr(C)]
struct StencilOpDesc {
    fail: u32,
    depth_fail: u32,
    pass: u32,
    function: u32,
}

#[repr(C)]
struct DepthStencilDesc {
    depth_enable: i32,
    depth_write_mask: u32,
    depth_function: u32,
    stencil_enable: i32,
    stencil_read_mask: u8,
    stencil_write_mask: u8,
    front_face: StencilOpDesc,
    back_face: StencilOpDesc,
}

#[repr(C)]
struct InputLayoutDesc {
    elements: *const c_void,
    count: u32,
}

#[repr(C)]
struct SampleDesc {
    count: u32,
    quality: u32,
}

#[repr(C)]
struct CachedPipelineState {
    blob: *const c_void,
    size: usize,
}

#[repr(C)]
struct GraphicsPipelineStateDesc {
    root_signature: *mut c_void,
    vs: ShaderBytecode,
    ps: ShaderBytecode,
    ds: ShaderBytecode,
    hs: ShaderBytecode,
    gs: ShaderBytecode,
    stream_output: StreamOutputDesc,
    blend: BlendDesc,
    sample_mask: u32,
    rasterizer: RasterizerDesc,
    depth_stencil: DepthStencilDesc,
    input_layout: InputLayoutDesc,
    strip_cut_value: u32,
    topology_type: u32,
    render_target_count: u32,
    rtv_formats: [u32; 8],
    dsv_format: u32,
    sample: SampleDesc,
    node_mask: u32,
    cached_pso: CachedPipelineState,
    flags: u32,
}

#[repr(C)]
struct HeapProperties {
    kind: u32,
    cpu_page_property: u32,
    memory_pool: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
}

#[repr(C)]
struct ResourceDesc {
    dimension: u32,
    alignment: u64,
    width: u64,
    height: u32,
    depth_or_array_size: u16,
    mip_levels: u16,
    format: u32,
    sample: SampleDesc,
    layout: u32,
    flags: u32,
}

/// `D3D12_RESOURCE_BARRIER`, whose union holds a transition here. The other members of the union are smaller.
#[repr(C)]
struct ResourceBarrier {
    kind: u32,
    flags: u32,
    resource: *mut c_void,
    subresource: u32,
    state_before: u32,
    state_after: u32,
}

#[repr(C)]
struct PlacedFootprint {
    offset: u64,
    format: u32,
    width: u32,
    height: u32,
    depth: u32,
    row_pitch: u32,
}

/// `D3D12_TEXTURE_COPY_LOCATION`, whose union holds a placed footprint or a subresource index. The index is the first
/// four bytes of the union, so a footprint of zeros names subresource 0.
#[repr(C)]
struct TextureCopyLocation {
    resource: *mut c_void,
    kind: u32,
    footprint: PlacedFootprint,
}

#[repr(C)]
struct Viewport {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    min_depth: f32,
    max_depth: f32,
}

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Range {
    begin: usize,
    end: usize,
}

const _: () = {
    assert!(size_of::<Guid>() == 16);
    assert!(size_of::<CommandQueueDesc>() == 16);
    assert!(size_of::<DescriptorHeapDesc>() == 16);
    assert!(size_of::<RootSignatureDesc>() == 40);
    assert!(size_of::<VersionedRootSignatureDesc>() == 48);
    assert!(offset_of!(VersionedRootSignatureDesc, desc) == 8);
    assert!(size_of::<ShaderBytecode>() == 16);
    assert!(size_of::<StreamOutputDesc>() == 32);
    assert!(size_of::<RenderTargetBlendDesc>() == 40);
    assert!(size_of::<BlendDesc>() == 328);
    assert!(size_of::<RasterizerDesc>() == 44);
    assert!(size_of::<DepthStencilDesc>() == 52);
    assert!(offset_of!(DepthStencilDesc, front_face) == 20);
    assert!(size_of::<InputLayoutDesc>() == 16);
    assert!(size_of::<CachedPipelineState>() == 16);
    assert!(size_of::<GraphicsPipelineStateDesc>() == 656);
    assert!(offset_of!(GraphicsPipelineStateDesc, stream_output) == 88);
    assert!(offset_of!(GraphicsPipelineStateDesc, blend) == 120);
    assert!(offset_of!(GraphicsPipelineStateDesc, sample_mask) == 448);
    assert!(offset_of!(GraphicsPipelineStateDesc, rasterizer) == 452);
    assert!(offset_of!(GraphicsPipelineStateDesc, depth_stencil) == 496);
    assert!(offset_of!(GraphicsPipelineStateDesc, input_layout) == 552);
    assert!(offset_of!(GraphicsPipelineStateDesc, topology_type) == 572);
    assert!(offset_of!(GraphicsPipelineStateDesc, rtv_formats) == 580);
    assert!(offset_of!(GraphicsPipelineStateDesc, sample) == 616);
    assert!(offset_of!(GraphicsPipelineStateDesc, cached_pso) == 632);
    assert!(offset_of!(GraphicsPipelineStateDesc, flags) == 648);
    assert!(size_of::<HeapProperties>() == 20);
    assert!(size_of::<ResourceDesc>() == 56);
    assert!(offset_of!(ResourceDesc, format) == 32);
    assert!(offset_of!(ResourceDesc, flags) == 48);
    assert!(size_of::<ResourceBarrier>() == 32);
    assert!(offset_of!(ResourceBarrier, resource) == 8);
    assert!(offset_of!(ResourceBarrier, state_after) == 24);
    assert!(size_of::<PlacedFootprint>() == 32);
    assert!(size_of::<TextureCopyLocation>() == 48);
    assert!(offset_of!(TextureCopyLocation, footprint) == 16);
    assert!(size_of::<Viewport>() == 24);
    assert!(size_of::<Rect>() == 16);
    assert!(size_of::<Range>() == 16);
};

/// The vertex shader and the pixel shader, which `build.rs` compiles. The two pointers here are also what gives the image
/// the base relocations that retax needs to load it, so the program reads them through `black_box`, which keeps them.
static SHADERS: [&[u8]; 2] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/vs.dxbc")),
    include_bytes!(concat!(env!("OUT_DIR"), "/ps.dxbc")),
];

/// The method at `position` of the table that `object` begins with.
///
/// # Safety
///
/// `object` must be a live object whose table has a method at `position`, and `F` must be a function pointer with the
/// signature of that method.
unsafe fn method<F: Copy>(object: *mut c_void, position: usize) -> F {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    // SAFETY: the object begins with the pointer to its table.
    let table = unsafe { object.cast::<*const usize>().read() };
    // SAFETY: the table has a method at `position`.
    let address = unsafe { table.add(position).read() };
    // SAFETY: `F` is a function pointer of the size of an address, and the address is that method's.
    unsafe { transmute_copy(&address) }
}

/// Gives the object that `create` writes, or `step` when the call fails.
fn created(step: u32, create: impl FnOnce(*mut *mut c_void) -> i32) -> Result<*mut c_void, u32> {
    let mut object = null_mut();
    if create(&raw mut object) < 0 || object.is_null() {
        return Err(step);
    }
    Ok(object)
}

/// Gives `step` as the error when `result` is a failure.
fn succeeded(step: u32, result: i32) -> Result<(), u32> {
    if result < 0 { Err(step) } else { Ok(()) }
}

#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    match draw() {
        Ok(()) => PASS,
        Err(step) => step,
    }
}

/// Runs the steps in order. The error is the number of the first one that fails.
fn draw() -> Result<(), u32> {
    // Step 1: the device.
    // SAFETY: no adapter and no parameters are given, and the last two pointers are as the call takes them.
    let device = created(1, |out| unsafe {
        D3D12XboxCreateDevice(null(), null(), &IID_DEVICE, out)
    })?;
    if unimplemented_method_asked_for() {
        // SAFETY: retax stops the run here. The method gets only the object, because it does not come back.
        unsafe {
            let call: unsafe extern "system" fn(*mut c_void) = method(device, UNIMPLEMENTED);
            call(device);
        }
        return Err(CONTINUED);
    }
    // Step 2: the command queue.
    let queue = command_queue(device)?;
    // Step 3: the command allocator.
    let allocator = command_allocator(device)?;
    // Steps 4 and 5: the root signature, which is empty.
    let root_signature = root_signature(device)?;
    // Step 6: the pipeline state.
    let pipeline = pipeline_state(device, root_signature)?;
    // Step 7: the command list. It starts open, with the pipeline state set.
    let list = command_list(device, allocator, pipeline)?;
    // Steps 8 and 9: the picture that is drawn on, with its view in a descriptor heap.
    let heap = descriptor_heap(device)?;
    let (target, view) = render_target(device, heap)?;
    // Step 10: the buffer the picture is copied to, which the CPU can read.
    let readback = readback_buffer(device)?;
    // Step 11: the fence that says when the GPU is done.
    let fence = fence(device)?;

    record(list, root_signature, view, target, readback);
    // Steps 12 to 15: run the commands and wait for them.
    run(queue, list, fence)?;
    // Steps 16 to 18: read the picture.
    check(readback)
}

/// Whether the environment variable that asks for the call to an unimplemented method is set.
fn unimplemented_method_asked_for() -> bool {
    // The name in UTF-16, with the zero that ends it.
    let mut name = [0_u16; 34];
    for (wide, ascii) in name.iter_mut().zip(b"RETAX_GRAPHICS_TEST_UNIMPLEMENTED\0") {
        *wide = u16::from(*ascii);
    }
    // SAFETY: the name ends with a zero. With a size of 0 nothing is written, and the result is 0 only if the variable
    // is not set.
    unsafe { GetEnvironmentVariableW(name.as_ptr(), null_mut(), 0) != 0 }
}

fn command_queue(device: *mut c_void) -> Result<*mut c_void, u32> {
    let desc = CommandQueueDesc {
        kind: COMMAND_LIST_TYPE_DIRECT,
        priority: 0,
        flags: 0,
        node_mask: 0,
    };
    // SAFETY: the signature is `ID3D12Device::CreateCommandQueue`, and the pointers live across the call.
    created(2, |out| unsafe {
        let call: unsafe extern "system" fn(
            *mut c_void,
            *const CommandQueueDesc,
            *const Guid,
            *mut *mut c_void,
        ) -> i32 = method(device, CREATE_COMMAND_QUEUE);
        call(device, &raw const desc, &IID_COMMAND_QUEUE, out)
    })
}

fn command_allocator(device: *mut c_void) -> Result<*mut c_void, u32> {
    // SAFETY: the signature is `ID3D12Device::CreateCommandAllocator`.
    created(3, |out| unsafe {
        let call: unsafe extern "system" fn(
            *mut c_void,
            i32,
            *const Guid,
            *mut *mut c_void,
        ) -> i32 = method(device, CREATE_COMMAND_ALLOCATOR);
        call(
            device,
            COMMAND_LIST_TYPE_DIRECT,
            &IID_COMMAND_ALLOCATOR,
            out,
        )
    })
}

fn root_signature(device: *mut c_void) -> Result<*mut c_void, u32> {
    let desc = VersionedRootSignatureDesc {
        version: ROOT_SIGNATURE_VERSION_1_0,
        desc: RootSignatureDesc {
            parameter_count: 0,
            parameters: null(),
            sampler_count: 0,
            samplers: null(),
            flags: 0,
        },
    };
    // SAFETY: the description lives across the call, and no error blob is asked for.
    let blob = created(4, |out| unsafe {
        D3D12SerializeVersionedRootSignature(&raw const desc, out, null_mut())
    })?;
    // SAFETY: `blob` is the blob the call gave, and the two signatures are those of `ID3DBlob`.
    let (bytes, length) = unsafe {
        let pointer: unsafe extern "system" fn(*mut c_void) -> *const c_void =
            method(blob, GET_BUFFER_POINTER);
        let size: unsafe extern "system" fn(*mut c_void) -> usize = method(blob, GET_BUFFER_SIZE);
        (pointer(blob), size(blob))
    };
    // SAFETY: the signature is `ID3D12Device::CreateRootSignature`, and the blob holds `length` bytes at `bytes`.
    created(5, |out| unsafe {
        let call: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const c_void,
            usize,
            *const Guid,
            *mut *mut c_void,
        ) -> i32 = method(device, CREATE_ROOT_SIGNATURE);
        call(device, 0, bytes, length, &IID_ROOT_SIGNATURE, out)
    })
}

fn shader(code: &'static [u8]) -> ShaderBytecode {
    ShaderBytecode {
        code: code.as_ptr(),
        length: code.len(),
    }
}

/// The blending that `CD3DX12_DEFAULT` gives: none, and every colour channel written.
const DEFAULT_TARGET: RenderTargetBlendDesc = RenderTargetBlendDesc {
    blend_enable: 0,
    logic_op_enable: 0,
    src_blend: BLEND_ONE,
    dest_blend: BLEND_ZERO,
    blend_op: BLEND_OP_ADD,
    src_blend_alpha: BLEND_ONE,
    dest_blend_alpha: BLEND_ZERO,
    blend_op_alpha: BLEND_OP_ADD,
    logic_op: LOGIC_OP_NOOP,
    write_mask: COLOR_WRITE_ENABLE_ALL,
};

/// The stencil operations that `CD3DX12_DEFAULT` gives a face: keep the stencil value, and always pass the test.
const DEFAULT_STENCIL_FACE: StencilOpDesc = StencilOpDesc {
    fail: STENCIL_OP_KEEP,
    depth_fail: STENCIL_OP_KEEP,
    pass: STENCIL_OP_KEEP,
    function: COMPARISON_FUNC_ALWAYS,
};

fn pipeline_state(device: *mut c_void, root_signature: *mut c_void) -> Result<*mut c_void, u32> {
    // SAFETY: every field of the description is a number or a raw pointer, for which all zeros is a value. Zero means
    // none or off for the fields not set below.
    let mut desc: GraphicsPipelineStateDesc = unsafe { zeroed() };
    desc.root_signature = root_signature;
    let [vertex_shader, pixel_shader] = *black_box(&SHADERS);
    desc.vs = shader(vertex_shader);
    desc.ps = shader(pixel_shader);
    // Zero is not a valid comparison, stencil, blend or blend operation value, so these take the defaults that
    // `CD3DX12_DEFAULT` gives. Render targets 1 to 7 are unused, and get the same blending, so none of them holds an
    // invalid zero.
    desc.blend.render_targets = [DEFAULT_TARGET; 8];
    desc.depth_stencil.depth_function = COMPARISON_FUNC_LESS;
    desc.depth_stencil.front_face = DEFAULT_STENCIL_FACE;
    desc.depth_stencil.back_face = DEFAULT_STENCIL_FACE;
    desc.sample_mask = u32::MAX;
    desc.rasterizer.fill_mode = FILL_MODE_SOLID;
    desc.rasterizer.cull_mode = CULL_MODE_NONE;
    desc.rasterizer.depth_clip = 1;
    desc.topology_type = TOPOLOGY_TYPE_TRIANGLE;
    desc.render_target_count = 1;
    desc.rtv_formats[0] = FORMAT_R8G8B8A8_UNORM;
    desc.sample.count = 1;
    // SAFETY: the signature is `ID3D12Device::CreateGraphicsPipelineState`. The shaders are in the image, and the root
    // signature is a live object.
    created(6, |out| unsafe {
        let call: unsafe extern "system" fn(
            *mut c_void,
            *const GraphicsPipelineStateDesc,
            *const Guid,
            *mut *mut c_void,
        ) -> i32 = method(device, CREATE_GRAPHICS_PIPELINE_STATE);
        call(device, &raw const desc, &IID_PIPELINE_STATE, out)
    })
}

fn command_list(
    device: *mut c_void,
    allocator: *mut c_void,
    pipeline: *mut c_void,
) -> Result<*mut c_void, u32> {
    // SAFETY: the signature is `ID3D12Device::CreateCommandList`, and the objects are live.
    created(7, |out| unsafe {
        let call: unsafe extern "system" fn(
            *mut c_void,
            u32,
            i32,
            *mut c_void,
            *mut c_void,
            *const Guid,
            *mut *mut c_void,
        ) -> i32 = method(device, CREATE_COMMAND_LIST);
        call(
            device,
            0,
            COMMAND_LIST_TYPE_DIRECT,
            allocator,
            pipeline,
            &IID_COMMAND_LIST,
            out,
        )
    })
}

fn descriptor_heap(device: *mut c_void) -> Result<*mut c_void, u32> {
    let desc = DescriptorHeapDesc {
        kind: DESCRIPTOR_HEAP_TYPE_RTV,
        count: 1,
        flags: 0,
        node_mask: 0,
    };
    // SAFETY: the signature is `ID3D12Device::CreateDescriptorHeap`, and the pointers live across the call.
    created(8, |out| unsafe {
        let call: unsafe extern "system" fn(
            *mut c_void,
            *const DescriptorHeapDesc,
            *const Guid,
            *mut *mut c_void,
        ) -> i32 = method(device, CREATE_DESCRIPTOR_HEAP);
        call(device, &raw const desc, &IID_DESCRIPTOR_HEAP, out)
    })
}

/// A new resource in a heap of the type `heap`, in the state `state`.
fn committed_resource(
    step: u32,
    device: *mut c_void,
    heap: u32,
    desc: &ResourceDesc,
    state: u32,
) -> Result<*mut c_void, u32> {
    let heap = HeapProperties {
        kind: heap,
        cpu_page_property: 0,
        memory_pool: 0,
        creation_node_mask: 0,
        visible_node_mask: 0,
    };
    // SAFETY: the signature is `ID3D12Device::CreateCommittedResource`, the pointers live across the call, and a null
    // clear value is allowed.
    created(step, |out| unsafe {
        let call: unsafe extern "system" fn(
            *mut c_void,
            *const HeapProperties,
            u32,
            *const ResourceDesc,
            u32,
            *const c_void,
            *const Guid,
            *mut *mut c_void,
        ) -> i32 = method(device, CREATE_COMMITTED_RESOURCE);
        call(
            device,
            &raw const heap,
            0,
            desc,
            state,
            null(),
            &IID_RESOURCE,
            out,
        )
    })
}

/// The picture to draw on, and the handle of its view, which is written into `heap`.
fn render_target(device: *mut c_void, heap: *mut c_void) -> Result<(*mut c_void, u64), u32> {
    let desc = ResourceDesc {
        dimension: RESOURCE_DIMENSION_TEXTURE2D,
        alignment: 0,
        width: u64::from(SIZE),
        height: SIZE,
        depth_or_array_size: 1,
        mip_levels: 1,
        format: FORMAT_R8G8B8A8_UNORM,
        sample: SampleDesc {
            count: 1,
            quality: 0,
        },
        layout: TEXTURE_LAYOUT_UNKNOWN,
        flags: RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    };
    let target = committed_resource(9, device, HEAP_TYPE_DEFAULT, &desc, STATE_RENDER_TARGET)?;
    // SAFETY: the console's `GetCPUDescriptorHandleForHeapStart` takes only the heap and returns the handle.
    let view = unsafe {
        let call: unsafe extern "system" fn(*mut c_void) -> u64 = method(heap, GET_CPU_HEAP_START);
        call(heap)
    };
    if view == 0 {
        return Err(9);
    }
    // SAFETY: the signature is `ID3D12Device::CreateRenderTargetView`. A null description views the whole resource.
    unsafe {
        let call: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, u64) =
            method(device, CREATE_RENDER_TARGET_VIEW);
        call(device, target, null(), view);
    }
    Ok((target, view))
}

fn readback_buffer(device: *mut c_void) -> Result<*mut c_void, u32> {
    let desc = ResourceDesc {
        dimension: RESOURCE_DIMENSION_BUFFER,
        alignment: 0,
        width: READBACK_BYTES as u64,
        height: 1,
        depth_or_array_size: 1,
        mip_levels: 1,
        format: FORMAT_UNKNOWN,
        sample: SampleDesc {
            count: 1,
            quality: 0,
        },
        layout: TEXTURE_LAYOUT_ROW_MAJOR,
        flags: RESOURCE_FLAG_NONE,
    };
    committed_resource(10, device, HEAP_TYPE_READBACK, &desc, STATE_COPY_DEST)
}

fn fence(device: *mut c_void) -> Result<*mut c_void, u32> {
    // SAFETY: the signature is `ID3D12Device::CreateFence`.
    created(11, |out| unsafe {
        let call: unsafe extern "system" fn(
            *mut c_void,
            u64,
            u32,
            *const Guid,
            *mut *mut c_void,
        ) -> i32 = method(device, CREATE_FENCE);
        call(device, 0, 0, &IID_FENCE, out)
    })
}

/// Records the draw: clear `target` to blue, draw the triangle on it and copy it to `readback`.
fn record(
    list: *mut c_void,
    root_signature: *mut c_void,
    view: u64,
    target: *mut c_void,
    readback: *mut c_void,
) {
    let blue: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
    let viewport = Viewport {
        left: 0.0,
        top: 0.0,
        width: 64.0,
        height: 64.0,
        min_depth: 0.0,
        max_depth: 1.0,
    };
    let scissor = Rect {
        left: 0,
        top: 0,
        right: 64,
        bottom: 64,
    };
    let barrier = ResourceBarrier {
        kind: BARRIER_TYPE_TRANSITION,
        flags: 0,
        resource: target,
        subresource: ALL_SUBRESOURCES,
        state_before: STATE_RENDER_TARGET,
        state_after: STATE_COPY_SOURCE,
    };
    let destination = TextureCopyLocation {
        resource: readback,
        kind: COPY_PLACED_FOOTPRINT,
        footprint: PlacedFootprint {
            offset: 0,
            format: FORMAT_R8G8B8A8_UNORM,
            width: SIZE,
            height: SIZE,
            depth: 1,
            row_pitch: ROW_PITCH,
        },
    };
    let source = TextureCopyLocation {
        resource: target,
        kind: COPY_SUBRESOURCE_INDEX,
        footprint: PlacedFootprint {
            offset: 0,
            format: 0,
            width: 0,
            height: 0,
            depth: 0,
            row_pitch: 0,
        },
    };

    // SAFETY: `list` is a live, open command list. Each signature is the one of `ID3D12GraphicsCommandList` for that
    // position, each pointer is to a local that lives across the call, and each object is live.
    unsafe {
        let set_render_targets: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const u64,
            i32,
            *const u64,
        ) = method(list, SET_RENDER_TARGETS);
        set_render_targets(list, 1, &raw const view, 0, null());
        let clear: unsafe extern "system" fn(*mut c_void, u64, *const [f32; 4], u32, *const Rect) =
            method(list, CLEAR_RENDER_TARGET_VIEW);
        clear(list, view, &raw const blue, 0, null());
        let set_root_signature: unsafe extern "system" fn(*mut c_void, *mut c_void) =
            method(list, SET_GRAPHICS_ROOT_SIGNATURE);
        set_root_signature(list, root_signature);
        let set_viewports: unsafe extern "system" fn(*mut c_void, u32, *const Viewport) =
            method(list, SET_VIEWPORTS);
        set_viewports(list, 1, &raw const viewport);
        let set_scissor_rects: unsafe extern "system" fn(*mut c_void, u32, *const Rect) =
            method(list, SET_SCISSOR_RECTS);
        set_scissor_rects(list, 1, &raw const scissor);
        let set_topology: unsafe extern "system" fn(*mut c_void, u32) =
            method(list, SET_PRIMITIVE_TOPOLOGY);
        set_topology(list, TOPOLOGY_TRIANGLE_LIST);
        let draw_instanced: unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32) =
            method(list, DRAW_INSTANCED);
        draw_instanced(list, 3, 1, 0, 0);
        let resource_barrier: unsafe extern "system" fn(*mut c_void, u32, *const ResourceBarrier) =
            method(list, RESOURCE_BARRIER);
        resource_barrier(list, 1, &raw const barrier);
        let copy: unsafe extern "system" fn(
            *mut c_void,
            *const TextureCopyLocation,
            u32,
            u32,
            u32,
            *const TextureCopyLocation,
            *const c_void,
        ) = method(list, COPY_TEXTURE_REGION);
        copy(
            list,
            &raw const destination,
            0,
            0,
            0,
            &raw const source,
            null(),
        );
    }
}

/// Closes `list`, runs it on `queue` and waits for `fence`.
fn run(queue: *mut c_void, list: *mut c_void, fence: *mut c_void) -> Result<(), u32> {
    // SAFETY: the signature is `ID3D12GraphicsCommandList::Close`, and `list` is open.
    let closed = unsafe {
        let call: unsafe extern "system" fn(*mut c_void) -> i32 = method(list, CLOSE);
        call(list)
    };
    succeeded(12, closed)?;
    // SAFETY: the signatures are those of `ID3D12CommandQueue`. The array holds the one closed list.
    let signalled = unsafe {
        let execute: unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void) =
            method(queue, EXECUTE_COMMAND_LISTS);
        execute(queue, 1, &raw const list);
        let signal: unsafe extern "system" fn(*mut c_void, *mut c_void, u64) -> i32 =
            method(queue, SIGNAL);
        signal(queue, fence, 1)
    };
    succeeded(13, signalled)?;
    // Assumed, not verified against Microsoft's documentation: with a null event, the call returns only once the fence
    // has reached the value. The check of the completed value below stops the run at step 15 if the fence has not.
    // SAFETY: the signature is `ID3D12Fence::SetEventOnCompletion`, and `fence` is a live object.
    let waited = unsafe {
        let call: unsafe extern "system" fn(*mut c_void, u64, *mut c_void) -> i32 =
            method(fence, SET_EVENT_ON_COMPLETION);
        call(fence, 1, null_mut())
    };
    succeeded(14, waited)?;
    // SAFETY: the signature is `ID3D12Fence::GetCompletedValue`.
    let completed = unsafe {
        let call: unsafe extern "system" fn(*mut c_void) -> u64 =
            method(fence, GET_COMPLETED_VALUE);
        call(fence)
    };
    if completed < 1 {
        return Err(15);
    }
    Ok(())
}

/// Reads the picture in `readback`: red in the middle, inside the triangle, and blue near each corner and at (20, 20),
/// which a vertically mirrored triangle covers.
fn check(readback: *mut c_void) -> Result<(), u32> {
    let whole = Range {
        begin: 0,
        end: READBACK_BYTES,
    };
    let mut data = null_mut();
    // SAFETY: the signature is `ID3D12Resource::Map`, and the pointers live across the call.
    let mapped = unsafe {
        let call: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const Range,
            *mut *mut c_void,
        ) -> i32 = method(readback, MAP);
        call(readback, 0, &raw const whole, &raw mut data)
    };
    if mapped < 0 || data.is_null() {
        return Err(16);
    }
    let pixel = |column: usize, row: usize| {
        let at = row
            .wrapping_mul(ROW_PITCH as usize)
            .wrapping_add(column.wrapping_mul(4));
        // SAFETY: `data` holds `READBACK_BYTES` bytes, and every column and row asked for below is under 64.
        unsafe { data.cast::<u8>().add(at).cast::<[u8; 4]>().read() }
    };
    if pixel(32, 32) != [0xFF, 0, 0, 0xFF] {
        return Err(17);
    }
    for (column, row) in [(2, 2), (61, 2), (2, 61), (61, 61), (20, 20)] {
        if pixel(column, row) != [0, 0, 0xFF, 0xFF] {
            return Err(18);
        }
    }
    let written = Range { begin: 0, end: 0 };
    // SAFETY: the signature is `ID3D12Resource::Unmap`. The empty range says that nothing was written.
    unsafe {
        let call: unsafe extern "system" fn(*mut c_void, u32, *const Range) =
            method(readback, UNMAP);
        call(readback, 0, &raw const written);
    }
    Ok(())
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
