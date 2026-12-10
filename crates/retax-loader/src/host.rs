//! The host program: a small Windows executable that `retax run` writes into the run folder and starts in place of a second
//! copy of `retax.exe`. Its one TLS directory holds the program's per-thread data, so Windows gives the host slot 0 and the
//! program finds its data there. The host loads `retax_child.dll` by its full path, calls its `retax_child_main` export and
//! exits with the result. `host_exe` writes the bytes, as `tls.rs` writes the helper DLL. `program_tls` reads a program's
//! per-thread data at the address that the program's header prefers, which is where the host's copy of that data must point.

#![forbid(unsafe_code)]

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use retax_pe::parse;
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

use crate::checks::check_supported;
use crate::error::LoadError;
use crate::image::{layout, relocate};
use crate::tls::{MAX_TLS_TEMPLATE, TlsPlan, align_up, put, tls_plan};

/// The address the host asks for. Windows moves the host under ASLR anyway. The base is not x64's default `0x1_4000_0000`,
/// so a PC with ASLR off still leaves the usual program address free.
pub const HOST_IMAGE_BASE: u64 = 0x7_0000_0000;
/// The export of `retax_child.dll` that the host calls.
pub const HOST_EXPORT: &str = "retax_child_main";
/// The exit code of a host that could not load the DLL or find its export.
pub const HOST_LOAD_FAILED: u32 = 5;
/// The host's stack reserve, which is `retax.exe`'s, so the program gets the stack it had before the host.
pub const HOST_STACK_RESERVE: u64 = 0x10_0000;
/// The flags for `LoadLibraryExW`: the DLL's dependencies are searched only in its own folder and in System32.
const LOAD_FLAGS: u32 = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;

// The layout, in RVAs. `.text` holds the code and the unwind data, and `.data` the tables, the names and the template. The
// tables come first in `.data`, at fixed RVAs; the names and the template follow them.

/// The RVA of `.text`.
const TEXT_RVA: u32 = 0x1000;
/// The RVA of `.data`.
const DATA_RVA: u32 = 0x2000;
/// The TLS index slot, which follows the TLS directory.
const INDEX_RVA: u32 = 0x2028;
/// The base relocation block, for the TLS directory's three addresses.
const RELOCATION_RVA: u32 = 0x2030;
const RELOCATION_SIZE: u32 = 16;
/// The import address table and the import lookup table. Each has three names and a zero.
const IAT_RVA: u32 = 0x2040;
const ILT_RVA: u32 = 0x2060;
const IAT_SIZE: u32 = 32;
/// The import directory: the descriptor for KERNEL32.dll, and the zero descriptor that ends the table.
const IMPORT_RVA: u32 = 0x2080;
const IMPORT_SIZE: u32 = 40;
/// The first name. Each name is placed at the next 2-byte boundary, in the order of `host_exe`.
const NAMES_RVA: u32 = 0x20A8;
/// The slots that Windows writes the three imports into. The code calls through them.
const IAT_LOAD_LIBRARY: u32 = 0x2040;
const IAT_GET_PROC_ADDRESS: u32 = 0x2048;
const IAT_EXIT_PROCESS: u32 = 0x2050;
/// The TLS directory's size, as the data directory gives it.
const TLS_DIRECTORY_SIZE: u32 = 40;
/// The relocation entries for the TLS directory's start, end and index: type 10 (DIR64) at offsets 0, 8 and 0x10 of the
/// page. Without TLS, the block holds four entries of type 0, which are padding.
const TLS_RELOCATIONS: [u16; 4] = [0xA000, 0xA008, 0xA010, 0x0000];

/// The code is 73 bytes. Its `RUNTIME_FUNCTION` follows at the next 4-byte boundary, and its `UNWIND_INFO` after that.
const CODE_LEN: usize = 0x49;
const CODE_END_RVA: u32 = 0x1049;
const RUNTIME_FUNCTION_RVA: u32 = 0x104C;
const UNWIND_INFO_RVA: u32 = 0x1058;
/// Version 1, a 4-byte prolog, one code: allocate 0x28 bytes at offset 4. Then one padding code, which makes an even count.
const UNWIND_INFO: [u8; 8] = [0x01, 0x04, 0x01, 0x00, 0x04, 0x42, 0x00, 0x00];
/// `.text`'s virtual size: the code, the `RUNTIME_FUNCTION` and the `UNWIND_INFO`.
const TEXT_VIRTUAL_SIZE: u32 = 0x60;

/// The file layout: the headers at 0x0, `.text` at 0x200 and `.data` at 0x400, with 0x200-byte file alignment.
const HEADERS_LEN: usize = 0x200;
const TEXT_FILE_LEN: usize = 0x200;
const TEXT_FILE_OFFSET: u32 = 0x200;
const DATA_FILE_OFFSET: u32 = 0x400;
const FILE_ALIGNMENT: u32 = 0x200;
const SECTION_ALIGNMENT: u32 = 0x1000;
/// The alignment of the template in `.data`, which is what the TLS data needs.
const TEMPLATE_ALIGNMENT: u32 = 16;
/// The longest DLL path, in UTF-16 units, not counting the NUL.
const MAX_PATH_UNITS: usize = 32_767;

/// A program's per-thread data, as the host must hold it: the program is laid out at its preferred base and relocated for
/// that base, so the pointers in the data are the ones the program was built with. A program without per-thread data has
/// no plan. Such a program still runs through the host, which then has no TLS directory.
///
/// # Errors
///
/// Returns what `parse`, `check_supported`, `layout`, `relocate` and `tls_plan` return: `Parse` for bytes that are not a
/// PE image, `Refused` for a program the loader does not support, and `OutOfBounds` or `Refused` for per-thread data that
/// does not fit its image or is over `MAX_TLS_TEMPLATE`, and `Refused` if the memory for the image cannot be allocated.
pub fn program_tls(program: &[u8]) -> Result<Option<TlsPlan>, LoadError> {
    let pe = parse(program).map_err(LoadError::Parse)?;
    check_supported(&pe)?;
    if pe.tls.is_none() {
        return Ok(None);
    }
    let size = usize::try_from(pe.size_of_image).map_err(|_| LoadError::OutOfBounds("image"))?;
    let mut image = zeroed_image(size)?;
    layout(&pe, program, &mut image)?;
    relocate(&pe, &mut image, pe.image_base)?;
    tls_plan(&pe, &image)
}

