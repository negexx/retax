//! The hand-made test DLL that the loader's integration tests and the command's end-to-end tests load. `library` writes
//! the bytes of a small, valid x64 DLL from a `LibrarySpec`, so no DLL binary is in the repository. The DLL has two
//! sections: `.text` holds the stubs, and `.rdata` holds the import tables, the export directory, a stored pointer, the
//! per-thread data and the exception table if the spec asks for them, and the base relocation table that moves the
//! pointers. Every address is computed from the spec as the tables are written, and `offsets` reads the same layout, so a
//! change to the spec moves the tables and the offsets together. A stored pointer is added to `pointers` in `build`, which
//! gives it a fixup.
//!
//! The retax tests include this file and `program.rs` with `#[path]`, so `super::program` names the same file in both
//! test crates.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the builder writes into buffers that it sizes itself, so an index out of range or a sum that overflows is a bug in this file, and a spec that cannot be built fails the test with a panic"
)]

use std::collections::BTreeMap;

use super::program::{put, put_directory, put_section};

/// What a DLL exports, imports and does when it starts.
#[derive(Clone, Debug)]
pub struct LibrarySpec {
    /// The exports, in any order. Their ordinals are distinct and start at 1, which is the ordinal base. An ordinal that no
    /// export uses is a gap in the function table.
    pub exports: Vec<ExportSpec>,
    /// The libraries that the DLL imports from, in order, each with its imports in order. The imports are counted across all
    /// the libraries in this order, and `CallsImport` and `JumpsToImport` name an import by that flat index.
    pub imports: Vec<(String, Vec<ImportSpec>)>,
    /// What the entry point does.
    pub entry: EntrySpec,
    /// The per-thread data and the thread routines, or `None` for a DLL without a TLS directory.
    pub tls: Option<TlsSpec>,
    /// Whether the DLL has an exception table: one `RUNTIME_FUNCTION` that covers one stub, with a minimal unwind info.
    pub exceptions: bool,
}

/// The TLS directory of a DLL.
#[derive(Clone, Debug)]
pub struct TlsSpec {
    /// The bytes that each thread starts with. They are in the image, between the directory's start and end addresses.
    pub template: Vec<u8>,
    /// The thread routines, in order. Each is a stub: `ReturnsZero`, or `JumpsToImport`, which touches no register, so a
    /// stand-in that the slot holds receives the callback's three arguments. `EntrySpec::None` has no stub, so a callback
    /// that is `None` makes `library` panic.
    pub callbacks: Vec<EntrySpec>,
}

/// One export. `ordinal` is the export's ordinal.
#[derive(Clone, Debug)]
pub enum ExportSpec {
    /// A function that returns `value`: `mov eax, value; ret`. Without a name, only its ordinal exports it.
    Returns {
        name: Option<String>,
        ordinal: u16,
        value: u32,
    },
    /// A function that raises an illegal instruction exception: `ud2`.
    Faults { name: String, ordinal: u16 },
    /// A forwarder. Its RVA points at the text `target`, such as `Lib.Func`, inside the export directory.
    Forwarder {
        name: String,
        ordinal: u16,
        target: String,
    },
    /// A function that jumps through the address table slot of an import: `jmp [slot]`. A call to it returns what the
    /// imported function returns. `import` is the flat index of the import.
    CallsImport {
        name: String,
        ordinal: u16,
        import: usize,
    },
    /// A function slot whose RVA is 0, so the name points nowhere. It has no code.
    Empty { name: String, ordinal: u16 },
}

impl ExportSpec {
    fn ordinal(&self) -> u16 {
        match self {
            Self::Returns { ordinal, .. }
            | Self::Faults { ordinal, .. }
            | Self::Forwarder { ordinal, .. }
            | Self::CallsImport { ordinal, .. }
            | Self::Empty { ordinal, .. } => *ordinal,
        }
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Returns { name, .. } => name.as_deref(),
            Self::Faults { name, .. }
            | Self::Forwarder { name, .. }
            | Self::CallsImport { name, .. }
            | Self::Empty { name, .. } => Some(name.as_str()),
        }
    }
}

/// One import from a library: by name, or by ordinal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportSpec {
    Name(String),
    Ordinal(u16),
}

