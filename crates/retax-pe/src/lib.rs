//! PE32+ image parser for retax.

#![forbid(unsafe_code)]

mod error;
mod exceptions;
mod exports;
mod imports;
mod relocs;
mod tls;
mod view;

use view::{View, add, element};

pub use error::PeError;
pub use exceptions::RuntimeFunction;
pub use exports::{Export, Exports};
pub use imports::{ImportEntry, ImportLibrary};
pub use relocs::{Relocation, RelocationBlock};
pub use tls::Tls;

// Limits on counts read from the file. Each one caps the work a malformed input can cause.
pub const MAX_SECTIONS: u32 = 96;
pub const MAX_IMPORT_LIBRARIES: u32 = 4096;
pub const MAX_IMPORTS_PER_LIBRARY: u32 = 65_536;
pub const MAX_TOTAL_IMPORTS: u32 = 1_048_576;
pub const MAX_EXPORTS: u32 = 65_536;
pub const MAX_TLS_CALLBACKS: u32 = 1024;
pub const MAX_RELOCATIONS: u32 = 16_777_216;
pub const MAX_EXCEPTION_ENTRIES: u32 = 4_194_304;
pub const MAX_NAME_LEN: u32 = 4096;
pub const MAX_TOTAL_NAME_BYTES: u32 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeFile {
    pub machine: u16,
    pub characteristics: u16,
    pub image_base: u64,
    pub entry_point_rva: u32,
    pub section_alignment: u32,
    pub file_alignment: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub subsystem: u16,
    pub dll_characteristics: u16,
    pub data_directories: Vec<DataDirectory>,
    pub sections: Vec<Section>,
    pub imports: Vec<ImportLibrary>,
    pub delay_imports: Vec<ImportLibrary>,
    pub exports: Option<Exports>,
    pub tls: Option<Tls>,
    pub relocations: Vec<RelocationBlock>,
    pub exceptions: Vec<RuntimeFunction>,
    // Later steps add fields here.
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataDirectory {
    pub rva: u32,
    pub size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub virtual_address: u32,
    pub virtual_size: u32,
    pub raw_offset: u32,
    pub raw_size: u32,
    pub characteristics: u32,
}

const DOS_SIGNATURE: u16 = 0x5A4D; // "MZ"
const DOS_LFANEW_OFFSET: u64 = 0x3C;
const NT_SIGNATURE: u32 = 0x0000_4550; // "PE\0\0"
const MACHINE_AMD64: u16 = 0x8664;
const MAGIC_PE32_PLUS: u16 = 0x020B;
const OPTIONAL_HEADER_MIN_SIZE: u32 = 112;
// Offset of the first data directory from the start of the optional header.
const DIRECTORIES_OFFSET: u64 = 112;
const DIRECTORY_SIZE: u64 = 8;
const MAX_DATA_DIRECTORIES: u32 = 16;
const SECTION_HEADER_SIZE: u64 = 40;

/// The COFF file header fields that the parse needs after it has read them.
struct CoffHeader {
    machine: u16,
    characteristics: u16,
    section_count: u32,
    optional_size: u32,
    /// File offset of the optional header, which follows the COFF header.
    optional: u64,
}

/// The optional header fields that `PeFile` keeps, and the declared number of data directories.
struct OptionalHeader {
    entry_point_rva: u32,
    image_base: u64,
    section_alignment: u32,
    file_alignment: u32,
    size_of_image: u32,
    size_of_headers: u32,
    subsystem: u16,
    dll_characteristics: u16,
    declared_directories: u32,
}

/// Parses a PE32+ image. Every read is bounds-checked, and no allocation is sized from a value in the file.
///
/// # Errors
///
/// Returns the first problem found, as a `PeError`: a bad signature, a machine or format that is not
/// supported, a header, table or name that is truncated or malformed, a range that maps outside the
/// image, or a count over its limit.
pub fn parse(bytes: &[u8]) -> Result<PeFile, PeError> {
    let mut view = View::new(bytes);
    let coff = read_coff_header(&view)?;
    let optional = read_optional_header(&view, &coff)?;
    let data_directories = read_data_directories(&view, &coff, &optional)?;
    view.set_layout(optional.image_base, optional.size_of_headers);
    read_section_headers(&mut view, &coff)?;

    // The sections are set last because `view.into_sections()` consumes `view`, so it can only run
    // after the directory readers have used `view`.
    let mut pe = PeFile {
        machine: coff.machine,
        characteristics: coff.characteristics,
        image_base: optional.image_base,
        entry_point_rva: optional.entry_point_rva,
        section_alignment: optional.section_alignment,
        file_alignment: optional.file_alignment,
        size_of_image: optional.size_of_image,
        size_of_headers: optional.size_of_headers,
        subsystem: optional.subsystem,
        dll_characteristics: optional.dll_characteristics,
        data_directories,
        sections: Vec::new(),
        imports: Vec::new(),
        delay_imports: Vec::new(),
        exports: None,
        tls: None,
        relocations: Vec::new(),
        exceptions: Vec::new(),
    };
    read_directory_contents(&mut pe, &mut view)?;
    pe.sections = view.into_sections();
    Ok(pe)
}

/// The DOS and NT signatures, then the COFF file header.
fn read_coff_header(view: &View<'_>) -> Result<CoffHeader, PeError> {
    if view.u16_at(0, "DOS header")? != DOS_SIGNATURE {
        return Err(PeError::BadSignature { what: "DOS" });
    }
    let nt = u64::from(view.u32_at(DOS_LFANEW_OFFSET, "DOS header")?);
    if view.u32_at(nt, "NT headers")? != NT_SIGNATURE {
        return Err(PeError::BadSignature { what: "NT" });
    }

    let coff = add(nt, 4, "COFF header")?;
    let coff_at = |delta: u64| add(coff, delta, "COFF header");
    let machine = view.u16_at(coff, "COFF header")?;
    if machine != MACHINE_AMD64 {
        return Err(PeError::UnsupportedMachine(machine));
    }
    let section_count = u32::from(view.u16_at(coff_at(2)?, "COFF header")?);
    let optional_size = u32::from(view.u16_at(coff_at(16)?, "COFF header")?);
    let characteristics = view.u16_at(coff_at(18)?, "COFF header")?;
    Ok(CoffHeader {
        machine,
        characteristics,
        section_count,
        optional_size,
        optional: add(coff, 20, "optional header")?,
    })
}

/// The optional header's magic and declared size, then the fields that `PeFile` keeps.
fn read_optional_header(view: &View<'_>, coff: &CoffHeader) -> Result<OptionalHeader, PeError> {
    let optional = coff.optional;
    let optional_at = |delta: u64| add(optional, delta, "optional header");
    let magic = view.u16_at(optional, "optional header")?;
    if magic != MAGIC_PE32_PLUS {
        return Err(PeError::NotPe32Plus(magic));
    }
    if coff.optional_size < OPTIONAL_HEADER_MIN_SIZE {
        return Err(PeError::Malformed {
            what: "optional header",
        });
    }
    // All SizeOfOptionalHeader bytes must be in the input, not only the fields read below.
    view.bytes_at(optional, u64::from(coff.optional_size), "optional header")?;

    Ok(OptionalHeader {
        entry_point_rva: view.u32_at(optional_at(16)?, "optional header")?,
        image_base: view.u64_at(optional_at(24)?, "optional header")?,
        section_alignment: view.u32_at(optional_at(32)?, "optional header")?,
        file_alignment: view.u32_at(optional_at(36)?, "optional header")?,
        size_of_image: view.u32_at(optional_at(56)?, "optional header")?,
        size_of_headers: view.u32_at(optional_at(60)?, "optional header")?,
        subsystem: view.u16_at(optional_at(68)?, "optional header")?,
        dll_characteristics: view.u16_at(optional_at(70)?, "optional header")?,
        declared_directories: view.u32_at(optional_at(108)?, "optional header")?,
    })
}

/// The data directories the optional header declares. They must fit inside the optional header.
fn read_data_directories(
    view: &View<'_>,
    coff: &CoffHeader,
    optional: &OptionalHeader,
) -> Result<Vec<DataDirectory>, PeError> {
    let directory_count = optional.declared_directories.min(MAX_DATA_DIRECTORIES);
    let directories_end = u64::from(directory_count)
        .checked_mul(DIRECTORY_SIZE)
        .and_then(|size| size.checked_add(DIRECTORIES_OFFSET));
    if directories_end.is_none_or(|end| end > u64::from(coff.optional_size)) {
        return Err(PeError::Malformed {
            what: "data directories",
        });
    }

    let directories = add(coff.optional, DIRECTORIES_OFFSET, "optional header")?;
    let mut data_directories = Vec::new();
    for index in 0..directory_count {
        let at = element(
            directories,
            u64::from(index),
            DIRECTORY_SIZE,
            "data directory",
        )?;
        data_directories.push(DataDirectory {
            rva: view.u32_at(at, "data directory")?,
            size: view.u32_at(add(at, 4, "data directory")?, "data directory")?,
        });
    }
    Ok(data_directories)
}

/// Reads the section table into `view`. Each section's raw data must lie inside the input.
fn read_section_headers(view: &mut View<'_>, coff: &CoffHeader) -> Result<(), PeError> {
    if coff.section_count > MAX_SECTIONS {
        return Err(PeError::TooMany {
            what: "sections",
            limit: MAX_SECTIONS,
        });
    }
    let section_table = add(
        coff.optional,
        u64::from(coff.optional_size),
        "section table",
    )?;
    for index in 0..coff.section_count {
        let at = element(
            section_table,
            u64::from(index),
            SECTION_HEADER_SIZE,
            "section header",
        )?;
        let name = section_name(view.array::<8>(at, "section header")?);
        let virtual_size = view.u32_at(add(at, 8, "section header")?, "section header")?;
        let virtual_address = view.u32_at(add(at, 12, "section header")?, "section header")?;
        let raw_size = view.u32_at(add(at, 16, "section header")?, "section header")?;
        let raw_offset = view.u32_at(add(at, 20, "section header")?, "section header")?;
        let characteristics = view.u32_at(add(at, 36, "section header")?, "section header")?;
        if raw_size > 0 {
            view.bytes_at(u64::from(raw_offset), u64::from(raw_size), "section data")?;
        }
        view.push_section(Section {
            name,
            virtual_address,
            virtual_size,
            raw_offset,
            raw_size,
            characteristics,
        });
    }
    Ok(())
}

/// Reads the directories that map RVAs through the sections, in the order the parser has always used.
fn read_directory_contents(pe: &mut PeFile, view: &mut View<'_>) -> Result<(), PeError> {
    let (imports, delay_imports) = imports::read_directories(pe, view)?;
    pe.imports = imports;
    pe.delay_imports = delay_imports;
    pe.exports = exports::read_exports(pe, view)?;
    pe.tls = tls::read_tls(pe, view)?;
    pe.relocations = relocs::read_relocations(pe, view)?;
    pe.exceptions = exceptions::read_exceptions(pe, view)?;
    Ok(())
}

/// The section name: the eight-byte field up to its first NUL.
fn section_name(raw: [u8; 8]) -> String {
    let end = raw.iter().position(|&byte| byte == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(raw.get(..end).unwrap_or_default()).into_owned()
}

impl PeFile {
    /// Data directory `index`, or `None` if it is out of range or empty (RVA or size is 0).
    fn dir(&self, index: usize) -> Option<DataDirectory> {
        let directory = *self.data_directories.get(index)?;
        (directory.rva != 0 && directory.size != 0).then_some(directory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_directories(data_directories: Vec<DataDirectory>) -> PeFile {
        PeFile {
            machine: 0x8664,
            characteristics: 0,
            image_base: 0,
            entry_point_rva: 0,
            section_alignment: 0,
            file_alignment: 0,
            size_of_image: 0,
            size_of_headers: 0,
            subsystem: 0,
            dll_characteristics: 0,
            data_directories,
            sections: Vec::new(),
            imports: Vec::new(),
            delay_imports: Vec::new(),
            exports: None,
            tls: None,
            relocations: Vec::new(),
            exceptions: Vec::new(),
        }
    }

    #[test]
    fn dir_is_none_when_out_of_range_or_empty() {
        let pe = with_directories(vec![
            DataDirectory { rva: 0, size: 0x10 },
            DataDirectory {
                rva: 0x1000,
                size: 0,
            },
            DataDirectory {
                rva: 0x2000,
                size: 0x40,
            },
        ]);
        assert_eq!(pe.dir(0), None);
        assert_eq!(pe.dir(1), None);
        assert_eq!(
            pe.dir(2),
            Some(DataDirectory {
                rva: 0x2000,
                size: 0x40
            })
        );
        assert_eq!(pe.dir(3), None);
    }
}
