//! Lays out a program's sections in its memory, applies its base relocations, and plans the page protections
//! and the exception table. This is pure code over byte slices and parsed headers: nothing here reserves
//! memory, calls Windows or writes outside the slices it is given.

#![forbid(unsafe_code)]

use std::ops::Range;

use retax_pe::{PeFile, RuntimeFunction, Section};
use windows_sys::Win32::System::Diagnostics::Debug::{
    IMAGE_SCN_MEM_EXECUTE, IMAGE_SCN_MEM_READ, IMAGE_SCN_MEM_WRITE,
};
use windows_sys::Win32::System::Memory::{
    PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, PAGE_READONLY,
    PAGE_READWRITE,
};

use crate::error::LoadError;

/// The only relocation type the loader applies: `IMAGE_REL_BASED_DIR64`, a 64-bit absolute address.
const REL_BASED_DIR64: u8 = 10;
/// The bytes that one DIR64 fixup patches.
const FIXUP_LEN: u64 = 8;
/// The page size. Protections cover whole pages.
const PAGE_SIZE: u64 = 0x1000;
/// The index of the exception directory.
const EXCEPTION_DIRECTORY: usize = 3;
/// The bytes of one `RUNTIME_FUNCTION`: its begin RVA, its end RVA and the RVA of its unwind info.
const RUNTIME_FUNCTION_LEN: u64 = 12;
/// The fixed four-byte header of an unwind info, which must lie inside the image.
const UNWIND_INFO_HEADER_LEN: u64 = 4;

/// Lays out the program in `image`, which must be `SizeOfImage` bytes and start zeroed. The headers are
/// copied as they are. Each section's raw data is copied to its RVA, and the bytes after the copy stay
/// zero. On an error, `image` may already hold the sections that were placed before the failing one.
///
/// # Errors
///
/// Returns `OutOfBounds("image")` if `image` is not `SizeOfImage` bytes long, `OutOfBounds("headers")`
/// if the headers do not fit in both the file and the image, and `OutOfBounds("section")` if a section's
/// span does not fit in the image or its raw data does not fit in the file.
pub fn layout(pe: &PeFile, file: &[u8], image: &mut [u8]) -> Result<(), LoadError> {
    if usize::try_from(pe.size_of_image).ok() != Some(image.len()) {
        return Err(LoadError::OutOfBounds("image"));
    }
    copy_range(file, 0, image, 0, u64::from(pe.size_of_headers))
        .ok_or(LoadError::OutOfBounds("headers"))?;
    for section in &pe.sections {
        place_section(section, file, image).ok_or(LoadError::OutOfBounds("section"))?;
    }
    Ok(())
}