/// What the entry point of a DLL does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntrySpec {
    /// The DLL has no entry point: `AddressOfEntryPoint` is 0.
    None,
    /// `xor eax, eax; ret`. As a start routine it reports failure.
    ReturnsZero,
    /// `jmp [slot]` through the slot of the import with this flat index. It touches no register, so a stand-in that the
    /// slot holds receives the three arguments of the entry point in `rcx`, `rdx` and `r8`.
    JumpsToImport(usize),
}

/// The file offsets, in the bytes that `library` returns for the same spec, of the fields that tests patch.
#[derive(Clone, Copy, Debug)]
pub struct LibraryOffsets {
    /// `Machine`, a `u16`.
    pub machine: usize,
    /// `Characteristics` of the file header, a `u16`.
    pub characteristics: usize,
    /// The first base relocation entry, a `u16`: the type in its top four bits, then the offset in the page.
    pub relocation_entry: usize,
    /// The RVA of data directory 13, the delay-import table, a `u32`. It is 0, because the DLL has no delay imports.
    pub directory_13_rva: usize,
    /// The size of data directory 13, a `u32`.
    pub directory_13_size: usize,
    /// `AddressOfEntryPoint`, a `u32`.
    pub entry_point: usize,
    /// `ImageBase`, a `u64`.
    pub image_base: usize,
    /// `SizeOfImage`, a `u32`.
    pub size_of_image: usize,
    /// The RVA of data directory 9, the TLS directory, a `u32`. It is 0 if the spec has no TLS directory.
    pub directory_9_rva: usize,
    /// The size of data directory 9, a `u32`.
    pub directory_9_size: usize,
    /// The RVA of data directory 3, the exception table, a `u32`. It is 0 if the spec has no exception table.
    pub directory_3_rva: usize,
    /// The size of data directory 3, a `u32`.
    pub directory_3_size: usize,
    /// The fields of the TLS directory, if the spec has one.
    pub tls: Option<TlsOffsets>,
    /// The fields of the one `RUNTIME_FUNCTION`, if the spec has an exception table.
    pub exception: Option<ExceptionOffsets>,
}

/// The file offsets of the TLS directory's fields and of what they point to.
#[derive(Clone, Copy, Debug)]
pub struct TlsOffsets {
    /// `StartAddressOfRawData`, a `u64` address.
    pub start: usize,
    /// `EndAddressOfRawData`, a `u64` address.
    pub end: usize,
    /// `AddressOfIndex`, a `u64` address.
    pub index: usize,
    /// `AddressOfCallBacks`, a `u64` address.
    pub callbacks: usize,
    /// The first pointer in the array of callbacks, a `u64` address, or `None` if the spec has no callbacks.
    pub first_callback: Option<usize>,
    /// The first byte of the template.
    pub template: usize,
}

/// The file offsets of the fields of the `RUNTIME_FUNCTION`, each a `u32` RVA.
#[derive(Clone, Copy, Debug)]
pub struct ExceptionOffsets {
    /// `BeginAddress`.
    pub begin: usize,
    /// `EndAddress`.
    pub end: usize,
    /// `UnwindInfoAddress`.
    pub unwind_info: usize,
}

/// The bytes of the DLL that `spec` describes.
///
/// # Panics
///
/// Panics if the spec cannot be built: two exports share an ordinal or a name, an ordinal is 0, or a stub names an import
/// that the spec does not have.
pub fn library(spec: &LibrarySpec) -> Vec<u8> {
    build(spec).0
}

/// The file offsets of the fields that tests patch, in the bytes that `library(spec)` returns.
///
/// # Panics
///
/// Panics for the specs that `library` panics for.
pub fn offsets(spec: &LibrarySpec) -> LibraryOffsets {
    build(spec).1
}