/// `size` zero bytes for an image. The memory is reserved first, and a failure gives `Refused`, so an image too large for
/// the memory is refused and does not abort the process. The zeroing then needs no allocation.
///
/// # Errors
///
/// Returns `Refused` if the allocator cannot give `size` bytes.
fn zeroed_image(size: usize) -> Result<Vec<u8>, LoadError> {
    let mut image = Vec::new();
    image.try_reserve_exact(size).map_err(|_| {
        LoadError::Refused("the memory for the program's image could not be allocated".to_string())
    })?;
    image.resize(size, 0);
    Ok(image)
}

/// The host's bytes: a PE image that holds `tls`'s data in its own TLS directory, and that loads `dll` by its full path.
/// Without a plan, the host has no TLS directory.
///
/// # Errors
///
/// Returns `Helper` if `dll` is not an absolute path. Returns `Refused` if the path holds a NUL or is over 32,767 UTF-16
/// units, or if the plan's data is over `MAX_TLS_TEMPLATE` bytes. Returns `Helper` if the layout does not fit its file,
/// which a fixed layout rules out.
pub fn host_exe(tls: Option<&TlsPlan>, dll: &Path) -> Result<Vec<u8>, LoadError> {
    // A bare file name would make Windows search for the DLL, so the path must be absolute.
    if !dll.is_absolute() {
        return Err(LoadError::Helper(
            "the DLL path is not absolute".to_string(),
        ));
    }
    let units: Vec<u16> = dll.as_os_str().encode_wide().collect();
    // The host reads the path up to the first NUL, so a path that holds one would name another file.
    if units.contains(&0) {
        return Err(LoadError::Refused("the DLL path holds a NUL".to_string()));
    }
    if units.len() > MAX_PATH_UNITS {
        return Err(LoadError::Refused(
            "the DLL path is over 32,767 UTF-16 units".to_string(),
        ));
    }
    if let Some(plan) = tls {
        check_template(plan)?;
    }

    // The names come after the import descriptors, one after another, then the template.
    let mut placed = Placer::new();
    let load_library = placed.place(2, hint_name("LoadLibraryExW"))?;
    let get_proc_address = placed.place(2, hint_name("GetProcAddress"))?;
    let exit_process = placed.place(2, hint_name("ExitProcess"))?;
    let kernel32 = placed.place(2, nul_terminated(b"KERNEL32.dll"))?;
    let export = placed.place(2, nul_terminated(HOST_EXPORT.as_bytes()))?;
    let mut path: Vec<u8> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    path.extend([0, 0]);
    let path_rva = placed.place(2, path)?;
    let template_rva = tls
        .map(|plan| placed.place(TEMPLATE_ALIGNMENT, plan.template.clone()))
        .transpose()?;

    let used = placed.next.checked_sub(DATA_RVA).ok_or_else(layout_error)?;
    let raw = align_up(used, FILE_ALIGNMENT).ok_or_else(layout_error)?;
    let image = align_up(used, SECTION_ALIGNMENT)
        .and_then(|bytes| bytes.checked_add(DATA_RVA))
        .ok_or_else(layout_error)?;

    let mut text = vec![0u8; TEXT_FILE_LEN];
    put(&mut text, 0, &machine_code(path_rva, export)?)?;
    put(
        &mut text,
        section_offset(RUNTIME_FUNCTION_RVA, TEXT_RVA)?,
        &runtime_function(),
    )?;
    put(
        &mut text,
        section_offset(UNWIND_INFO_RVA, TEXT_RVA)?,
        &UNWIND_INFO,
    )?;

    let mut data = vec![0u8; usize::try_from(raw).map_err(|_| layout_error())?];
    write_tables(
        &mut data,
        tls.zip(template_rva),
        [load_library, get_proc_address, exit_process, kernel32],
    )?;
    for (rva, bytes) in &placed.items {
        put(&mut data, section_offset(*rva, DATA_RVA)?, bytes)?;
    }

    let mut file = vec![0u8; HEADERS_LEN];
    write_headers(&mut file, used, raw, image, tls.is_some())?;
    file.extend(text);
    file.extend(data);
    Ok(file)
}

/// Refuses a plan whose data is over `MAX_TLS_TEMPLATE` bytes, as `tls_plan` does. A plan can be made by hand, so the
/// limit is checked here too.
fn check_template(plan: &TlsPlan) -> Result<(), LoadError> {
    if u32::try_from(plan.template.len()).is_ok_and(|len| len <= MAX_TLS_TEMPLATE) {
        Ok(())
    } else {
        Err(LoadError::Refused(format!(
            "per-thread data of {} bytes is over the limit",
            plan.template.len()
        )))
    }
}

/// The layout is fixed, so a value that does not fit can only come from a mistake in this file.
fn layout_error() -> LoadError {
    LoadError::Helper("the host program's layout does not fit its file".to_string())
}

/// The offset in a section's file bytes of `rva`, where the section is at `section_rva`.
fn section_offset(rva: u32, section_rva: u32) -> Result<usize, LoadError> {
    let distance = rva.checked_sub(section_rva).ok_or_else(layout_error)?;
    usize::try_from(distance).map_err(|_| layout_error())
}

