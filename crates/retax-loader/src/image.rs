//! Lays out a program's sections in its memory and applies its base relocations. This is pure code over
//! byte slices: nothing here reserves memory, calls Windows or writes outside the slices it is given.

#![forbid(unsafe_code)]

use std::ops::Range;

use retax_pe::{PeFile, Section};

use crate::error::LoadError;

/// The only relocation type the loader applies: `IMAGE_REL_BASED_DIR64`, a 64-bit absolute address.
const REL_BASED_DIR64: u8 = 10;
/// The bytes that one DIR64 fixup patches.
const FIXUP_LEN: u64 = 8;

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