/// The preferred base of the DLL.
const IMAGE_BASE: u64 = 0x1_8000_0000;
const SECTION_ALIGNMENT: u32 = 0x1000;
const FILE_ALIGNMENT: u32 = 0x200;
/// The headers take the first 0x200 bytes of the file and of the image.
const HEADERS_SIZE: u32 = 0x200;
/// `.text` is the first section, on the first page after the headers.
const TEXT_RVA: u32 = 0x1000;
/// Each stub has a cell of its own in `.text`, so every stub starts on a 16-byte boundary.
const STUB_CELL: u32 = 16;
/// The name that the export directory gives the DLL.
const DLL_NAME: &str = "library.dll";
/// Bit 63 of an import thunk: the import is by ordinal.
const ORDINAL_FLAG: u64 = 1 << 63;
/// `IMAGE_REL_BASED_DIR64`, the only fixup type that the loader applies.
const REL_BASED_DIR64: u16 = 10;
/// A relocation block covers one page of 4096 bytes.
const PAGE_SIZE: u32 = 0x1000;
/// The `PageRVA` and `SizeOfBlock` fields that start a relocation block.
const BLOCK_HEADER: u32 = 8;
/// The bytes of the export directory's own header.
const EXPORT_HEADER: u32 = 40;
/// The bytes of an `IMAGE_TLS_DIRECTORY64`.
const TLS_DIRECTORY_SIZE: u32 = 40;
/// The bytes of one `RUNTIME_FUNCTION`.
const RUNTIME_FUNCTION_SIZE: u32 = 12;
/// An unwind info with version 1, no flags, no prolog, no codes and no frame register.
const MINIMAL_UNWIND_INFO: [u8; 4] = [1, 0, 0, 0];

// The file offsets of the header fields that `LibraryOffsets` reports. The PE signature is at 0x40 and the COFF header
// follows it. The optional header starts at 0x58, its data directories start at 0xC8, and the section table at 0x148.
const MACHINE: usize = 0x44;
const CHARACTERISTICS: usize = 0x56;
const ENTRY_POINT: usize = 0x68;
const IMAGE_BASE_FIELD: usize = 0x70;
const SIZE_OF_IMAGE: usize = 0x90;
const DIRECTORY_3: usize = 0xC8 + 8 * 3;
const DIRECTORY_9: usize = 0xC8 + 8 * 9;
const DIRECTORY_13: usize = 0xC8 + 8 * 13;
const SECTION_TABLE: usize = 0x148;

/// The `u32` of a length in the DLL, which is far smaller than 4 GiB.
fn to_u32(len: usize) -> u32 {
    u32::try_from(len).expect("the DLL is smaller than 4 GiB")
}

/// The `usize` of an RVA or a file offset.
fn to_usize(value: u32) -> usize {
    usize::try_from(value).expect("a u32 fits in usize")
}

/// The machine code of one stub in `.text`.
enum Stub {
    /// `ret`. The first stub of every DLL: the stored pointer addresses it.
    Ret,
    /// `mov eax, value; ret`
    Returns(u32),
    /// `xor eax, eax; ret`
    ReturnsZero,
    /// `ud2`
    Faults,
    /// `jmp [rip+disp32]` through the slot of the import with this flat index.
    Jumps(usize),
}

impl Stub {
    /// The bytes of the stub at `rva`. `slots` holds the RVA of each import's slot, in flat order.
    fn bytes(&self, rva: u32, slots: &[u32]) -> Vec<u8> {
        match self {
            Self::Ret => vec![0xC3],
            Self::Returns(value) => {
                let mut code = vec![0xB8];
                code.extend(value.to_le_bytes());
                code.push(0xC3);
                code
            }
            Self::ReturnsZero => vec![0x31, 0xC0, 0xC3],
            Self::Faults => vec![0x0F, 0x0B],
            Self::Jumps(import) => {
                assert!(
                    *import < slots.len(),
                    "the spec has no import with index {import}"
                );
                // The displacement counts from the end of the six bytes of the instruction.
                let displacement = i64::from(slots[*import]) - i64::from(rva + 6);
                let mut code = vec![0xFF, 0x25];
                code.extend(
                    i32::try_from(displacement)
                        .expect("the slot is within 2 GiB of the stub")
                        .to_le_bytes(),
                );
                code
            }
        }
    }
}

/// The stubs of `.text`, one in each cell.
#[derive(Default)]
struct Text {
    stubs: Vec<Stub>,
}

impl Text {
    /// Adds `stub` after the others, and returns its RVA.
    fn add(&mut self, stub: Stub) -> u32 {
        let rva = TEXT_RVA + STUB_CELL * to_u32(self.stubs.len());
        self.stubs.push(stub);
        rva
    }

    /// The bytes that the stubs span in the image.
    fn span(&self) -> u32 {
        STUB_CELL * to_u32(self.stubs.len())
    }

    /// The bytes of the section. The unused bytes of a cell are `int3`.
    fn bytes(&self, slots: &[u32]) -> Vec<u8> {
        let mut bytes = vec![0xCC; to_usize(self.span())];
        for (index, stub) in self.stubs.iter().enumerate() {
            let cell = STUB_CELL * to_u32(index);
            put(
                &mut bytes,
                to_usize(cell),
                &stub.bytes(TEXT_RVA + cell, slots),
            );
        }
        bytes
    }
}