/// The data that the names and the template occupy, placed in order from `NAMES_RVA`.
struct Placer {
    /// The RVA after the last item.
    next: u32,
    /// Each item with its RVA.
    items: Vec<(u32, Vec<u8>)>,
}

impl Placer {
    fn new() -> Self {
        Self {
            next: NAMES_RVA,
            items: Vec::new(),
        }
    }

    /// Places `bytes` at the first RVA after the last item that is a multiple of `align`, and gives that RVA.
    fn place(&mut self, align: u32, bytes: Vec<u8>) -> Result<u32, LoadError> {
        let rva = align_up(self.next, align).ok_or_else(layout_error)?;
        let len = u32::try_from(bytes.len()).map_err(|_| layout_error())?;
        self.next = rva.checked_add(len).ok_or_else(layout_error)?;
        self.items.push((rva, bytes));
        Ok(rva)
    }
}

/// A NUL-terminated copy of `bytes`.
fn nul_terminated(bytes: &[u8]) -> Vec<u8> {
    let mut copy = bytes.to_vec();
    copy.push(0);
    copy
}

/// An import's hint and name: a zero hint, then the NUL-terminated name.
fn hint_name(name: &str) -> Vec<u8> {
    let mut bytes = vec![0u8; 2];
    bytes.extend(nul_terminated(name.as_bytes()));
    bytes
}

/// Writes the fixed tables of `.data`: the TLS directory and its index slot, the base relocation block, the import address
/// table and the import lookup table, and the import descriptor. Without `tls`, the directory is zero and the block holds
/// only padding. `tls` is the plan and the RVA of its template. `imports` are the RVAs of the three names, then of
/// `KERNEL32.dll`.
fn write_tables(
    data: &mut [u8],
    tls: Option<(&TlsPlan, u32)>,
    imports: [u32; 4],
) -> Result<(), LoadError> {
    let [load_library, get_proc_address, exit_process, kernel32] = imports;
    let mut entries = [0u16; 4];
    if let Some((plan, template_rva)) = tls {
        let start = HOST_IMAGE_BASE
            .checked_add(u64::from(template_rva))
            .ok_or_else(layout_error)?;
        let len = u64::try_from(plan.template.len()).map_err(|_| layout_error())?;
        let end = start.checked_add(len).ok_or_else(layout_error)?;
        let index = HOST_IMAGE_BASE
            .checked_add(u64::from(INDEX_RVA))
            .ok_or_else(layout_error)?;
        let mut directory = Vec::with_capacity(40);
        directory.extend(start.to_le_bytes());
        directory.extend(end.to_le_bytes());
        directory.extend(index.to_le_bytes());
        directory.extend(0u64.to_le_bytes()); // AddressOfCallBacks: none
        directory.extend(0u32.to_le_bytes()); // SizeOfZeroFill: the template holds all of the data
        directory.extend(plan.characteristics.to_le_bytes());
        put(data, section_offset(DATA_RVA, DATA_RVA)?, &directory)?;
        entries = TLS_RELOCATIONS;
    }
    // The index slot. Windows writes the host's own slot number into it when it loads the host.
    put(
        data,
        section_offset(INDEX_RVA, DATA_RVA)?,
        &u32::MAX.to_le_bytes(),
    )?;

    let mut block = Vec::with_capacity(16);
    block.extend(DATA_RVA.to_le_bytes());
    block.extend(RELOCATION_SIZE.to_le_bytes());
    block.extend(entries.iter().flat_map(|entry| entry.to_le_bytes()));
    put(data, section_offset(RELOCATION_RVA, DATA_RVA)?, &block)?;

    // The import address table and the import lookup table start with the same name RVAs. The zero after them ends each.
    let thunks: Vec<u8> = [load_library, get_proc_address, exit_process, 0]
        .iter()
        .flat_map(|&rva| u64::from(rva).to_le_bytes())
        .collect();
    put(data, section_offset(IAT_RVA, DATA_RVA)?, &thunks)?;
    put(data, section_offset(ILT_RVA, DATA_RVA)?, &thunks)?;

    // The import descriptor: the lookup table, two zeros, the DLL's name, and the address table.
    let descriptor: Vec<u8> = [ILT_RVA, 0, 0, kernel32, IAT_RVA]
        .iter()
        .flat_map(|rva| rva.to_le_bytes())
        .collect();
    put(data, section_offset(IMPORT_RVA, DATA_RVA)?, &descriptor)
}

