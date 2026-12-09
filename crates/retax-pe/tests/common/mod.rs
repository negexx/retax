#![allow(dead_code, reason = "each test file uses only some of these helpers")]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "the helpers write at fixed offsets into a test image, and a bad offset is a test bug that should panic"
)]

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

    pub fn set_dir(&mut self, index: u32, rva: u32, size: u32) {
        let at = DIRECTORIES + 8 * index;
        self.put_u32(at, rva);
        self.put_u32(at + 4, size);
    }
}

/// Import descriptor array: `a.dll`, then the all-zero terminator.
pub const IMPORT_DESCRIPTOR: u32 = 0x1000;
/// `a.dll`'s `OriginalFirstThunk` table: `Foo` by name, then ordinal 7.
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

/// Export directory of `write_exports`. Its Base is 5 and it has 3 functions and 1 name.
pub const EXPORT_DIRECTORY: u32 = 0x2000;
/// `AddressOfFunctions` table of `write_exports`.
pub const EXPORT_FUNCTIONS: u32 = 0x2040;
/// `AddressOfNames` table of `write_exports`.
pub const EXPORT_NAMES: u32 = 0x2050;
/// `AddressOfNameOrdinals` table of `write_exports`.
pub const EXPORT_NAME_ORDINALS: u32 = 0x2060;

/// Writes an export directory for `e.dll` at 0x2000 and sets directory 0 to it with size 0x800, but
/// only the bytes listed here are written. The tables are at 0x2040 (functions), 0x2050 (names) and
/// 0x2060 (name ordinals), and the strings at 0x2100 (`e.dll`) and 0x2110 (`Exported`). Function 0
/// is at RVA 0x2200 and function 2 at RVA 0x2300. Function 1 has RVA 0, so it is not exported. The
/// one name, `Exported`, selects function 2, so it is ordinal 7 (Base 5 plus index 2).
pub fn write_exports(image: &mut TestImage) {
    image.put_u32(EXPORT_DIRECTORY + 12, 0x2100);
    image.put_u32(EXPORT_DIRECTORY + 16, 5);
    image.put_u32(EXPORT_DIRECTORY + 20, 3);
    image.put_u32(EXPORT_DIRECTORY + 24, 1);
    image.put_u32(EXPORT_DIRECTORY + 28, EXPORT_FUNCTIONS);
    image.put_u32(EXPORT_DIRECTORY + 32, EXPORT_NAMES);
    image.put_u32(EXPORT_DIRECTORY + 36, EXPORT_NAME_ORDINALS);
    image.put_u32(EXPORT_FUNCTIONS, 0x2200);
    image.put_u32(EXPORT_FUNCTIONS + 4, 0);
    image.put_u32(EXPORT_FUNCTIONS + 8, 0x2300);
    image.put_u32(EXPORT_NAMES, 0x2110);
    image.put_u16(EXPORT_NAME_ORDINALS, 2);
    image.put_bytes(0x2100, b"e.dll\0");
    image.put_bytes(0x2110, b"Exported\0");
    image.set_dir(0, EXPORT_DIRECTORY, 0x800);
}

/// TLS directory of `write_tls`, at RVA 0x2800.
pub const TLS_DIRECTORY: u32 = 0x2800;
/// TLS callback array of `write_tls`, at RVA 0x2900.
pub const TLS_CALLBACKS: u32 = 0x2900;

/// Writes a TLS directory at 0x2800 and sets directory 9 to it with size 40. Its callback array
/// at 0x2900 holds `IMAGE_BASE + 0x1000` and `IMAGE_BASE + 0x1010`, then the zero terminator.
pub fn write_tls(image: &mut TestImage) {
    image.put_u64(TLS_DIRECTORY, IMAGE_BASE + 0x3000);
    image.put_u64(TLS_DIRECTORY + 8, IMAGE_BASE + 0x3010);
    image.put_u64(TLS_DIRECTORY + 16, IMAGE_BASE + 0x3020);
    image.put_u64(TLS_DIRECTORY + 24, IMAGE_BASE + u64::from(TLS_CALLBACKS));
    image.put_u32(TLS_DIRECTORY + 32, 0x20);
    image.put_u32(TLS_DIRECTORY + 36, 0x10);
    image.put_u64(TLS_CALLBACKS, IMAGE_BASE + 0x1000);
    image.put_u64(TLS_CALLBACKS + 8, IMAGE_BASE + 0x1010);
    image.set_dir(9, TLS_DIRECTORY, 40);
}

/// Base relocation block of `write_relocs`, at RVA 0x3000.
pub const RELOC_BLOCK: u32 = 0x3000;
/// Runtime function table of `write_exceptions`, at RVA 0x3400.
pub const RUNTIME_FUNCTIONS: u32 = 0x3400;

/// Writes one relocation block at 0x3000 for page 0x1000: two kind-10 entries, then a zero padding
/// entry. Sets directory 5 to it with size 14.
pub fn write_relocs(image: &mut TestImage) {
    image.put_u32(RELOC_BLOCK, 0x1000);
    image.put_u32(RELOC_BLOCK + 4, 14);
    image.put_u16(RELOC_BLOCK + 8, 0xA010);
    image.put_u16(RELOC_BLOCK + 10, 0xA020);
    image.put_u16(RELOC_BLOCK + 12, 0);
    image.set_dir(5, RELOC_BLOCK, 14);
}

/// Writes two runtime functions at 0x3400 and sets directory 3 to them with size 24.
pub fn write_exceptions(image: &mut TestImage) {
    image.put_u32(RUNTIME_FUNCTIONS, 0x1000);
    image.put_u32(RUNTIME_FUNCTIONS + 4, 0x1040);
    image.put_u32(RUNTIME_FUNCTIONS + 8, 0x3500);
    image.put_u32(RUNTIME_FUNCTIONS + 12, 0x1040);
    image.put_u32(RUNTIME_FUNCTIONS + 16, 0x1080);
    image.put_u32(RUNTIME_FUNCTIONS + 20, 0x3510);
    image.set_dir(3, RUNTIME_FUNCTIONS, 24);
}

/// An image with every directory the parser reads: imports, delay imports, exports, TLS,
/// relocations and exceptions.
pub fn full_image() -> TestImage {
    let mut image = TestImage::new();
    write_imports(&mut image);
    write_exports(&mut image);
    write_tls(&mut image);
    write_relocs(&mut image);
    write_exceptions(&mut image);
    image
}