/// The bytes of `.rdata`, which starts at `rva`. Each item goes where the last one ended, and its RVA is returned so that
/// the items after it can name it.
struct Part {
    rva: u32,
    bytes: Vec<u8>,
}

impl Part {
    fn new(rva: u32) -> Self {
        Self {
            rva,
            bytes: Vec::new(),
        }
    }

    /// The RVA of the next byte.
    fn here(&self) -> u32 {
        self.rva + to_u32(self.bytes.len())
    }

    /// Pads with zero bytes until the next byte is a multiple of `alignment`.
    fn align(&mut self, alignment: u32) {
        while !self.here().is_multiple_of(alignment) {
            self.bytes.push(0);
        }
    }

    /// Appends `bytes`, and returns their RVA.
    fn push(&mut self, bytes: &[u8]) -> u32 {
        let rva = self.here();
        self.bytes.extend_from_slice(bytes);
        rva
    }

    /// Appends `len` zero bytes for `set` to fill in later, and returns their RVA.
    fn reserve(&mut self, len: u32) -> u32 {
        self.push(&vec![0; to_usize(len)])
    }

    /// Appends `text` and the NUL byte that ends it, and returns the RVA of the text.
    fn push_text(&mut self, text: &str) -> u32 {
        assert!(!text.contains('\0'), "the name {text:?} holds a NUL byte");
        let rva = self.push(text.as_bytes());
        self.bytes.push(0);
        rva
    }

    /// Overwrites bytes that were appended earlier, starting at `rva`.
    fn set(&mut self, rva: u32, bytes: &[u8]) {
        put(&mut self.bytes, to_usize(rva - self.rva), bytes);
    }
}

/// The RVA and the size of a data directory's table.
#[derive(Clone, Copy)]
struct Table {
    rva: u32,
    size: u32,
}

/// Where a section is: its RVA and span in the image, and its offset and size in the file.
struct Place {
    rva: u32,
    span: u32,
    offset: u32,
    raw_size: u32,
}

impl Place {
    /// The section of `span` bytes at `rva`, with its raw data at file offset `offset`. The raw data is padded to the file
    /// alignment.
    fn new(rva: u32, span: u32, offset: u32) -> Self {
        Self {
            rva,
            span,
            offset,
            raw_size: span.next_multiple_of(FILE_ALIGNMENT),
        }
    }

    /// `VirtualSize`, `VirtualAddress`, `SizeOfRawData` and `PointerToRawData`, in the order that `put_section` takes them.
    fn fields(&self) -> [u32; 4] {
        [self.span, self.rva, self.raw_size, self.offset]
    }
}

/// What the headers say about the DLL.
struct Layout {
    entry: u32,
    image_size: u32,
    text: Place,
    rdata: Place,
    exports: Table,
    imports: Table,
    relocations: Table,
    tls: Option<TlsWritten>,
    /// The RVA of the one `RUNTIME_FUNCTION`.
    exception: Option<u32>,
}

/// Where `write_tls` put the parts of the TLS directory, as RVAs in `.rdata`.
#[derive(Clone, Copy)]
struct TlsWritten {
    /// The directory itself. It is data directory 9's table.
    directory: u32,
    template: u32,
    /// The first pointer of the callbacks array, or `None` if the array holds only its terminator.
    first_callback: Option<u32>,
}

/// Where an export's function table entry points.
enum Target<'a> {
    /// A stub in `.text`, at this RVA.
    Code(u32),
    /// The text of a forwarder, which goes into the export directory.
    Forward(&'a str),
    /// No code: the function table entry is 0.
    Empty,
}

/// Refuses a spec that cannot be built.
fn check_spec(spec: &LibrarySpec) {
    let mut ordinals: Vec<u16> = spec.exports.iter().map(ExportSpec::ordinal).collect();
    ordinals.sort_unstable();
    assert!(
        ordinals.first().is_none_or(|&first| first >= 1),
        "an ordinal is 0, but the ordinal base is 1"
    );
    assert!(
        ordinals.windows(2).all(|pair| pair[0] != pair[1]),
        "two exports share an ordinal"
    );
    let mut names: Vec<&str> = spec.exports.iter().filter_map(ExportSpec::name).collect();
    names.sort_unstable();
    assert!(
        names.windows(2).all(|pair| pair[0] != pair[1]),
        "two exports share a name"
    );
    assert!(
        spec.tls
            .iter()
            .flat_map(|tls| &tls.callbacks)
            .all(|callback| *callback != EntrySpec::None),
        "a TLS callback is EntrySpec::None, which has no stub"
    );
}