/// The DOS header, the PE and optional headers, and the two section headers, as the layout gives them. `used` is `.data`'s
/// virtual size, `raw` its raw size, and `image` `SizeOfImage`. `tls` says whether the host has a TLS directory.
fn write_headers(
    file: &mut [u8],
    used: u32,
    raw: u32,
    image: u32,
    tls: bool,
) -> Result<(), LoadError> {
    put(file, 0x00, b"MZ")?;
    put(file, 0x3C, &0x40u32.to_le_bytes())?; // e_lfanew: the PE signature is at 0x40
    put(file, 0x40, b"PE\0\0")?;
    put(file, 0x44, &0x8664u16.to_le_bytes())?; // Machine: x64
    put(file, 0x46, &2u16.to_le_bytes())?; // NumberOfSections
    put(file, 0x54, &0x00F0u16.to_le_bytes())?; // SizeOfOptionalHeader: PE32+ with 16 directories
    put(file, 0x56, &0x0022u16.to_le_bytes())?; // Characteristics: executable image, large address aware
    // The optional header starts at 0x58.
    put(file, 0x58, &0x020Bu16.to_le_bytes())?; // Magic: PE32+
    put(file, 0x5A, &[14])?; // MajorLinkerVersion
    put(file, 0x5C, &FILE_ALIGNMENT.to_le_bytes())?; // SizeOfCode: `.text`'s raw size
    put(file, 0x60, &raw.to_le_bytes())?; // SizeOfInitializedData: `.data`'s raw size
    put(file, 0x68, &TEXT_RVA.to_le_bytes())?; // AddressOfEntryPoint
    put(file, 0x6C, &TEXT_RVA.to_le_bytes())?; // BaseOfCode
    put(file, 0x70, &HOST_IMAGE_BASE.to_le_bytes())?; // ImageBase
    put(file, 0x78, &SECTION_ALIGNMENT.to_le_bytes())?; // SectionAlignment
    put(file, 0x7C, &FILE_ALIGNMENT.to_le_bytes())?; // FileAlignment
    put(file, 0x80, &6u16.to_le_bytes())?; // MajorOperatingSystemVersion
    put(file, 0x88, &6u16.to_le_bytes())?; // MajorSubsystemVersion
    put(file, 0x90, &image.to_le_bytes())?; // SizeOfImage
    put(file, 0x94, &FILE_ALIGNMENT.to_le_bytes())?; // SizeOfHeaders
    put(file, 0x9C, &3u16.to_le_bytes())?; // Subsystem: console, as retax.exe is
    // DllCharacteristics: HIGH_ENTROPY_VA, DYNAMIC_BASE and NX_COMPAT.
    put(file, 0x9E, &0x0160u16.to_le_bytes())?;
    put(file, 0xA0, &HOST_STACK_RESERVE.to_le_bytes())?; // SizeOfStackReserve
    put(file, 0xA8, &0x1000u64.to_le_bytes())?; // SizeOfStackCommit
    put(file, 0xB0, &0x10_0000u64.to_le_bytes())?; // SizeOfHeapReserve
    put(file, 0xB8, &0x1000u64.to_le_bytes())?; // SizeOfHeapCommit
    put(file, 0xC4, &16u32.to_le_bytes())?; // NumberOfRvaAndSizes
    // Data directory 1 (import) at 0xD0, 3 (exception) at 0xE0, 5 (base relocation) at 0xF0, 9 (TLS) at 0x110 and
    // 12 (import address table) at 0x128.
    put(file, 0xD0, &IMPORT_RVA.to_le_bytes())?;
    put(file, 0xD4, &IMPORT_SIZE.to_le_bytes())?;
    put(file, 0xE0, &RUNTIME_FUNCTION_RVA.to_le_bytes())?;
    put(file, 0xE4, &12u32.to_le_bytes())?;
    put(file, 0xF0, &RELOCATION_RVA.to_le_bytes())?;
    put(file, 0xF4, &RELOCATION_SIZE.to_le_bytes())?;
    if tls {
        put(file, 0x110, &DATA_RVA.to_le_bytes())?;
        put(file, 0x114, &TLS_DIRECTORY_SIZE.to_le_bytes())?;
    }
    put(file, 0x128, &IAT_RVA.to_le_bytes())?;
    put(file, 0x12C, &IAT_SIZE.to_le_bytes())?;
    // The `.text` section header at 0x148, then `.data` at 0x170.
    put(file, 0x148, b".text\0\0\0")?;
    put(file, 0x150, &TEXT_VIRTUAL_SIZE.to_le_bytes())?; // VirtualSize
    put(file, 0x154, &TEXT_RVA.to_le_bytes())?; // VirtualAddress
    put(file, 0x158, &FILE_ALIGNMENT.to_le_bytes())?; // SizeOfRawData
    put(file, 0x15C, &TEXT_FILE_OFFSET.to_le_bytes())?; // PointerToRawData
    // Characteristics: code, executable and readable.
    put(file, 0x16C, &0x6000_0020u32.to_le_bytes())?;
    put(file, 0x170, b".data\0\0\0")?;
    put(file, 0x178, &used.to_le_bytes())?; // VirtualSize
    put(file, 0x17C, &DATA_RVA.to_le_bytes())?; // VirtualAddress
    put(file, 0x180, &raw.to_le_bytes())?; // SizeOfRawData
    put(file, 0x184, &DATA_FILE_OFFSET.to_le_bytes())?; // PointerToRawData
    // Characteristics: initialized data, readable and writable.
    put(file, 0x194, &0xC000_0040u32.to_le_bytes())?;
    Ok(())
}

/// The host's code, 73 bytes. It loads the DLL by its full path with `LOAD_FLAGS`, finds the export, calls it and exits with
/// its result. If the DLL or the export is missing, it exits with `HOST_LOAD_FAILED`.
fn machine_code(path: u32, export: u32) -> Result<Vec<u8>, LoadError> {
    let mut code = Vec::with_capacity(CODE_LEN);
    code.extend([0x48, 0x83, 0xEC, 0x28]); // sub rsp, 0x28: the shadow space, and 16-byte alignment for the calls
    rip_relative(&mut code, &[0x48, 0x8D, 0x0D], path)?; // lea rcx, [path]
    code.extend([0x33, 0xD2]); // xor edx, edx
    code.extend([0x41, 0xB8]); // mov r8d, LOAD_FLAGS
    code.extend(LOAD_FLAGS.to_le_bytes());
    rip_relative(&mut code, &[0xFF, 0x15], IAT_LOAD_LIBRARY)?; // call [LoadLibraryExW]
    code.extend([0x48, 0x85, 0xC0]); // test rax, rax
    let no_module = code.len();
    code.extend([0x74, 0]); // jz fail, patched below
    code.extend([0x48, 0x89, 0xC1]); // mov rcx, rax
    rip_relative(&mut code, &[0x48, 0x8D, 0x15], export)?; // lea rdx, [export]
    rip_relative(&mut code, &[0xFF, 0x15], IAT_GET_PROC_ADDRESS)?; // call [GetProcAddress]
    code.extend([0x48, 0x85, 0xC0]); // test rax, rax
    let no_export = code.len();
    code.extend([0x74, 0]); // jz fail, patched below
    code.extend([0xFF, 0xD0]); // call rax
    code.extend([0x89, 0xC1]); // mov ecx, eax
    rip_relative(&mut code, &[0xFF, 0x15], IAT_EXIT_PROCESS)?; // call [ExitProcess]
    let fail = code.len();
    code.push(0xB9); // mov ecx, HOST_LOAD_FAILED
    code.extend(HOST_LOAD_FAILED.to_le_bytes());
    rip_relative(&mut code, &[0xFF, 0x15], IAT_EXIT_PROCESS)?; // call [ExitProcess]
    code.push(0xCC); // int3
    if code.len() != CODE_LEN {
        return Err(layout_error());
    }
    patch_short_jump(&mut code, no_module, fail)?;
    patch_short_jump(&mut code, no_export, fail)?;
    Ok(code)
}

