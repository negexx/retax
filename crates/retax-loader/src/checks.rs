//! The refusal checks: the programs the loader does not support, and the entry point check. These read
//! the parsed headers only. Nothing here reserves memory or calls Windows.

#![forbid(unsafe_code)]

use retax_pe::{DataDirectory, PeFile};

use crate::error::LoadError;

/// The largest image the loader reserves, in bytes.
pub const MAX_IMAGE_SIZE: u32 = 1 << 30;

/// The `Characteristics` bits of the COFF file header that the checks read.
const IMAGE_FILE_RELOCS_STRIPPED: u16 = 0x0001;
const IMAGE_FILE_EXECUTABLE_IMAGE: u16 = 0x0002;
const IMAGE_FILE_DLL: u16 = 0x2000;
/// The index of the import directory.
const IMPORT_DIRECTORY: usize = 1;
/// The index of the exception directory.
const EXCEPTION_DIRECTORY: usize = 3;
/// The index of the base relocation directory.
const BASE_RELOCATION_DIRECTORY: usize = 5;
/// The index of the TLS directory.
const TLS_DIRECTORY: usize = 9;
/// The index of the delay-import directory.
const DELAY_IMPORT_DIRECTORY: usize = 13;
/// The directories whose RVA and size must both be set, or both zero. Windows reads these tables from
/// their RVA without checking the size, and `retax_pe` lists no table for a directory with a zero field.
const TABLE_DIRECTORIES: [usize; 5] = [
    IMPORT_DIRECTORY,
    EXCEPTION_DIRECTORY,
    BASE_RELOCATION_DIRECTORY,
    TLS_DIRECTORY,
    DELAY_IMPORT_DIRECTORY,
];
/// The only relocation type the loader applies: `IMAGE_REL_BASED_DIR64`, a 64-bit absolute address.
const REL_BASED_DIR64: u8 = 10;
/// The page size. A section alignment below it is refused.
const PAGE_SIZE: u32 = 0x1000;

/// Checks that the loader supports the program. The checks run in the order below, and the first
/// failure is returned:
///
/// 1. The program is not a DLL.
/// 2. The file is an executable image.
/// 3. `delay_imports` is empty, and directory 13 does not have both an RVA and a size.
/// 4. Directories 1, 3, 5, 9 and 13 each have both an RVA and a size, or neither.
/// 5. Relocations are not stripped, directory 5 has an RVA and a size, and at least one fixup is kept.
/// 6. Every fixup is a DIR64 fixup.
/// 7. The image size is not zero and not over `MAX_IMAGE_SIZE`.
/// 8. The section alignment is at least 0x1000.
/// 9. `SizeOfHeaders` is not zero.
/// 10. `SizeOfImage` is a multiple of the section alignment.
///
/// The machine type and the PE format (PE32+) are already enforced by `retax_pe::parse`, so they are
/// not checked here.
///
/// # Errors
///
/// Returns `Refused` with the reason when the program is a DLL, is not an executable image, has
/// delay-loaded imports, has a directory with an address or a size but not both, has no relocation
/// information, has a relocation type other than DIR64, has an image size of zero or over
/// `MAX_IMAGE_SIZE`, has a section alignment below 0x1000, has no headers size, or has an image size
/// that is not a multiple of the section alignment.
pub fn check_supported(pe: &PeFile) -> Result<(), LoadError> {
    if pe.characteristics & IMAGE_FILE_DLL != 0 {
        return Err(refused("the program is a DLL"));
    }
    if pe.characteristics & IMAGE_FILE_EXECUTABLE_IMAGE == 0 {
        return Err(refused("the file is not an executable image"));
    }
    // A zero first descriptor lists no delay imports, so the directory itself is checked as well.
    let delay = declared_directory(pe, DELAY_IMPORT_DIRECTORY);
    if !pe.delay_imports.is_empty() || (delay.rva != 0 && delay.size != 0) {
        return Err(refused("the program has delay-loaded imports"));
    }
    for index in TABLE_DIRECTORIES {
        let dir = declared_directory(pe, index);
        if (dir.rva != 0) != (dir.size != 0) {
            return Err(refused(&format!(
                "data directory {index} has an address or a size but not both"
            )));
        }
    }
    // The parser drops padding entries and empty blocks, so a directory with no fixups is refused too.
    if pe.characteristics & IMAGE_FILE_RELOCS_STRIPPED != 0
        || !has_relocation_directory(pe)
        || pe.relocations.is_empty()
    {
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
    if pe.size_of_headers == 0 {
        return Err(refused("the program has no headers size"));
    }
    if !pe.size_of_image.is_multiple_of(pe.section_alignment) {
        return Err(refused(
            "the image size is not a multiple of the section alignment",
        ));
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

/// Data directory `index` as the file declares it. A directory the file does not declare counts as zero.
fn declared_directory(pe: &PeFile, index: usize) -> DataDirectory {
    pe.data_directories
        .get(index)
        .copied()
        .unwrap_or(DataDirectory { rva: 0, size: 0 })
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
