//! Fixtures shared by the loader's integration tests.

#![allow(dead_code, reason = "each test file uses only some of these helpers")]

pub mod library;
pub mod program;
pub mod titles;

use retax_pe::{DataDirectory, PeFile, Relocation, RelocationBlock, Section};

/// A small, valid x64 executable. It has `.text` at RVA 0x1000 and `.data` at RVA 0x2000, and one
/// data directory: the base relocation table at RVA 0x2800. Its imports and exceptions are empty, and
/// its one relocation block holds a single DIR64 fixup on the page at RVA 0x1000. `.text` has a virtual
/// size of 0x100 but 0x200 bytes of raw data, so `layout` copies only its first 0x100 bytes.
pub fn pe() -> PeFile {
    let data_directories = (0..16)
        .map(|index| {
            if index == 5 {
                DataDirectory {
                    rva: 0x2800,
                    size: 12,
                }
            } else {
                DataDirectory { rva: 0, size: 0 }
            }
        })
        .collect();
    PeFile {
        machine: 0x8664,
        characteristics: 0x0022,
        image_base: 0x1_4000_0000,
        entry_point_rva: 0x1000,
        section_alignment: 0x1000,
        file_alignment: 0x200,
        size_of_image: 0x3000,
        size_of_headers: 0x200,
        subsystem: 3,
        dll_characteristics: 0x8160,
        data_directories,
        sections: vec![
            Section {
                name: ".text".to_string(),
                virtual_address: 0x1000,
                virtual_size: 0x100,
                raw_offset: 0x200,
                raw_size: 0x200,
                characteristics: 0x6000_0020,
            },
            Section {
                name: ".data".to_string(),
                virtual_address: 0x2000,
                virtual_size: 0x1000,
                raw_offset: 0x400,
                raw_size: 0x200,
                characteristics: 0xC000_0040,
            },
        ],
        imports: Vec::new(),
        delay_imports: Vec::new(),
        exports: None,
        tls: None,
        relocations: vec![RelocationBlock {
            page_rva: 0x1000,
            entries: vec![Relocation {
                kind: 10,
                offset: 0,
            }],
        }],
        exceptions: Vec::new(),
    }
}

/// The 0x600-byte file that `pe()` describes: 0x11 in the headers, 0x22 in `.text` and 0x33 in `.data`.
pub fn file() -> Vec<u8> {
    let mut bytes = vec![0x11u8; 0x200];
    bytes.extend(vec![0x22u8; 0x200]);
    bytes.extend(vec![0x33u8; 0x200]);
    bytes
}
