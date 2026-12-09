//! The refusal checks: the programs the loader does not support, and the entry point check. These read
//! the parsed headers only. Nothing here reserves memory or calls Windows.

#![forbid(unsafe_code)]

use retax_pe::PeFile;

use crate::error::LoadError;

/// The largest image the loader reserves, in bytes.
pub const MAX_IMAGE_SIZE: u32 = 1 << 30;

/// The `Characteristics` bits of the COFF file header that the checks read.
const IMAGE_FILE_RELOCS_STRIPPED: u16 = 0x0001;
const IMAGE_FILE_EXECUTABLE_IMAGE: u16 = 0x0002;
const IMAGE_FILE_DLL: u16 = 0x2000;
/// The index of the base relocation directory.
const BASE_RELOCATION_DIRECTORY: usize = 5;
/// The only relocation type the loader applies: `IMAGE_REL_BASED_DIR64`, a 64-bit absolute address.
const REL_BASED_DIR64: u8 = 10;
/// The page size. A section alignment below it is refused.
const PAGE_SIZE: u32 = 0x1000;

/// Checks that the loader supports the program. The checks run in order, and the first failure is
/// returned.
///
/// # Errors
///
/// Returns `Refused` with the reason when the program is a DLL, is not an executable image, has
/// delay-loaded imports, has no relocation information, has a relocation type other than DIR64, has an
/// image size of zero or over `MAX_IMAGE_SIZE`, or has a section alignment below 0x1000.
pub fn check_supported(pe: &PeFile) -> Result<(), LoadError> {
    if pe.characteristics & IMAGE_FILE_DLL != 0 {
        return Err(refused("the program is a DLL"));
    }
    if pe.characteristics & IMAGE_FILE_EXECUTABLE_IMAGE == 0 {
        return Err(refused("the file is not an executable image"));
    }
    if !pe.delay_imports.is_empty() {
        return Err(refused("the program has delay-loaded imports"));
    }
    if pe.characteristics & IMAGE_FILE_RELOCS_STRIPPED != 0 || !has_relocation_directory(pe) {
        return Err(refused("the program has no relocation information"));
    }
    for block in &pe.relocations {
        for entry in &block.entries {
            if entry.kind != REL_BASED_DIR64 {
                return Err(refused(&format!(
                    "unsupported relocation type {}",
                    entry.kind
                )));
            }
        }
    }
    if pe.size_of_image == 0 || pe.size_of_image > MAX_IMAGE_SIZE {
        return Err(refused(&format!(
            "image size {:#x} is over the limit",
            pe.size_of_image
        )));
    }
    if pe.section_alignment < PAGE_SIZE {
        return Err(refused(&format!(
            "section alignment {:#x} is below the page size",
            pe.section_alignment
        )));
    }
    Ok(())
}

/// The program's entry point RVA, once it is known to lie inside the image.
///
/// # Errors
///
/// Returns `Refused` if the program has no entry point (RVA 0), and `OutOfBounds` if the entry point
/// is at or past `SizeOfImage`.
pub fn entry_rva(pe: &PeFile) -> Result<u32, LoadError> {
    if pe.entry_point_rva == 0 {
        return Err(refused("the program has no entry point"));
    }
    if pe.entry_point_rva >= pe.size_of_image {
        return Err(LoadError::OutOfBounds("entry point"));
    }
    Ok(pe.entry_point_rva)
}

/// Whether the program has a base relocation directory with both an RVA and a size.
fn has_relocation_directory(pe: &PeFile) -> bool {
    pe.data_directories
        .get(BASE_RELOCATION_DIRECTORY)
        .is_some_and(|dir| dir.rva != 0 && dir.size != 0)
}

/// A refusal with `reason` as its text.
fn refused(reason: &str) -> LoadError {
    LoadError::Refused(reason.to_string())
}