/// Applies the program's base relocations to `image`, which `layout` has filled. Each DIR64 fixup adds
/// the difference between `actual_base` and `ImageBase` to the 8-byte value it patches. The arithmetic
/// wraps, so a base below the preferred one works too.
///
/// # Errors
///
/// Returns `OutOfBounds("relocation")` if a fixup's 8 bytes do not all lie inside `image`, and
/// `Refused` for any fixup type other than DIR64.
pub fn relocate(pe: &PeFile, image: &mut [u8], actual_base: u64) -> Result<(), LoadError> {
    let delta = actual_base.wrapping_sub(pe.image_base);
    for block in &pe.relocations {
        for entry in &block.entries {
            let bytes = fixup_bytes(image, block.page_rva, entry.offset)
                .ok_or(LoadError::OutOfBounds("relocation"))?;
            match entry.kind {
                REL_BASED_DIR64 => {
                    let raw = <[u8; 8]>::try_from(&*bytes)
                        .map_err(|_| LoadError::OutOfBounds("relocation"))?;
                    let patched = u64::from_le_bytes(raw).wrapping_add(delta);
                    // The slice is exactly 8 bytes long, so `copy_from_slice` cannot panic.
                    bytes.copy_from_slice(&patched.to_le_bytes());
                }
                kind => {
                    return Err(LoadError::Refused(format!(
                        "unsupported relocation type {kind}"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// One range of the program's memory, and the page protection that it gets once the program is loaded.
#[derive(Debug, PartialEq, Eq)]
pub struct Protection {
    /// The RVA of the range's first byte. It is a page boundary.
    pub rva: u32,
    /// The range's length in bytes: whole pages, cut short where the image ends.
    pub size: u32,
    /// The `PAGE_*` protection, as `VirtualProtect` takes it.
    pub flags: u32,
}

/// Plans the page protections of the program's memory. The first range is the headers, which become
/// read-only. Each section with a span then gets a range: its span rounded up to whole pages, cut short at the
/// end of the image, with the protection that its characteristics give. The span is `VirtualSize`, or
/// `SizeOfRawData` when `VirtualSize` is zero. A section with no span has no memory, so it gets no range and
/// no checks.
///
/// # Errors
///
/// Returns `Refused` if a section with a span does not start on a page boundary at or after the end of the
/// headers, or if its span overlaps the span of an earlier section. Returns `OutOfBounds("section")` if a span
/// runs past `SizeOfImage`.
pub fn protection_plan(pe: &PeFile) -> Result<Vec<Protection>, LoadError> {
    let image_len = u64::from(pe.size_of_image);
    let headers = u64::from(pe.size_of_headers)
        .checked_next_multiple_of(PAGE_SIZE)
        .ok_or(LoadError::OutOfBounds("headers"))?
        .min(image_len);
    let mut plan = vec![Protection {
        rva: 0,
        size: u32::try_from(headers).map_err(|_| LoadError::OutOfBounds("headers"))?,
        flags: PAGE_READONLY,
    }];
    // The `[start, end)` range of each section placed so far, for the overlap check.
    let mut placed: Vec<(u64, u64)> = Vec::new();
    for section in &pe.sections {
        let span = if section.virtual_size == 0 {
            section.raw_size
        } else {
            section.virtual_size
        };
        if span == 0 {
            continue;
        }
        let name = &section.name;
        let va = u64::from(section.virtual_address);
        let end = va
            .checked_add(u64::from(span))
            .ok_or(LoadError::OutOfBounds("section"))?;
        if !va.is_multiple_of(PAGE_SIZE) || va < u64::from(pe.size_of_headers) {
            return Err(LoadError::Refused(format!(
                "section {name:?} is not page-aligned after the headers"
            )));
        }
        if end > image_len {
            return Err(LoadError::OutOfBounds("section"));
        }
        if placed.iter().any(|&(start, stop)| va < stop && start < end) {
            return Err(LoadError::Refused(format!(
                "section {name:?} overlaps another section"
            )));
        }
        placed.push((va, end));
        let room = image_len
            .checked_sub(va)
            .ok_or(LoadError::OutOfBounds("section"))?;
        let rounded = u64::from(span)
            .checked_next_multiple_of(PAGE_SIZE)
            .ok_or(LoadError::OutOfBounds("section"))?;
        plan.push(Protection {
            rva: section.virtual_address,
            size: u32::try_from(rounded.min(room))
                .map_err(|_| LoadError::OutOfBounds("section"))?,
            flags: page_flags(section.characteristics),
        });
    }
    Ok(plan)
}

/// Finds the program's exception table, which Windows searches to unwind a frame. Returns the table's RVA and
/// its entry count, the two values that `RtlAddFunctionTable` takes, or `None` if the program has no table.
///
/// # Errors
///
/// Returns `Refused` if the table's RVA is not a multiple of 4. Returns `OutOfBounds("exception table")` if the
/// table, an entry's code range or an entry's unwind info does not lie inside `SizeOfImage`, or if the entries
/// are not sorted by begin address or two of them overlap. Windows binary-searches the table, so it refuses
/// both.
pub fn exception_table(pe: &PeFile) -> Result<Option<(u32, u32)>, LoadError> {
    let Some(directory) = pe.data_directories.get(EXCEPTION_DIRECTORY).copied() else {
        return Ok(None);
    };
    // `retax_pe` leaves `exceptions` empty when the directory is absent or lists no entries.
    if directory.rva == 0 || directory.size == 0 || pe.exceptions.is_empty() {
        return Ok(None);
    }
    if !directory.rva.is_multiple_of(4) {
        return Err(LoadError::Refused(
            "the exception table is not aligned".to_string(),
        ));
    }
    let outside = || LoadError::OutOfBounds("exception table");
    let size = u64::from(pe.size_of_image);
    let count = u32::try_from(pe.exceptions.len()).map_err(|_| outside())?;
    let table_len = RUNTIME_FUNCTION_LEN
        .checked_mul(u64::from(count))
        .ok_or_else(outside)?;
    let table_end = u64::from(directory.rva)
        .checked_add(table_len)
        .ok_or_else(outside)?;
    if table_end > size {
        return Err(outside());
    }
    let mut previous: Option<&RuntimeFunction> = None;
    for function in &pe.exceptions {
        let unwind_end = u64::from(function.unwind_info_rva)
            .checked_add(UNWIND_INFO_HEADER_LEN)
            .ok_or_else(outside)?;
        if function.begin_rva >= function.end_rva
            || u64::from(function.end_rva) > size
            || unwind_end > size
        {
            return Err(outside());
        }
        // An entry that begins before the previous entry ends either overlaps it or is out of order, because
        // each entry's begin is below its end. Windows binary-searches the table, so both are refused.
        if previous.is_some_and(|before| function.begin_rva < before.end_rva) {
            return Err(outside());
        }
        previous = Some(function);
    }
    Ok(Some((directory.rva, count)))
}

/// Copies one section's raw data to its RVA. The span is `VirtualSize`, or `SizeOfRawData` when
/// `VirtualSize` is zero. The whole span must lie inside the image, and the copied bytes inside the file.
fn place_section(section: &Section, file: &[u8], image: &mut [u8]) -> Option<()> {
    let span = if section.virtual_size == 0 {
        section.raw_size
    } else {
        section.virtual_size
    };
    let copied = section.raw_size.min(span);
    let va = u64::from(section.virtual_address);
    // The span, not only the copied bytes, must fit: the zero bytes after the copy are part of it.
    image.get(window(va, u64::from(span))?)?;
    copy_range(
        file,
        u64::from(section.raw_offset),
        image,
        va,
        u64::from(copied),
    )
}

/// Copies `len` bytes from `source` at `from` into `target` at `to`. Both ranges must lie inside their
/// slices, or nothing is copied.
fn copy_range(source: &[u8], from: u64, target: &mut [u8], to: u64, len: u64) -> Option<()> {
    let bytes = source.get(window(from, len)?)?;
    let slot = target.get_mut(window(to, len)?)?;
    // Both slices are `len` bytes long, so `copy_from_slice` cannot panic.
    slot.copy_from_slice(bytes);
    Some(())
}

/// The eight bytes that a fixup at `page_rva + offset` patches, or `None` if they do not all lie inside
/// `image`.
fn fixup_bytes(image: &mut [u8], page_rva: u32, offset: u16) -> Option<&mut [u8]> {
    let rva = u64::from(page_rva).checked_add(u64::from(offset))?;
    image.get_mut(window(rva, FIXUP_LEN)?)
}

/// The indices `start..start + len`, or `None` if the end overflows `u64` or does not fit in `usize`.
fn window(start: u64, len: u64) -> Option<Range<usize>> {
    let end = start.checked_add(len)?;
    Some(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
}

/// The page protection for a section with these `Characteristics`. A writable section is read-write, and
/// execute-read-write if it is also executable. Otherwise an executable section is execute, and execute-read if
/// it is also readable. A section that is neither executable nor writable is read-only if it is readable, and
/// has no access if it is not.
fn page_flags(characteristics: u32) -> u32 {
    let executable = (characteristics & IMAGE_SCN_MEM_EXECUTE) != 0;
    let writable = (characteristics & IMAGE_SCN_MEM_WRITE) != 0;
    let readable = (characteristics & IMAGE_SCN_MEM_READ) != 0;
    match (executable, writable, readable) {
        (true, true, _) => PAGE_EXECUTE_READWRITE,
        (true, false, true) => PAGE_EXECUTE_READ,
        (true, false, false) => PAGE_EXECUTE,
        (false, true, _) => PAGE_READWRITE,
        (false, false, true) => PAGE_READONLY,
        (false, false, false) => PAGE_NOACCESS,
    }
}