/// The stub of a thread routine. `check_spec` has refused `EntrySpec::None`.
fn callback_stub(callback: EntrySpec) -> Stub {
    match callback {
        EntrySpec::ReturnsZero => Stub::ReturnsZero,
        EntrySpec::JumpsToImport(import) => Stub::Jumps(import),
        EntrySpec::None => unreachable!("check_spec refuses a callback without a stub"),
    }
}

/// The preferred address of `rva`.
fn absolute(rva: u32) -> u64 {
    IMAGE_BASE + u64::from(rva)
}

/// Writes the DLL, and finds the offsets of its patchable fields.
fn build(spec: &LibrarySpec) -> (Vec<u8>, LibraryOffsets) {
    check_spec(spec);
    // The stubs come first. A stub's size does not depend on `.rdata`, so the RVA of `.rdata` is known before its tables
    // are written. The bytes of the stubs are made last, when the slots of the imports have their RVAs.
    let mut text = Text::default();
    let anchor = text.add(Stub::Ret);
    let targets: Vec<Target<'_>> = spec
        .exports
        .iter()
        .map(|export| match export {
            ExportSpec::Returns { value, .. } => Target::Code(text.add(Stub::Returns(*value))),
            ExportSpec::Faults { .. } => Target::Code(text.add(Stub::Faults)),
            ExportSpec::CallsImport { import, .. } => Target::Code(text.add(Stub::Jumps(*import))),
            ExportSpec::Forwarder { target, .. } => Target::Forward(target),
            ExportSpec::Empty { .. } => Target::Empty,
        })
        .collect();
    let entry = match spec.entry {
        EntrySpec::None => 0,
        EntrySpec::ReturnsZero => text.add(Stub::ReturnsZero),
        EntrySpec::JumpsToImport(import) => text.add(Stub::Jumps(import)),
    };
    // The thread routines and the cell that the exception entry covers come after everything a DLL without them has, so
    // that such a DLL is laid out as it always was.
    let callbacks: Vec<u32> = spec
        .tls
        .iter()
        .flat_map(|tls| &tls.callbacks)
        .map(|callback| text.add(callback_stub(*callback)))
        .collect();
    let covered = spec.exceptions.then(|| text.add(Stub::Ret));

    let text_place = Place::new(TEXT_RVA, text.span(), HEADERS_SIZE);
    let rdata_rva = (TEXT_RVA + text.span()).next_multiple_of(SECTION_ALIGNMENT);
    let mut rdata = Part::new(rdata_rva);
    let (imports, slots) = write_imports(&mut rdata, &spec.imports);
    let exports = write_exports(&mut rdata, &spec.exports, &targets);
    // The stored pointer holds the preferred address of the first stub. Each stored address needs a fixup, so each one's
    // RVA goes in `pointers`, which the relocation table is made from.
    let mut pointers = Vec::new();
    rdata.align(8);
    pointers.push(rdata.push(&absolute(anchor).to_le_bytes()));
    let tls = spec
        .tls
        .as_ref()
        .map(|tls| write_tls(&mut rdata, tls, &callbacks, &mut pointers));
    let exception = covered.map(|begin| write_exception(&mut rdata, begin));
    let relocations = write_relocations(&mut rdata, &pointers);

    let rdata_place = Place::new(
        rdata_rva,
        to_u32(rdata.bytes.len()),
        text_place.offset + text_place.raw_size,
    );
    let layout = Layout {
        entry,
        image_size: (rdata_place.rva + rdata_place.span).next_multiple_of(SECTION_ALIGNMENT),
        text: text_place,
        rdata: rdata_place,
        exports,
        imports,
        relocations,
        tls,
        exception,
    };
    let mut file = vec![0; to_usize(layout.rdata.offset + layout.rdata.raw_size)];
    write_headers(&mut file, &layout);
    put(&mut file, to_usize(layout.text.offset), &text.bytes(&slots));
    put(&mut file, to_usize(layout.rdata.offset), &rdata.bytes);
    (file, offsets_in(&layout))
}

