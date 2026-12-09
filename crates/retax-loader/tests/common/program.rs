//! The hand-made test program that the loader's integration tests load. It is built here from the bytes that the plan
//! describes, so no program binary is in the repository. Its one import is `Answer` from `standin.dll`, and its entry
//! point reads a pointer that needs a relocation.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "the builder writes fixed offsets into a buffer it sizes itself, so a bad offset is a bug in this file"
)]

/// Writes `bytes` at file offset `at`.
pub fn put(file: &mut [u8], at: usize, bytes: &[u8]) {
    file[at..at + bytes.len()].copy_from_slice(bytes);
}

/// Writes data directory `index` as its RVA and its size. The directories start at file offset 0xC8.
pub fn put_directory(file: &mut [u8], index: usize, rva: u32, size: u32) {
    put(file, 0xC8 + 8 * index, &rva.to_le_bytes());
    put(file, 0xCC + 8 * index, &size.to_le_bytes());
}

/// Writes a section header at `at`: the name, then `VirtualSize`, `VirtualAddress`, `SizeOfRawData` and
/// `PointerToRawData` from `fields`, then `Characteristics`.
pub fn put_section(file: &mut [u8], at: usize, name: &str, fields: [u32; 4], characteristics: u32) {
    let [virtual_size, virtual_address, raw_size, raw_offset] = fields;
    put(file, at, name.as_bytes());
    put(file, at + 8, &virtual_size.to_le_bytes());
    put(file, at + 12, &virtual_address.to_le_bytes());
    put(file, at + 16, &raw_size.to_le_bytes());
    put(file, at + 20, &raw_offset.to_le_bytes());
    put(file, at + 36, &characteristics.to_le_bytes());
}

