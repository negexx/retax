#![allow(dead_code)]

pub const IMAGE_BASE: u64 = 0x1_4000_0000;

/// File offset of the COFF file header.
pub const COFF: u32 = 0x84;
/// File offset of the optional header.
pub const OPTIONAL: u32 = 0x98;
/// File offset of the first data directory.
pub const DIRECTORIES: u32 = 0x108;
/// File offset of the first section header.
pub const SECTION_TABLE: u32 = 0x188;

const LEN: usize = 0x4000;

pub struct TestImage {
    pub bytes: Vec<u8>,
}

impl TestImage {
    /// A valid PE32+ image: one `.rdata` section, RVA equal to file offset from 0x1000.
    pub fn new() -> Self {
        let mut image = TestImage {
            bytes: vec![0; LEN],
        };
        image.put_bytes(0, b"MZ");
        image.put_u32(0x3C, 0x80);
        image.put_bytes(0x80, b"PE\0\0");
        image.put_u16(COFF, 0x8664);
        image.put_u16(COFF + 2, 1);
        image.put_u16(COFF + 16, 240);
        image.put_u16(COFF + 18, 0x0022);
        image.put_u16(OPTIONAL, 0x20B);
        image.put_u32(OPTIONAL + 16, 0x1000);
        image.put_u64(OPTIONAL + 24, IMAGE_BASE);
        image.put_u32(OPTIONAL + 32, 0x1000);
        image.put_u32(OPTIONAL + 36, 0x200);
        image.put_u32(OPTIONAL + 56, 0x4000);
        image.put_u32(OPTIONAL + 60, 0x200);
        image.put_u16(OPTIONAL + 68, 3);
        image.put_u16(OPTIONAL + 70, 0x8140);
        image.put_u32(OPTIONAL + 108, 16);
        image.put_bytes(SECTION_TABLE, b".rdata");
        image.put_u32(SECTION_TABLE + 8, 0x3000);
        image.put_u32(SECTION_TABLE + 12, 0x1000);
        image.put_u32(SECTION_TABLE + 16, 0x3000);
        image.put_u32(SECTION_TABLE + 20, 0x1000);
        image.put_u32(SECTION_TABLE + 36, 0x4000_0040);
        image
    }

    pub fn put_u16(&mut self, at: u32, v: u16) {
        self.put_bytes(at, &v.to_le_bytes());
    }

    pub fn put_u32(&mut self, at: u32, v: u32) {
        self.put_bytes(at, &v.to_le_bytes());
    }

    pub fn put_u64(&mut self, at: u32, v: u64) {
        self.put_bytes(at, &v.to_le_bytes());
    }

    pub fn put_bytes(&mut self, at: u32, data: &[u8]) {
        let start = at as usize;
        self.bytes[start..start + data.len()].copy_from_slice(data);
    }

    pub fn set_dir(&mut self, index: usize, rva: u32, size: u32) {
        let at = DIRECTORIES + 8 * index as u32;
        self.put_u32(at, rva);
        self.put_u32(at + 4, size);
    }
}

/// Import descriptor array: `a.dll`, then the all-zero terminator.
pub const IMPORT_DESCRIPTOR: u32 = 0x1000;
/// `a.dll`'s OriginalFirstThunk table: `Foo` by name, then ordinal 7.
pub const A_INT: u32 = 0x1100;
/// Delay descriptor array: `d.dll`, then the all-zero terminator.
pub const DELAY_DESCRIPTOR: u32 = 0x1300;

/// Fills 0x1000-0x17FF with one import from `a.dll` (`Foo` with hint 3, and ordinal 7) and one
/// delay import from `d.dll` (`Bar`), and sets directories 1 and 13 to them.
pub fn write_imports(image: &mut TestImage) {
    image.put_u32(IMPORT_DESCRIPTOR, A_INT);
    image.put_u32(IMPORT_DESCRIPTOR + 12, 0x1200);
    image.put_u32(IMPORT_DESCRIPTOR + 16, 0x1120);
    for table in [A_INT, 0x1120] {
        image.put_u64(table, 0x1140);
        image.put_u64(table + 8, 0x8000_0000_0000_0007);
    }
    image.put_u16(0x1140, 3);
    image.put_bytes(0x1142, b"Foo\0");
    image.put_bytes(0x1200, b"a.dll\0");

    image.put_u32(DELAY_DESCRIPTOR, 1);
    image.put_u32(DELAY_DESCRIPTOR + 4, 0x1340);
    image.put_u32(DELAY_DESCRIPTOR + 12, 0x1370);
    image.put_u32(DELAY_DESCRIPTOR + 16, 0x1360);
    image.put_bytes(0x1340, b"d.dll\0");
    image.put_u64(0x1360, 0x1380);
    image.put_u64(0x1370, 0x1380);
    image.put_u16(0x1380, 0);
    image.put_bytes(0x1382, b"Bar\0");

    image.set_dir(1, IMPORT_DESCRIPTOR, 40);
    image.set_dir(13, DELAY_DESCRIPTOR, 64);
}
