//! Per-thread data. `helper_dll` writes the helper DLL's bytes: a generated PE image whose TLS directory
//! gives the program one per-thread block, and `threads` loads them. `tls_plan` reads a program's own TLS
//! directory into the template, index slot and thread routines that the loader needs.

#![forbid(unsafe_code)]

use retax_pe::PeFile;

use crate::error::LoadError;

/// The base address the helper DLL asks for. Windows relocates the DLL, so this only has to be a valid,
/// 64 KiB aligned address.
pub const HELPER_IMAGE_BASE: u64 = 0x1_8000_0000;
/// The RVA of the TLS index slot. Windows writes the DLL's own slot number there when it loads the helper DLL;
/// retax reads it and writes the program's index separately.
pub const HELPER_INDEX_RVA: u32 = 0x1028;
/// The largest per-thread template the loader accepts, in bytes.
pub const MAX_TLS_TEMPLATE: u32 = 1 << 20;

/// The RVA of the one section. It starts with the TLS directory.
const SECTION_RVA: u32 = 0x1000;
/// The RVA of the template. The TLS directory, the index slot and the relocation block come before it.
const TEMPLATE_RVA: u32 = 0x1040;
/// The bytes of the section that come before the template.
const TEMPLATE_OFFSET: u32 = TEMPLATE_RVA - SECTION_RVA;
/// The size of the empty import directory: one zero import descriptor, which ends the table.
const IMPORT_SIZE: u32 = 20;
const PAGE: u32 = 0x1000;
const FILE_ALIGNMENT: u32 = 0x200;

/// The helper DLL's bytes. Its one section holds the TLS directory, the index slot, a relocation block
/// for the directory's three address fields, `template`, and an empty import directory after the
/// template. It was observed that Windows assigned no TLS slot until the import directory was added.
/// `characteristics` goes into the directory unchanged. The template must already hold its zero-fill bytes,
/// and the directory's `SizeOfZeroFill` is written as 0.
///
/// # Errors
///
/// Returns `Refused` if `template` is longer than `MAX_TLS_TEMPLATE` bytes.
pub fn helper_dll(template: &[u8], characteristics: u32) -> Result<Vec<u8>, LoadError> {
    let over_limit = || {
        LoadError::Refused(format!(
            "per-thread data of {} bytes is over the limit",
            template.len()
        ))
    };
    let len = u32::try_from(template.len())
        .ok()
        .filter(|&n| n <= MAX_TLS_TEMPLATE)
        .ok_or_else(over_limit)?;
    // The empty import directory follows the template, 8-byte aligned, and ends the section's data.
    let template_end = len.checked_add(TEMPLATE_OFFSET).ok_or_else(over_limit)?;
    let import_offset = align_up(template_end, 8).ok_or_else(over_limit)?;
    let import_rva = SECTION_RVA
        .checked_add(import_offset)
        .ok_or_else(over_limit)?;
    // VirtualSize: the bytes before the template, the template, and the empty import directory.
    let used = import_offset
        .checked_add(IMPORT_SIZE)
        .ok_or_else(over_limit)?;
    // SizeOfRawData rounds `used` up to the file alignment. SizeOfImage rounds it up to a page and adds
    // one page for the headers.
    let raw = align_up(used, FILE_ALIGNMENT).ok_or_else(over_limit)?;
    let image = align_up(used, PAGE)
        .and_then(|bytes| bytes.checked_add(PAGE))
        .ok_or_else(over_limit)?;
    // The end is exclusive, so the template is `End - Start` bytes long.
    let end = va(TEMPLATE_RVA)?
        .checked_add(u64::from(len))
        .ok_or_else(over_limit)?;
    // The headers take the first 0x200 bytes, and the section's raw data follows them.
    let file_len = usize::try_from(raw)
        .ok()
        .and_then(|n| n.checked_add(0x200))
        .ok_or_else(over_limit)?;

    let mut file = vec![0u8; file_len];
    write_headers(&mut file, used, raw, image, import_rva)?;
    write_section(&mut file, template, end, characteristics)?;
    Ok(file)
}

/// `value` rounded up to a multiple of `align`, or `None` if the result does not fit in 32 bits.
pub(crate) fn align_up(value: u32, align: u32) -> Option<u32> {
    value.div_ceil(align).checked_mul(align)
}

/// The VA of `rva` in the helper DLL.
fn va(rva: u32) -> Result<u64, LoadError> {
    HELPER_IMAGE_BASE
        .checked_add(u64::from(rva))
        .ok_or_else(layout_error)
}

/// Copies `bytes` to file offset `at`.
pub(crate) fn put(file: &mut [u8], at: usize, bytes: &[u8]) -> Result<(), LoadError> {
    let end = at.checked_add(bytes.len()).ok_or_else(layout_error)?;
    // The slice is exactly `bytes.len()` long, so `copy_from_slice` cannot panic.
    file.get_mut(at..end)
        .ok_or_else(layout_error)?
        .copy_from_slice(bytes);
    Ok(())
}