/// The bytes of a `RUNTIME_FUNCTION`: its begin RVA, its end RVA and the RVA of its unwind info.
pub fn runtime_function(begin: u32, end: u32, unwind: u32) -> Vec<u8> {
    [begin, end, unwind]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// The 0x600-byte test program. Its headers have two sections. `.text` holds the entry point at RVA 0x1000, which
/// reads the pointer at RVA 0x20A0 (the preferred address of the stub at 0x1010) and jumps there. The stub jumps
/// through the import address table at RVA 0x2000, so the import's address is what the program ends up calling.
/// `.rdata` holds the import tables, the import descriptor, the relocation block and the pointer.
pub fn program() -> Vec<u8> {
    let mut file = vec![0u8; 0x600];
    // The DOS header and the PE signature.
    put(&mut file, 0x00, b"MZ");
    put(&mut file, 0x3C, &0x40u32.to_le_bytes());
    put(&mut file, 0x40, b"PE\0\0");
    // The COFF header: x64, two sections, a 0xF0-byte optional header, executable and large-address-aware.
    put(&mut file, 0x44, &0x8664u16.to_le_bytes());
    put(&mut file, 0x46, &2u16.to_le_bytes());
    put(&mut file, 0x54, &0xF0u16.to_le_bytes());
    put(&mut file, 0x56, &0x0022u16.to_le_bytes());
    // The optional header (PE32+) starts at 0x58.
    put(&mut file, 0x58, &0x020Bu16.to_le_bytes());
    put(&mut file, 0x5A, &[14]);
    put(&mut file, 0x68, &0x1000u32.to_le_bytes()); // AddressOfEntryPoint
    put(&mut file, 0x70, &0x1_4000_0000u64.to_le_bytes()); // ImageBase
    put(&mut file, 0x78, &0x1000u32.to_le_bytes()); // SectionAlignment
    put(&mut file, 0x7C, &0x200u32.to_le_bytes()); // FileAlignment
    put(&mut file, 0x80, &6u16.to_le_bytes()); // MajorOperatingSystemVersion
    put(&mut file, 0x88, &6u16.to_le_bytes()); // MajorSubsystemVersion
    put(&mut file, 0x90, &0x3000u32.to_le_bytes()); // SizeOfImage
    put(&mut file, 0x94, &0x200u32.to_le_bytes()); // SizeOfHeaders
    put(&mut file, 0x9C, &3u16.to_le_bytes()); // Subsystem: console
    put(&mut file, 0x9E, &0x0160u16.to_le_bytes()); // DllCharacteristics: high entropy, dynamic base, NX compatible
    put(&mut file, 0xA0, &0x10_0000u64.to_le_bytes()); // SizeOfStackReserve
    put(&mut file, 0xA8, &0x1000u64.to_le_bytes()); // SizeOfStackCommit
    put(&mut file, 0xB0, &0x10_0000u64.to_le_bytes()); // SizeOfHeapReserve
    put(&mut file, 0xB8, &0x1000u64.to_le_bytes()); // SizeOfHeapCommit
    put(&mut file, 0xC4, &16u32.to_le_bytes()); // NumberOfRvaAndSizes
    // Directory 1 is the import table: one descriptor and its zero terminator. Directory 5 is the relocation table.
    put_directory(&mut file, 1, 0x2060, 40);
    put_directory(&mut file, 5, 0x2088, 12);
    // The section headers.
    put_section(
        &mut file,
        0x148,
        ".text",
        [0x20, 0x1000, 0x200, 0x200],
        0x6000_0020,
    );
    put_section(
        &mut file,
        0x170,
        ".rdata",
        [0xB0, 0x2000, 0x200, 0x400],
        0x4000_0040,
    );
    // `.text` at file 0x200 (RVA 0x1000): `mov rax, [rip+0x1099]` reads 0x20A0, then `jmp rax`. The stub at
    // RVA 0x1010 is `jmp [rip+0xFEA]`, which reads the import address table at RVA 0x2000.
    put(
        &mut file,
        0x200,
        &[0x48, 0x8B, 0x05, 0x99, 0x10, 0x00, 0x00, 0xFF, 0xE0],
    );
    put(&mut file, 0x210, &[0xFF, 0x25, 0xEA, 0x0F, 0x00, 0x00]);
    // `.rdata` at file 0x400 (RVA 0x2000).
    // The import address table holds the name's RVA until the loader writes the stand-in's address over it.
    put(&mut file, 0x400, &0x2040u64.to_le_bytes());
    put(&mut file, 0x410, &0x2040u64.to_le_bytes()); // the import name table
    put(&mut file, 0x440, b"\0\0Answer\0"); // the hint, then the name, at RVA 0x2040
    put(&mut file, 0x450, b"standin.dll\0"); // at RVA 0x2050
    // The import descriptor at RVA 0x2060: OriginalFirstThunk, TimeDateStamp, ForwarderChain, Name and FirstThunk. Its
    // all-zero terminator follows at RVA 0x2074, so the table's 40 bytes end at 0x2088.
    put(&mut file, 0x460, &0x2010u32.to_le_bytes());
    put(&mut file, 0x46C, &0x2050u32.to_le_bytes());
    put(&mut file, 0x470, &0x2000u32.to_le_bytes());
    // The relocation block at RVA 0x2088: page 0x2000, 12 bytes long, one DIR64 fixup at offset 0x0A0, then padding.
    put(&mut file, 0x488, &0x2000u32.to_le_bytes());
    put(&mut file, 0x48C, &12u32.to_le_bytes());
    put(&mut file, 0x490, &0xA0A0u16.to_le_bytes());
    // The pointer at RVA 0x20A0.
    put(&mut file, 0x4A0, &0x1_4000_1010u64.to_le_bytes());
    file
}

/// The test program with one thread routine, at the virtual address `callback`. Its per-thread directory sits in the
/// header area, which `layout` copies as it is. It has no data, its index slot is at RVA 0x1C8, and its callback list
/// ends with a zero.
pub fn program_with_thread_routine(callback: u64) -> Vec<u8> {
    let mut bytes = program();
    put_directory(&mut bytes, 9, 0x1A0, 40);
    put(&mut bytes, 0x1A0, &0x1_4000_01A0u64.to_le_bytes()); // StartAddressOfRawData
    put(&mut bytes, 0x1A8, &0x1_4000_01A0u64.to_le_bytes()); // EndAddressOfRawData
    put(&mut bytes, 0x1B0, &0x1_4000_01C8u64.to_le_bytes()); // AddressOfIndex
    put(&mut bytes, 0x1B8, &0x1_4000_01D0u64.to_le_bytes()); // AddressOfCallBacks
    put(&mut bytes, 0x1D0, &callback.to_le_bytes()); // the one callback
    bytes
}