/// Appends `opcode` and a 32-bit displacement that makes the instruction reach `target`. The displacement counts from the end
/// of the instruction, which is the end of the displacement.
fn rip_relative(code: &mut Vec<u8>, opcode: &[u8], target: u32) -> Result<(), LoadError> {
    code.extend_from_slice(opcode);
    let end = code.len().checked_add(4).ok_or_else(layout_error)?;
    let next = TEXT_RVA
        .checked_add(u32::try_from(end).map_err(|_| layout_error())?)
        .ok_or_else(layout_error)?;
    let disp = i64::from(target)
        .checked_sub(i64::from(next))
        .and_then(|distance| i32::try_from(distance).ok())
        .ok_or_else(layout_error)?;
    code.extend(disp.to_le_bytes());
    Ok(())
}

/// Sets the 8-bit displacement of the short jump at `at` so that it reaches `target`. The displacement counts from the end
/// of the two-byte jump.
fn patch_short_jump(code: &mut [u8], at: usize, target: usize) -> Result<(), LoadError> {
    let end = at.checked_add(2).ok_or_else(layout_error)?;
    let disp = target
        .checked_sub(end)
        .and_then(|distance| u8::try_from(distance).ok())
        .ok_or_else(layout_error)?;
    let slot = at
        .checked_add(1)
        .and_then(|index| code.get_mut(index))
        .ok_or_else(layout_error)?;
    *slot = disp;
    Ok(())
}

/// The `RUNTIME_FUNCTION` of the code: its begin and end RVAs, and the RVA of its unwind info.
fn runtime_function() -> Vec<u8> {
    [TEXT_RVA, CODE_END_RVA, UNWIND_INFO_RVA]
        .iter()
        .flat_map(|rva| rva.to_le_bytes())
        .collect()
}

#[cfg(test)]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "the tests compute expected addresses and sizes from constants, and an overflow there is a test bug"
)]
mod tests {
    use std::path::{Path, PathBuf};

    use retax_pe::{
        DataDirectory, ImportEntry, ImportLibrary, Relocation, RelocationBlock, RuntimeFunction,
        Section, Tls, parse,
    };

    use super::{
        HOST_EXPORT, HOST_IMAGE_BASE, HOST_STACK_RESERVE, LOAD_FLAGS, host_exe, zeroed_image,
    };
    use crate::error::LoadError;
    use crate::tls::{MAX_TLS_TEMPLATE, TlsPlan};

    /// The `.text` section's RVA, and its file offset.
    const TEXT_RVA: u32 = 0x1000;
    const TEXT_FILE: usize = 0x200;
    /// The `.data` section's RVA, and its file offset.
    const DATA_RVA: u32 = 0x2000;
    const DATA_FILE: usize = 0x400;
    /// The end of the code, which is the end of the `RUNTIME_FUNCTION`'s range.
    const CODE_END: u32 = 0x1049;
    /// The DLL path that the tests write: absolute, with a non-ASCII folder name.
    const DLL_PATH: &str = r"C:\retax\dll-ü\retax_child.dll";

    fn dll_path() -> PathBuf {
        PathBuf::from(DLL_PATH)
    }

    /// A plan with `template` as its data, and the characteristics that the directory must carry unchanged.
    fn plan_of(template: Vec<u8>) -> TlsPlan {
        TlsPlan {
            template,
            index_rva: 0x1C8,
            callback_rvas: Vec::new(),
            characteristics: 0x0030_0000,
        }
    }

