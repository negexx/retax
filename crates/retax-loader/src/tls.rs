//! The per-thread data helper DLL. `helper_dll` writes its bytes: a generated PE image whose TLS
//! directory gives the program one per-thread block. `threads` loads the bytes.

#![forbid(unsafe_code)]

use crate::error::LoadError;

/// The base address the helper DLL asks for. Windows relocates the DLL, so this only has to be a valid,
/// 64 KiB aligned address.
pub const HELPER_IMAGE_BASE: u64 = 0x1_8000_0000;
/// The RVA of the TLS index slot. Windows writes the program's slot number here when it loads the DLL.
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
/// `characteristics` goes into the directory unchanged.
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
fn align_up(value: u32, align: u32) -> Option<u32> {
    value.div_ceil(align).checked_mul(align)
}

/// The VA of `rva` in the helper DLL.
fn va(rva: u32) -> Result<u64, LoadError> {
    HELPER_IMAGE_BASE
        .checked_add(u64::from(rva))
        .ok_or_else(layout_error)
}

/// Copies `bytes` to file offset `at`.
fn put(file: &mut [u8], at: usize, bytes: &[u8]) -> Result<(), LoadError> {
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