/// The layout is fixed, so a write outside the file can only come from a mistake in this file.
fn layout_error() -> LoadError {
    LoadError::Helper("the helper DLL layout does not fit its file".to_string())
}

/// The DOS header, the PE and optional headers, and the one section header. Every byte not written
/// here stays zero, as the layout requires.
fn write_headers(
    file: &mut [u8],
    used: u32,
    raw: u32,
    image: u32,
    import_rva: u32,
) -> Result<(), LoadError> {
    put(file, 0x00, b"MZ")?;
    put(file, 0x3C, &0x40u32.to_le_bytes())?; // e_lfanew: the PE signature is at 0x40
    put(file, 0x40, b"PE\0\0")?;
    put(file, 0x44, &0x8664u16.to_le_bytes())?; // Machine: x64
    put(file, 0x46, &1u16.to_le_bytes())?; // NumberOfSections
    put(file, 0x54, &0x00F0u16.to_le_bytes())?; // SizeOfOptionalHeader: PE32+ with 16 directories
    put(file, 0x56, &0x2022u16.to_le_bytes())?; // Characteristics: executable DLL, large address aware
    // The optional header starts at 0x58.
    put(file, 0x58, &0x020Bu16.to_le_bytes())?; // Magic: PE32+
    put(file, 0x5A, &[14])?; // MajorLinkerVersion
    put(file, 0x60, &raw.to_le_bytes())?; // SizeOfInitializedData
    put(file, 0x70, &HELPER_IMAGE_BASE.to_le_bytes())?; // ImageBase
    put(file, 0x78, &0x1000u32.to_le_bytes())?; // SectionAlignment
    put(file, 0x7C, &0x200u32.to_le_bytes())?; // FileAlignment
    put(file, 0x80, &6u16.to_le_bytes())?; // MajorOperatingSystemVersion
    put(file, 0x88, &6u16.to_le_bytes())?; // MajorSubsystemVersion
    put(file, 0x90, &image.to_le_bytes())?; // SizeOfImage
    put(file, 0x94, &0x200u32.to_le_bytes())?; // SizeOfHeaders
    put(file, 0x9C, &2u16.to_le_bytes())?; // Subsystem: Windows GUI
    // DllCharacteristics: HIGH_ENTROPY_VA, DYNAMIC_BASE and NX_COMPAT.
    put(file, 0x9E, &0x0160u16.to_le_bytes())?;
    put(file, 0xA0, &0x0010_0000u64.to_le_bytes())?; // SizeOfStackReserve
    put(file, 0xA8, &0x1000u64.to_le_bytes())?; // SizeOfStackCommit
    put(file, 0xB0, &0x0010_0000u64.to_le_bytes())?; // SizeOfHeapReserve
    put(file, 0xB8, &0x1000u64.to_le_bytes())?; // SizeOfHeapCommit
    put(file, 0xC4, &16u32.to_le_bytes())?; // NumberOfRvaAndSizes
    // Data directory 1 (import) at 0xD0, data directory 5 (base relocation) at 0xF0, and data
    // directory 9 (TLS) at 0x110.
    put(file, 0xD0, &import_rva.to_le_bytes())?;
    put(file, 0xD4, &IMPORT_SIZE.to_le_bytes())?;
    put(file, 0xF0, &0x1030u32.to_le_bytes())?;
    put(file, 0xF4, &16u32.to_le_bytes())?;
    put(file, 0x110, &SECTION_RVA.to_le_bytes())?;
    put(file, 0x114, &40u32.to_le_bytes())?;
    // The one section header, at 0x148.
    put(file, 0x148, b".data\0\0\0")?;
    put(file, 0x150, &used.to_le_bytes())?; // VirtualSize
    put(file, 0x154, &SECTION_RVA.to_le_bytes())?; // VirtualAddress
    put(file, 0x158, &raw.to_le_bytes())?; // SizeOfRawData
    put(file, 0x15C, &0x200u32.to_le_bytes())?; // PointerToRawData
    // Characteristics: initialized data, readable and writable.
    put(file, 0x16C, &0xC000_0040u32.to_le_bytes())?;
    Ok(())
}

/// The one section, at file offset 0x200 (RVA `SECTION_RVA`): the TLS directory, the index slot, a
/// relocation block for the directory's three address fields, and the template. The empty import
/// directory after the template stays zero.
fn write_section(
    file: &mut [u8],
    template: &[u8],
    end: u64,
    characteristics: u32,
) -> Result<(), LoadError> {
    put(file, 0x200, &va(TEMPLATE_RVA)?.to_le_bytes())?; // StartAddressOfRawData
    put(file, 0x208, &end.to_le_bytes())?; // EndAddressOfRawData
    put(file, 0x210, &va(HELPER_INDEX_RVA)?.to_le_bytes())?; // AddressOfIndex
    // AddressOfCallBacks stays zero (no callbacks), and so does SizeOfZeroFill, because the
    // template already holds all of the per-thread data.
    put(file, 0x224, &characteristics.to_le_bytes())?; // Characteristics
    put(file, 0x228, &u32::MAX.to_le_bytes())?; // the index slot, which Windows overwrites
    // The relocation block for RVA 0x1030: page 0x1000, 16 bytes, three DIR64 fixups, then padding.
    put(file, 0x230, &SECTION_RVA.to_le_bytes())?;
    put(file, 0x234, &16u32.to_le_bytes())?;
    put(file, 0x238, &0xA000u16.to_le_bytes())?;
    put(file, 0x23A, &0xA008u16.to_le_bytes())?;
    put(file, 0x23C, &0xA010u16.to_le_bytes())?;
    put(file, 0x240, template)
}