    /// The UTF-16 path that the host must hold, with its NUL.
    fn path_bytes(path: &str) -> Vec<u8> {
        path.encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    /// The `len` bytes of `bytes` at `at`.
    fn bytes_at(bytes: &[u8], at: usize, len: usize) -> &[u8] {
        bytes.get(at..at + len).expect("the bytes are in the file")
    }

    fn u64_at(bytes: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(bytes_at(bytes, at, 8).try_into().expect("8 bytes"))
    }

    /// The file offset of `rva`, in the two sections: `.text` at 0x200 and `.data` at 0x400.
    fn file_offset(rva: u32) -> usize {
        if rva >= DATA_RVA {
            DATA_FILE + usize::try_from(rva - DATA_RVA).expect("the offset fits")
        } else {
            TEXT_FILE + usize::try_from(rva - TEXT_RVA).expect("the offset fits")
        }
    }

    /// The RVA that the 32-bit displacement at `disp_at` in `text` reaches. The displacement counts from the end of its
    /// instruction, which is the end of the displacement itself.
    fn reached(text: &[u8], disp_at: usize) -> u32 {
        let disp = i32::from_le_bytes(bytes_at(text, disp_at, 4).try_into().expect("4 bytes"));
        let next = i64::from(TEXT_RVA) + i64::try_from(disp_at + 4).expect("the offset fits");
        u32::try_from(next + i64::from(disp)).expect("the target is an RVA")
    }

    /// The name of the hint and name entry at `rva`, which starts with a zero hint.
    fn name_at(bytes: &[u8], rva: u32) -> String {
        let at = file_offset(rva);
        let hint = bytes_at(bytes, at, 2);
        assert_eq!(hint, &[0, 0], "the hint is zero");
        let rest = &bytes[at + 2..];
        let end = rest.iter().position(|&byte| byte == 0).expect("a NUL");
        String::from_utf8(rest[..end].to_vec()).expect("a name")
    }

    #[test]
    fn a_host_with_per_thread_data_has_the_header_values_that_the_plan_gives() {
        let bytes =
            host_exe(Some(&plan_of(vec![0x11; 40])), &dll_path()).expect("the host is written");
        let pe = parse(&bytes).expect("the host parses");

        assert_eq!(pe.machine, 0x8664);
        assert_eq!(pe.characteristics, 0x0022);
        assert_eq!(pe.image_base, HOST_IMAGE_BASE);
        assert_eq!(pe.entry_point_rva, 0x1000);
        assert_eq!(pe.section_alignment, 0x1000);
        assert_eq!(pe.file_alignment, 0x200);
        assert_eq!(pe.size_of_image, 0x3000);
        assert_eq!(pe.size_of_headers, 0x200);
        assert_eq!(pe.subsystem, 3, "a console program, as retax.exe is");
        assert_eq!(pe.dll_characteristics, 0x0160);
        assert_eq!(u64_at(&bytes, 0xA0), HOST_STACK_RESERVE);
        assert_eq!(u64_at(&bytes, 0xA8), 0x1000, "the stack commit");
        assert_eq!(
            pe.sections,
            vec![
                Section {
                    name: ".text".to_string(),
                    virtual_address: 0x1000,
                    virtual_size: 0x60,
                    raw_offset: 0x200,
                    raw_size: 0x200,
                    characteristics: 0x6000_0020,
                },
                Section {
                    name: ".data".to_string(),
                    virtual_address: 0x2000,
                    virtual_size: pe.sections[1].virtual_size,
                    raw_offset: 0x400,
                    raw_size: 0x200,
                    characteristics: 0xC000_0040,
                },
            ]
        );
    }

    #[test]
    fn the_data_directories_point_at_the_tables_the_plan_places() {
        let bytes =
            host_exe(Some(&plan_of(vec![0x11; 40])), &dll_path()).expect("the host is written");
        let pe = parse(&bytes).expect("the host parses");
        let directory = |index: usize| pe.data_directories[index];

        assert_eq!(
            directory(1),
            DataDirectory {
                rva: 0x2080,
                size: 40
            },
            "the import descriptors"
        );
        assert_eq!(
            directory(3),
            DataDirectory {
                rva: 0x104C,
                size: 12
            },
            "the exception table"
        );
        assert_eq!(
            directory(5),
            DataDirectory {
                rva: 0x2030,
                size: 16
            },
            "the relocation block"
        );
        assert_eq!(
            directory(9),
            DataDirectory {
                rva: 0x2000,
                size: 40
            },
            "the TLS directory"
        );
        assert_eq!(
            directory(12),
            DataDirectory {
                rva: 0x2040,
                size: 32
            },
            "the import address table"
        );
    }

    #[test]
    fn the_only_import_is_kernel32_by_three_names_and_its_slots_hold_those_names() {
        let bytes =
            host_exe(Some(&plan_of(vec![0x11; 40])), &dll_path()).expect("the host is written");
        let pe = parse(&bytes).expect("the host parses");

        assert_eq!(
            pe.imports,
            vec![ImportLibrary {
                name: "KERNEL32.dll".to_string(),
                address_table_rva: 0x2040,
                entries: vec![
                    ImportEntry::Name {
                        hint: 0,
                        name: "LoadLibraryExW".to_string(),
                    },
                    ImportEntry::Name {
                        hint: 0,
                        name: "GetProcAddress".to_string(),
                    },
                    ImportEntry::Name {
                        hint: 0,
                        name: "ExitProcess".to_string(),
                    },
                ],
            }]
        );
        assert!(pe.delay_imports.is_empty(), "the host has no delay imports");
        // The import address table and the lookup table hold the same three names, then a zero.
        for table in [0x2040, 0x2060] {
            let slots: Vec<u64> = (0..3)
                .map(|i| u64_at(&bytes, file_offset(table) + 8 * i))
                .collect();
            let names: Vec<String> = slots
                .iter()
                .map(|&rva| name_at(&bytes, u32::try_from(rva).expect("an RVA")))
                .collect();
            assert_eq!(names, ["LoadLibraryExW", "GetProcAddress", "ExitProcess"]);
            assert_eq!(u64_at(&bytes, file_offset(table) + 24), 0);
        }
    }

    #[test]
    fn the_tls_directory_points_at_the_template_the_index_and_no_callbacks() {
        let template = vec![0x11; 40];
        let bytes =
            host_exe(Some(&plan_of(template.clone())), &dll_path()).expect("the host is written");
        let pe = parse(&bytes).expect("the host parses");

        let start = pe
            .tls
            .as_ref()
            .expect("the host has a TLS directory")
            .raw_data_start_va;
        let template_rva =
            u32::try_from(start - HOST_IMAGE_BASE).expect("the template is at an RVA");
        assert_eq!(template_rva % 16, 0, "the template is 16-byte aligned");
        assert_eq!(
            pe.tls,
            Some(Tls {
                raw_data_start_va: HOST_IMAGE_BASE + u64::from(template_rva),
                raw_data_end_va: HOST_IMAGE_BASE + u64::from(template_rva) + 40,
                address_of_index_va: HOST_IMAGE_BASE + 0x2028,
                callbacks_va: 0,
                size_of_zero_fill: 0,
                characteristics: 0x0030_0000,
                callbacks: Vec::new(),
            })
        );
        assert_eq!(
            bytes_at(&bytes, file_offset(template_rva), 40),
            template.as_slice(),
            "the template bytes are at the directory's start"
        );
        assert_eq!(
            bytes_at(&bytes, file_offset(0x2028), 4),
            &[0xFF; 4],
            "the index slot starts as the sentinel"
        );
    }

    #[test]
    fn the_template_is_the_first_sixteen_byte_boundary_after_the_path() {
        let template = vec![0x5A; 24];
        let bytes =
            host_exe(Some(&plan_of(template.clone())), &dll_path()).expect("the host is written");
        let pe = parse(&bytes).expect("the host parses");
        let start = pe
            .tls
            .expect("the host has a TLS directory")
            .raw_data_start_va;
        let template_rva = u32::try_from(start - HOST_IMAGE_BASE).expect("an RVA");

        // The path is the last name in `.data`, after the three hint and name entries, the two strings and the path.
        // Its end is the RVA of the path plus its length. The path is found in the file by its UTF-16 bytes.
        let wanted = path_bytes(DLL_PATH);
        let file = &bytes[DATA_FILE..];
        let found = file
            .windows(wanted.len())
            .position(|window| window == wanted.as_slice())
            .expect("the path is in .data");
        let path_end = DATA_RVA
            + u32::try_from(found).expect("an offset")
            + u32::try_from(wanted.len()).expect("a length");
        assert!(
            template_rva >= path_end,
            "the template comes after the path"
        );
        assert!(
            template_rva < path_end + 16,
            "the template is the first 16-byte boundary after the path"
        );
        assert_eq!(template_rva % 16, 0);
        assert_eq!(
            bytes_at(&bytes, file_offset(template_rva), 24),
            template.as_slice()
        );
    }

    #[test]
    fn without_per_thread_data_directory_nine_is_zero_and_the_relocation_block_is_padding() {
        let bytes = host_exe(None, &dll_path()).expect("the host is written");
        let pe = parse(&bytes).expect("the host parses");

        assert!(pe.tls.is_none(), "the host has no TLS directory");
        assert_eq!(pe.data_directories[9], DataDirectory { rva: 0, size: 0 });
        assert_eq!(
            pe.data_directories[5],
            DataDirectory {
                rva: 0x2030,
                size: 16
            }
        );
        assert!(
            pe.relocations.is_empty(),
            "padding is not a fixup, so the parser keeps none"
        );
        assert_eq!(
            bytes_at(&bytes, file_offset(0x2030), 16),
            &[0x00, 0x20, 0, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            "the block is for page 0x2000, 16 bytes long, with four zero entries"
        );
        assert_eq!(
            pe.imports[0].name, "KERNEL32.dll",
            "the import is still there without TLS"
        );
    }

    #[test]
    fn the_relocation_block_fixes_the_start_end_and_index_addresses_of_the_tls_directory() {
        let bytes =
            host_exe(Some(&plan_of(vec![0x11; 40])), &dll_path()).expect("the host is written");
        let pe = parse(&bytes).expect("the host parses");

        assert_eq!(
            pe.relocations,
            vec![RelocationBlock {
                page_rva: 0x2000,
                entries: vec![
                    Relocation {
                        kind: 10,
                        offset: 0,
                    },
                    Relocation {
                        kind: 10,
                        offset: 8,
                    },
                    Relocation {
                        kind: 10,
                        offset: 0x10,
                    },
                ],
            }]
        );
        assert_eq!(
            bytes_at(&bytes, file_offset(0x2030), 16),
            &[
                0x00, 0x20, 0, 0, 0x10, 0, 0, 0, 0x00, 0xA0, 0x08, 0xA0, 0x10, 0xA0, 0, 0
            ],
        );
    }

    #[test]
    fn the_code_is_73_bytes_that_call_the_three_imports_and_reach_the_path_and_the_export() {
        let bytes =
            host_exe(Some(&plan_of(vec![0x11; 40])), &dll_path()).expect("the host is written");
        let text = bytes_at(&bytes, TEXT_FILE, 0x200);
        let code = &text[..0x49];

        assert_eq!(
            &code[0x00..0x04],
            &[0x48, 0x83, 0xEC, 0x28],
            "sub rsp, 0x28"
        );
        assert_eq!(&code[0x04..0x07], &[0x48, 0x8D, 0x0D], "lea rcx, [path]");
        assert_eq!(&code[0x0B..0x0D], &[0x33, 0xD2], "xor edx, edx");
        assert_eq!(
            &code[0x0D..0x13],
            &[0x41, 0xB8, 0x00, 0x09, 0x00, 0x00],
            "mov r8d, 0x900"
        );
        assert_eq!(&code[0x13..0x15], &[0xFF, 0x15], "call [LoadLibraryExW]");
        assert_eq!(&code[0x19..0x1C], &[0x48, 0x85, 0xC0], "test rax, rax");
        assert_eq!(&code[0x1C..0x1E], &[0x74, 0x1F], "jz fail, to 0x3D");
        assert_eq!(&code[0x1E..0x21], &[0x48, 0x89, 0xC1], "mov rcx, rax");
        assert_eq!(&code[0x21..0x24], &[0x48, 0x8D, 0x15], "lea rdx, [export]");
        assert_eq!(&code[0x28..0x2A], &[0xFF, 0x15], "call [GetProcAddress]");
        assert_eq!(&code[0x2E..0x31], &[0x48, 0x85, 0xC0], "test rax, rax");
        assert_eq!(&code[0x31..0x33], &[0x74, 0x0A], "jz fail, to 0x3D");
        assert_eq!(&code[0x33..0x35], &[0xFF, 0xD0], "call rax");
        assert_eq!(&code[0x35..0x37], &[0x89, 0xC1], "mov ecx, eax");
        assert_eq!(&code[0x37..0x39], &[0xFF, 0x15], "call [ExitProcess]");
        assert_eq!(
            &code[0x3D..0x42],
            &[0xB9, 0x05, 0x00, 0x00, 0x00],
            "fail: mov ecx, 5"
        );
        assert_eq!(&code[0x42..0x44], &[0xFF, 0x15], "call [ExitProcess]");
        assert_eq!(code[0x48], 0xCC, "int3");
        assert_eq!(
            &text[0x49..0x4C],
            &[0, 0, 0],
            "the code is 73 bytes, and only padding follows it before the RUNTIME_FUNCTION"
        );

        // The displacements reach the path, the export name, and the three slots of the import address table.
        let path_rva = reached(text, 0x07);
        assert_eq!(
            bytes_at(&bytes, file_offset(path_rva), path_bytes(DLL_PATH).len()),
            path_bytes(DLL_PATH).as_slice(),
            "lea rcx reaches the path in UTF-16 with its NUL"
        );
        assert_eq!(
            reached(text, 0x15),
            0x2040,
            "call LoadLibraryExW through slot 0"
        );
        let export_rva = reached(text, 0x24);
        let mut export = HOST_EXPORT.as_bytes().to_vec();
        export.push(0);
        assert_eq!(
            bytes_at(&bytes, file_offset(export_rva), export.len()),
            export.as_slice(),
            "lea rdx reaches the export name with its NUL"
        );
        assert_eq!(
            reached(text, 0x2A),
            0x2048,
            "call GetProcAddress through slot 1"
        );
        assert_eq!(
            reached(text, 0x39),
            0x2050,
            "call ExitProcess through slot 2"
        );
        assert_eq!(
            reached(text, 0x44),
            0x2050,
            "the failure path calls ExitProcess through slot 2"
        );
    }

    #[test]
    fn the_load_flags_are_the_dll_directory_and_system32_flags() {
        assert_eq!(LOAD_FLAGS, 0x900);
    }

    #[test]
    fn the_exception_table_and_the_unwind_info_describe_the_one_function() {
        let bytes =
            host_exe(Some(&plan_of(vec![0x11; 40])), &dll_path()).expect("the host is written");
        let pe = parse(&bytes).expect("the host parses");

        assert_eq!(
            pe.exceptions,
            vec![RuntimeFunction {
                begin_rva: 0x1000,
                end_rva: CODE_END,
                unwind_info_rva: 0x1058,
            }]
        );
        assert_eq!(
            bytes_at(&bytes, file_offset(0x104C), 12),
            &[0x00, 0x10, 0, 0, 0x49, 0x10, 0, 0, 0x58, 0x10, 0, 0],
            "the RUNTIME_FUNCTION: begin, end and unwind info"
        );
        assert_eq!(
            bytes_at(&bytes, file_offset(0x1058), 8),
            &[0x01, 0x04, 0x01, 0x00, 0x04, 0x42, 0x00, 0x00],
            "version 1, a 4-byte prolog, one code: allocate 0x28 at offset 4, then padding"
        );
    }

    #[test]
    fn an_image_that_the_memory_cannot_hold_is_refused_with_its_own_message() {
        // A size that no allocation can have is the impossible case: it must give an error, not a panic or an abort.
        assert_eq!(
            zeroed_image(usize::MAX).err(),
            Some(LoadError::Refused(
                "the memory for the program's image could not be allocated".to_string()
            ))
        );
    }

    #[test]
    fn a_relative_path_is_refused() {
        let error =
            host_exe(None, Path::new("retax_child.dll")).expect_err("a relative path is refused");
        assert_eq!(
            error,
            LoadError::Helper("the DLL path is not absolute".to_string())
        );
    }

    #[test]
    fn a_path_with_a_nul_is_refused() {
        // Windows would read the path only up to the NUL, and load another file.
        let error = host_exe(None, Path::new("C:\\retax\\retax_child.dll\0.txt"))
            .expect_err("a path with a NUL is refused");
        assert_eq!(
            error,
            LoadError::Refused("the DLL path holds a NUL".to_string())
        );
    }

    #[test]
    fn a_template_over_the_limit_is_refused() {
        let over = usize::try_from(MAX_TLS_TEMPLATE).expect("the limit fits") + 1;
        let error = host_exe(Some(&plan_of(vec![0; over])), &dll_path())
            .expect_err("a template over the limit is refused");
        assert_eq!(
            error,
            LoadError::Refused(format!("per-thread data of {over} bytes is over the limit"))
        );
    }

    #[test]
    fn a_path_of_32767_utf16_units_is_accepted_and_one_more_is_refused() {
        let longest = format!(r"C:\{}", "a".repeat(32_767 - 3));
        assert_eq!(longest.encode_utf16().count(), 32_767);
        assert!(
            host_exe(None, Path::new(&longest)).is_ok(),
            "32,767 units is the longest path"
        );

        let too_long = format!(r"C:\{}", "a".repeat(32_768 - 3));
        let error = host_exe(None, Path::new(&too_long)).expect_err("32,768 units is refused");
        assert_eq!(
            error,
            LoadError::Refused("the DLL path is over 32,767 UTF-16 units".to_string())
        );
    }

    #[test]
    fn a_path_is_written_as_utf16_with_its_non_ascii_letters_intact() {
        let bytes = host_exe(None, &dll_path()).expect("the host is written");
        let text = bytes_at(&bytes, TEXT_FILE, 0x200);
        let path_rva = reached(text, 0x07);
        assert_eq!(
            name_at_utf16(&bytes, path_rva),
            DLL_PATH,
            "the path reads back with its ü"
        );
    }

    /// The NUL-terminated UTF-16 string at `rva`.
    fn name_at_utf16(bytes: &[u8], rva: u32) -> String {
        let at = file_offset(rva);
        let units: Vec<u16> = bytes[at..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|&unit| unit != 0)
            .collect();
        String::from_utf16(&units).expect("valid UTF-16")
    }
}