/// Writes the import tables. Each library gets its name, the hint and name of each import by name, a lookup table and an
/// address table, and then the descriptors follow. Returns the descriptor table, and the RVA of each import's slot in its
/// address table, in the order of `imports` and of each library's entries.
fn write_imports(rdata: &mut Part, imports: &[(String, Vec<ImportSpec>)]) -> (Table, Vec<u32>) {
    let mut slots = Vec::new();
    // Each descriptor: the lookup table, the time stamp, the forwarder chain, the name and the address table.
    let mut descriptors = Vec::new();
    for (library, entries) in imports {
        let name = rdata.push_text(library);
        let mut thunks = Vec::new();
        for entry in entries {
            thunks.push(match entry {
                ImportSpec::Name(import) => {
                    rdata.align(2);
                    let hint_name = rdata.push(&0u16.to_le_bytes());
                    rdata.push_text(import);
                    u64::from(hint_name)
                }
                ImportSpec::Ordinal(ordinal) => ORDINAL_FLAG | u64::from(*ordinal),
            });
        }
        // The lookup table and the address table start alike, and a zero thunk ends each. The loader writes the addresses
        // over the address table.
        thunks.push(0);
        let table: Vec<u8> = thunks
            .iter()
            .flat_map(|thunk| thunk.to_le_bytes())
            .collect();
        rdata.align(8);
        let lookup = rdata.push(&table);
        let address = rdata.push(&table);
        slots.extend((0..entries.len()).map(|index| address + 8 * to_u32(index)));
        descriptors.push([lookup, 0, 0, name, address]);
    }
    // The all-zero descriptor that ends the table.
    descriptors.push([0; 5]);
    rdata.align(4);
    let rva = rdata.here();
    for descriptor in descriptors {
        for field in descriptor {
            rdata.push(&field.to_le_bytes());
        }
    }
    (
        Table {
            rva,
            size: rdata.here() - rva,
        },
        slots,
    )
}