/// What the loader takes from a program's TLS directory: the data that each thread starts with, the index
/// slot that Windows writes the program's slot number into, and the thread routines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsPlan {
    /// The data that each thread starts with: the image's bytes from the directory's start to its end,
    /// then the zero fill.
    pub template: Vec<u8>,
    /// The RVA of the program's index slot. Windows assigns the slot number to the helper DLL, and retax writes
    /// it into this location after the program is laid out.
    pub index_rva: u32,
    /// The RVAs of the thread routines, in the order that the directory lists them.
    pub callback_rvas: Vec<u32>,
    /// The directory's `Characteristics`, unchanged.
    pub characteristics: u32,
}

/// Plans a program's per-thread data from its TLS directory. `image` is the program's memory after layout
/// and relocation, `SizeOfImage` bytes long, and the template is copied from it. A program without a TLS
/// directory has no plan.
///
/// # Errors
///
/// Returns `OutOfBounds("per-thread data")` if the start or the end is below `ImageBase`, has an RVA that
/// does not fit in 32 bits, or lies outside the image, or if the end is before the start. Returns
/// `OutOfBounds("per-thread index")` if the index's four bytes are not all inside the image, and
/// `OutOfBounds("thread routine")` if a thread routine's address is not inside the image. Returns `Refused`
/// if the data and the zero fill together are over `MAX_TLS_TEMPLATE` bytes.
pub fn tls_plan(pe: &PeFile, image: &[u8]) -> Result<Option<TlsPlan>, LoadError> {
    let Some(tls) = &pe.tls else {
        return Ok(None);
    };
    let base = pe.image_base;
    let start =
        rva_of(tls.raw_data_start_va, base).ok_or(LoadError::OutOfBounds("per-thread data"))?;
    let end = rva_of(tls.raw_data_end_va, base).ok_or(LoadError::OutOfBounds("per-thread data"))?;
    let data_len = end
        .checked_sub(start)
        .ok_or(LoadError::OutOfBounds("per-thread data"))?;
    let data = bytes_at(image, start, data_len).ok_or(LoadError::OutOfBounds("per-thread data"))?;

    let index_rva =
        rva_of(tls.address_of_index_va, base).ok_or(LoadError::OutOfBounds("per-thread index"))?;
    // Windows assigns the slot number to the helper DLL, and retax writes it into these four bytes after the
    // program is laid out.
    bytes_at(image, index_rva, 4).ok_or(LoadError::OutOfBounds("per-thread index"))?;

    let mut callback_rvas = Vec::with_capacity(tls.callbacks.len());
    for &va in &tls.callbacks {
        let rva = rva_of(va, base).ok_or(LoadError::OutOfBounds("thread routine"))?;
        bytes_at(image, rva, 1).ok_or(LoadError::OutOfBounds("thread routine"))?;
        callback_rvas.push(rva);
    }

    // Two 32-bit sizes always fit in 64 bits, so the sum cannot overflow. The addition is checked anyway,
    // and an overflow would be refused.
    let total = u64::from(data_len)
        .checked_add(u64::from(tls.size_of_zero_fill))
        .ok_or_else(|| over_limit(u64::MAX))?;
    if total > u64::from(MAX_TLS_TEMPLATE) {
        return Err(over_limit(total));
    }
    // Memory is reserved only after the size is known to be within the limit.
    let len = usize::try_from(total).map_err(|_| over_limit(total))?;
    let mut template = data.to_vec();
    template.resize(len, 0);
    Ok(Some(TlsPlan {
        template,
        index_rva,
        callback_rvas,
        characteristics: tls.characteristics,
    }))
}

/// The RVA of `va`, its distance above `image_base`. `None` if `va` is below `image_base`, or if the
/// distance does not fit in 32 bits.
fn rva_of(va: u64, image_base: u64) -> Option<u32> {
    u32::try_from(va.checked_sub(image_base)?).ok()
}

/// The `len` bytes of `image` at `rva`, or `None` if they do not all lie inside `image`.
fn bytes_at(image: &[u8], rva: u32, len: u32) -> Option<&[u8]> {
    let end = rva.checked_add(len)?;
    image.get(usize::try_from(rva).ok()?..usize::try_from(end).ok()?)
}

/// The refusal for per-thread data of `bytes` bytes, which is over `MAX_TLS_TEMPLATE`.
fn over_limit(bytes: u64) -> LoadError {
    LoadError::Refused(format!(
        "per-thread data of {bytes} bytes is over the limit"
    ))
}