/// Writes the export directory and everything it points to, in one run: the header, the function table, the name table and
/// the name ordinal table, then the strings. The strings are the name of the DLL, the export names and the forwarder
/// texts. A forwarder's RVA must lie inside the directory, so the directory's size covers the run to the end of the
/// strings. `targets` has one entry for each export, in the same order.
fn write_exports(rdata: &mut Part, exports: &[ExportSpec], targets: &[Target<'_>]) -> Table {
    // The ordinal base is 1, so the function table is indexed by the ordinal less 1, and it is as long as the largest
    // ordinal.
    let functions = exports
        .iter()
        .map(ExportSpec::ordinal)
        .max()
        .map_or(0, u32::from);
    // The name table is sorted by name, which a binary search over it relies on. Each name comes with its function's index.
    let mut named: Vec<(&str, u32)> = exports
        .iter()
        .filter_map(|export| {
            export
                .name()
                .map(|name| (name, u32::from(export.ordinal()) - 1))
        })
        .collect();
    named.sort_unstable();
    let names = to_u32(named.len());

    rdata.align(4);
    let rva = rdata.reserve(EXPORT_HEADER);
    let function_table = rdata.reserve(4 * functions);
    let name_table = rdata.reserve(4 * names);
    let ordinal_table = rdata.reserve(2 * names);
    let library = rdata.push_text(DLL_NAME);
    for (index, (name, function)) in named.iter().enumerate() {
        let index = to_u32(index);
        let name_rva = rdata.push_text(name);
        rdata.set(name_table + 4 * index, &name_rva.to_le_bytes());
        let function = u16::try_from(*function).expect("a function index fits in 16 bits");
        rdata.set(ordinal_table + 2 * index, &function.to_le_bytes());
    }
    for (export, target) in exports.iter().zip(targets) {
        let function_rva = match target {
            Target::Code(code) => *code,
            Target::Forward(text) => rdata.push_text(text),
            Target::Empty => 0,
        };
        rdata.set(
            function_table + 4 * (u32::from(export.ordinal()) - 1),
            &function_rva.to_le_bytes(),
        );
    }
    // The header, now that every table and string has its RVA: the name of the DLL, the ordinal base, the two counts and
    // the three tables.
    for (field, value) in [
        (12, library),
        (16, 1),
        (20, functions),
        (24, names),
        (28, function_table),
        (32, name_table),
        (36, ordinal_table),
    ] {
        rdata.set(rva + field, &value.to_le_bytes());
    }
    Table {
        rva,
        size: rdata.here() - rva,
    }
}

/// Writes the per-thread data: the template, the index slot, the array of thread routines that ends in a zero, and then
/// the TLS directory, which names them by their addresses at the preferred base. Each address that is stored, the four in
/// the directory and one for each thread routine, has its RVA added to `pointers`. `callbacks` has the RVA of each thread
/// routine's stub, in order.
fn write_tls(
    rdata: &mut Part,
    tls: &TlsSpec,
    callbacks: &[u32],
    pointers: &mut Vec<u32>,
) -> TlsWritten {
    rdata.align(8);
    let template = rdata.push(&tls.template);
    let template_end = rdata.here();
    rdata.align(4);
    let index = rdata.reserve(4);
    rdata.align(8);
    let array = rdata.here();
    let mut first_callback = None;
    for &callback in callbacks {
        let at = rdata.push(&absolute(callback).to_le_bytes());
        first_callback.get_or_insert(at);
        pointers.push(at);
    }
    rdata.push(&0u64.to_le_bytes());
    let directory = rdata.reserve(TLS_DIRECTORY_SIZE);
    // The start and the end of the template, the index slot and the callbacks array. `SizeOfZeroFill` and
    // `Characteristics` stay 0.
    for (field, target) in [(0, template), (8, template_end), (16, index), (24, array)] {
        rdata.set(directory + field, &absolute(target).to_le_bytes());
        pointers.push(directory + field);
    }
    TlsWritten {
        directory,
        template,
        first_callback,
    }
}

/// Writes the exception table: an unwind info, and then the one `RUNTIME_FUNCTION` that covers the stub cell at `begin`.
/// Returns the RVA of the `RUNTIME_FUNCTION`. The unwind info is 4-aligned, as the loader requires.
fn write_exception(rdata: &mut Part, begin: u32) -> u32 {
    rdata.align(4);
    let unwind_info = rdata.push(&MINIMAL_UNWIND_INFO);
    let entry = rdata.here();
    for field in [begin, begin + STUB_CELL, unwind_info] {
        rdata.push(&field.to_le_bytes());
    }
    entry
}

/// Writes the base relocation table: a block for each page that holds a pointer, with a DIR64 fixup for each pointer, and
/// one padding entry (type 0) after an odd number of fixups, which keeps the block a multiple of 4 bytes long. `pointers`
/// has the RVA of each stored pointer.
fn write_relocations(rdata: &mut Part, pointers: &[u32]) -> Table {
    let mut pages: BTreeMap<u32, Vec<u16>> = BTreeMap::new();
    for rva in pointers {
        let offset = u16::try_from(rva % PAGE_SIZE).expect("an offset in a page fits in 12 bits");
        pages
            .entry(rva - rva % PAGE_SIZE)
            .or_default()
            .push((REL_BASED_DIR64 << 12) | offset);
    }
    rdata.align(4);
    let rva = rdata.here();
    for (page, mut entries) in pages {
        if !entries.len().is_multiple_of(2) {
            entries.push(0);
        }
        rdata.push(&page.to_le_bytes());
        rdata.push(&(BLOCK_HEADER + 2 * to_u32(entries.len())).to_le_bytes());
        for entry in entries {
            rdata.push(&entry.to_le_bytes());
        }
    }
    Table {
        rva,
        size: rdata.here() - rva,
    }
}

/// Writes the DOS header, the PE signature, the COFF header, the optional header with its data directories, and the two
/// section headers. The rest of the headers stays zero.
fn write_headers(file: &mut [u8], layout: &Layout) {
    // The DOS header and the PE signature.
    put(file, 0x00, b"MZ");
    put(file, 0x3C, &0x40u32.to_le_bytes());
    put(file, 0x40, b"PE\0\0");
    // The COFF header: x64, two sections, a 0xF0-byte optional header, and a DLL that is an executable image and large
    // address aware.
    put(file, MACHINE, &0x8664u16.to_le_bytes());
    put(file, 0x46, &2u16.to_le_bytes());
    put(file, 0x54, &0xF0u16.to_le_bytes());
    put(file, CHARACTERISTICS, &0x2022u16.to_le_bytes());
    // The optional header (PE32+) starts at 0x58.
    put(file, 0x58, &0x020Bu16.to_le_bytes());
    put(file, 0x5A, &[14]);
    put(file, 0x5C, &layout.text.raw_size.to_le_bytes()); // SizeOfCode
    put(file, 0x60, &layout.rdata.raw_size.to_le_bytes()); // SizeOfInitializedData
    put(file, ENTRY_POINT, &layout.entry.to_le_bytes());
    put(file, 0x6C, &layout.text.rva.to_le_bytes()); // BaseOfCode
    put(file, IMAGE_BASE_FIELD, &IMAGE_BASE.to_le_bytes());
    put(file, 0x78, &SECTION_ALIGNMENT.to_le_bytes());
    put(file, 0x7C, &FILE_ALIGNMENT.to_le_bytes());
    put(file, 0x80, &6u16.to_le_bytes()); // MajorOperatingSystemVersion
    put(file, 0x88, &6u16.to_le_bytes()); // MajorSubsystemVersion
    put(file, SIZE_OF_IMAGE, &layout.image_size.to_le_bytes());
    put(file, 0x94, &HEADERS_SIZE.to_le_bytes()); // SizeOfHeaders
    put(file, 0x9C, &3u16.to_le_bytes()); // Subsystem: console
    put(file, 0x9E, &0x0160u16.to_le_bytes()); // DllCharacteristics: high entropy, dynamic base, NX compatible
    put(file, 0xA0, &0x10_0000u64.to_le_bytes()); // SizeOfStackReserve
    put(file, 0xA8, &0x1000u64.to_le_bytes()); // SizeOfStackCommit
    put(file, 0xB0, &0x10_0000u64.to_le_bytes()); // SizeOfHeapReserve
    put(file, 0xB8, &0x1000u64.to_le_bytes()); // SizeOfHeapCommit
    put(file, 0xC4, &16u32.to_le_bytes()); // NumberOfRvaAndSizes
    // Directory 0 is the export table, 1 the import table, 3 the exception table, 5 the base relocation table and 9 the TLS
    // directory. A DLL without an exception table or per-thread data leaves 3 and 9 zero.
    put_directory(file, 0, layout.exports.rva, layout.exports.size);
    put_directory(file, 1, layout.imports.rva, layout.imports.size);
    if let Some(entry) = layout.exception {
        put_directory(file, 3, entry, RUNTIME_FUNCTION_SIZE);
    }
    put_directory(file, 5, layout.relocations.rva, layout.relocations.size);
    if let Some(tls) = &layout.tls {
        put_directory(file, 9, tls.directory, TLS_DIRECTORY_SIZE);
    }
    // The section headers: `.text` is code that executes and reads, and `.rdata` is initialized data that reads.
    put_section(
        file,
        SECTION_TABLE,
        ".text",
        layout.text.fields(),
        0x6000_0020,
    );
    put_section(
        file,
        SECTION_TABLE + 40,
        ".rdata",
        layout.rdata.fields(),
        0x4000_0040,
    );
}

/// The offsets of the fields that tests patch.
fn offsets_in(layout: &Layout) -> LibraryOffsets {
    // The first relocation entry follows the header of the first block.
    let relocation_entry =
        layout.rdata.offset + (layout.relocations.rva - layout.rdata.rva) + BLOCK_HEADER;
    // The file offset of an RVA in `.rdata`.
    let in_file = |rva: u32| to_usize(layout.rdata.offset + (rva - layout.rdata.rva));
    let tls = layout.tls.map(|tls| TlsOffsets {
        start: in_file(tls.directory),
        end: in_file(tls.directory + 8),
        index: in_file(tls.directory + 16),
        callbacks: in_file(tls.directory + 24),
        first_callback: tls.first_callback.map(in_file),
        template: in_file(tls.template),
    });
    let exception = layout.exception.map(|entry| ExceptionOffsets {
        begin: in_file(entry),
        end: in_file(entry + 4),
        unwind_info: in_file(entry + 8),
    });
    LibraryOffsets {
        directory_9_rva: DIRECTORY_9,
        directory_9_size: DIRECTORY_9 + 4,
        directory_3_rva: DIRECTORY_3,
        directory_3_size: DIRECTORY_3 + 4,
        tls,
        exception,
        machine: MACHINE,
        characteristics: CHARACTERISTICS,
        relocation_entry: to_usize(relocation_entry),
        directory_13_rva: DIRECTORY_13,
        directory_13_size: DIRECTORY_13 + 4,
        entry_point: ENTRY_POINT,
        image_base: IMAGE_BASE_FIELD,
        size_of_image: SIZE_OF_IMAGE,
    }
}
