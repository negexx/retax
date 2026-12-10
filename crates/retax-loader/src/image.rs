//! Lays out a program's sections in its memory, applies its base relocations, and plans the page protections
//! and the exception table. This is pure code over byte slices and parsed headers: nothing here reserves
//! memory, calls Windows or writes outside the slices it is given. The exception table is read from the laid-out
//! image, because that is what Windows reads, so `exception_table` takes the image that `layout` and `relocate`
//! produce.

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
/// The protections that count as readable for a table or an unwind info: read-only, read-write, and the two that also
/// execute. `PAGE_EXECUTE` alone and `PAGE_NOACCESS` do not count.
const READABLE: [u32; 4] = [
    PAGE_READONLY,
    PAGE_READWRITE,
    PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE,
];
/// The bytes of one `RUNTIME_FUNCTION`: its begin RVA, its end RVA and the RVA of its unwind info.
const RUNTIME_FUNCTION_LEN: u32 = 12;
/// The fixed four-byte header of an unwind info, which must lie inside the image.
const UNWIND_INFO_HEADER_LEN: u64 = 4;
/// The bytes of the exception handler address or termination handler address that follows the unwind codes.
const HANDLER_ADDRESS_LEN: u64 = 4;
/// The `Flags` bits of an unwind info, which are the high five bits of its first byte. `UNW_FLAG_EHANDLER` and
/// `UNW_FLAG_UHANDLER` put a handler address after the codes. `UNW_FLAG_CHAININFO` puts a `RUNTIME_FUNCTION` after the
/// codes. A header that sets the chain flag with a handler flag is refused, since both need the same bytes.
const UNW_FLAG_EHANDLER: u8 = 0x1;
const UNW_FLAG_UHANDLER: u8 = 0x2;
const UNW_FLAG_CHAININFO: u8 = 0x4;
/// The most chained entries that one exception table entry may follow. A longer chain, or one that loops, is refused.
const MAX_CHAIN_LINKS: usize = 32;
/// The unwind opcodes that the loader walks, from Microsoft's x64 unwind codes. `UWOP_EPILOG` (6) is walked in
/// version 2 only, where it takes one slot, and `UWOP_SPARE_CODE` (7) is not walked, so a code with it is refused as an
/// opcode that is not defined. `unwind_code_slots` gives each opcode its slots.
const UWOP_PUSH_NONVOL: u8 = 0;
const UWOP_ALLOC_LARGE: u8 = 1;
const UWOP_ALLOC_SMALL: u8 = 2;
const UWOP_SET_FPREG: u8 = 3;
const UWOP_SAVE_NONVOL: u8 = 4;
const UWOP_SAVE_NONVOL_FAR: u8 = 5;
const UWOP_EPILOG: u8 = 6;
const UWOP_SAVE_XMM128: u8 = 8;
const UWOP_SAVE_XMM128_FAR: u8 = 9;
const UWOP_PUSH_MACHFRAME: u8 = 10;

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

/// Finds the program's exception table, which Windows searches to unwind a frame. The table is read from `image`,
/// because Windows reads it from the laid-out image and not from the file. `image` must be the output of `layout` and
/// `relocate` for `pe`, plus the import slots and the TLS index that `load` writes after them. It must run after the
/// last write to the image and before page protections are applied, so that it checks the bytes Windows reads.
/// Returns the table's RVA and its entry count, the two values that `RtlAddFunctionTable` takes, or `None` if the
/// program has no table.
///
/// Each entry is checked, and so is its unwind info: the four-byte header and its version, the codes that the header
/// counts, and the handler address or chained entry that the header's flags announce. Each code is walked by the slots
/// that its opcode takes, which must add up to the count exactly. A handler address must be below `SizeOfImage`,
/// but the handler's own exception data after that address is not checked. A chain of chained entries is followed, up
/// to 32 of them: each chained entry's code range and its unwind info are checked the same way as the entry's own.
///
/// `plan` is the module's protection plan, from `protection_plan`. Windows reads the unwind infos once the pages have
/// these protections, so each header, its codes with their padding and the handler address or chained entry after them, of
/// every unwind info in a chain too, must lie in memory that the plan lets it read. The handler's own exception data is not
/// checked for this either. Whether the table itself can be read is `check_table_readable`'s check.
///
/// # Errors
///
/// Returns `OutOfBounds("image")` if `image` is not `SizeOfImage` bytes long. Returns `OutOfBounds("exception table")`
/// if the directory has an RVA of 0 with a size, or if the table, an entry's code range, an entry's unwind info, a
/// handler address or a chained entry does not lie inside `image`. The same error is returned for a code range that is
/// empty, reversed or past the end of the image, for a handler address that is not below `SizeOfImage`, and for a code
/// whose slots run past the count that its unwind info declares. Returns `Refused` if the directory's size is not a
/// multiple of 12, if the table's RVA is not a multiple of 4, if an unwind info's RVA is not a multiple of 4, if an
/// unwind info's version is not 1 or 2, if a code has an opcode that the loader does not know for its version or an
/// operation info that its opcode does not allow, if an unwind info has both a handler and a chained entry, if a chain
/// has more than 32 chained entries or comes back to an unwind info it already reached, if a byte of an unwind info's
/// header, codes with their padding, handler address or chained entry does not count as readable, or if the entries are not
/// sorted by begin address or two of them overlap. The loader refuses disorder because a lookup over the table would miss
/// entries.
///
/// A byte counts as readable only if a range of `plan` covers it with a protection that allows a read, so a byte that no
/// range covers, such as one in a page between or after the sections, does not. The ranges of `plan` must not overlap, as
/// `protection_plan` guarantees. Each part of an unwind info is checked for this before its bytes are used: the header
/// before the version and flag checks, the codes before the opcode checks, and the handler address or chained entry before
/// the handler address and chain checks. The alignment check and the checks against the image's end still come first. A
/// part that passes those and does not count as readable is refused for that, even if its bytes are malformed too.
pub fn exception_table(
    pe: &PeFile,
    image: &[u8],
    plan: &[Protection],
) -> Result<Option<(u32, u32)>, LoadError> {
    // The bounds are measured against the image's length, which must be `SizeOfImage`. A length that does not fit in
    // `u64` is refused too.
    let size = u64::try_from(image.len()).map_err(|_| LoadError::OutOfBounds("image"))?;
    if size != u64::from(pe.size_of_image) {
        return Err(LoadError::OutOfBounds("image"));
    }
    let Some(directory) = pe.data_directories.get(EXCEPTION_DIRECTORY).copied() else {
        return Ok(None);
    };
    // A directory with neither an RVA nor a size is absent.
    if directory.rva == 0 && directory.size == 0 {
        return Ok(None);
    }
    // The table cannot start at the DOS header, so a size with an RVA of 0 is outside the image.
    if directory.rva == 0 {
        return Err(LoadError::OutOfBounds("exception table"));
    }
    if !directory.size.is_multiple_of(RUNTIME_FUNCTION_LEN) {
        return Err(LoadError::Refused(
            "the exception table size is not a multiple of 12".to_string(),
        ));
    }
    let count = directory.size / RUNTIME_FUNCTION_LEN;
    if count == 0 {
        return Ok(None);
    }
    if !directory.rva.is_multiple_of(4) {
        return Err(LoadError::Refused(
            "the exception table is not aligned".to_string(),
        ));
    }
    let outside = || LoadError::OutOfBounds("exception table");
    let table =
        bytes_at(image, u64::from(directory.rva), u64::from(directory.size)).ok_or_else(outside)?;
    let entry_len = usize::try_from(RUNTIME_FUNCTION_LEN).map_err(|_| outside())?;
    let mut previous_end: Option<u32> = None;
    for bytes in table.chunks_exact(entry_len) {
        let function = runtime_function(bytes).ok_or_else(outside)?;
        check_code_range(&function, size)?;
        check_chain(image, size, plan, &function)?;
        // An entry that begins before the previous entry ends either overlaps it or is out of order, because
        // each entry's begin is below its end.
        if previous_end.is_some_and(|end| function.begin_rva < end) {
            return Err(LoadError::Refused(
                "the exception table is not sorted or its entries overlap".to_string(),
            ));
        }
        previous_end = Some(function.end_rva);
    }
    Ok(Some((directory.rva, count)))
}

/// Refuses an exception table that Windows cannot read. The table is the entries that the data directory lists, 12
/// bytes each, and each of its bytes inside the image must lie in a range of `plan` whose protection allows a read. A
/// part of the table past the end of the image is left to `exception_table`, which refuses it as out of bounds. The
/// table's location is in the data directory, so this can run before the helper DLL is loaded and before the image is
/// protected.
///
/// # Errors
///
/// Returns `Refused` if a byte of the table that lies inside the image is in memory whose protection does not allow a
/// read.
pub(crate) fn check_table_readable(pe: &PeFile, plan: &[Protection]) -> Result<(), LoadError> {
    let Some(directory) = pe.data_directories.get(EXCEPTION_DIRECTORY).copied() else {
        return Ok(());
    };
    let unreadable =
        || LoadError::Refused("the exception table is in memory that cannot be read".to_string());
    let count = directory.size / RUNTIME_FUNCTION_LEN;
    // A table whose end does not fit in 32 bits lies past the image, which `exception_table` refuses.
    let Some(end) = count
        .checked_mul(RUNTIME_FUNCTION_LEN)
        .and_then(|len| directory.rva.checked_add(len))
    else {
        return Ok(());
    };
    let end = end.min(pe.size_of_image);
    if is_readable(plan, u64::from(directory.rva), u64::from(end)) {
        Ok(())
    } else {
        Err(unreadable())
    }
}

/// Whether every byte of `[start, end)` counts as readable. A byte does only if a range of `plan` covers it with a
/// protection that allows a read. So a byte that no range covers does not, although `Reservation` commits it read-write and
/// `protect` leaves it so. The bytes may cross from one readable range into another. A range with `start >= end` is true.
pub(crate) fn is_readable(plan: &[Protection], start: u64, end: u64) -> bool {
    let mut at = start;
    while at < end {
        let covering = plan.iter().find(|range| {
            READABLE.contains(&range.flags)
                && at
                    .checked_sub(u64::from(range.rva))
                    .is_some_and(|offset| offset < u64::from(range.size))
        });
        let Some(range) = covering else {
            return false;
        };
        // `range` holds `at`, so its end is past `at`. The walk goes on from there.
        at = u64::from(range.rva).saturating_add(u64::from(range.size));
    }
    true
}

/// The `RUNTIME_FUNCTION` at the start of `bytes`: its begin RVA, its end RVA and the RVA of its unwind info.
fn runtime_function(bytes: &[u8]) -> Option<RuntimeFunction> {
    Some(RuntimeFunction {
        begin_rva: le_u32(bytes, 0)?,
        end_rva: le_u32(bytes, 4)?,
        unwind_info_rva: le_u32(bytes, 8)?,
    })
}

/// The little-endian `u32` at byte `at` of `bytes`, or `None` if its four bytes do not all lie inside `bytes`.
fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let raw = <[u8; 4]>::try_from(bytes.get(at..at.checked_add(4)?)?).ok()?;
    Some(u32::from_le_bytes(raw))
}

/// Checks that a `RUNTIME_FUNCTION`'s code range is not empty and ends inside an image of `size` bytes.
fn check_code_range(function: &RuntimeFunction, size: u64) -> Result<(), LoadError> {
    if function.begin_rva >= function.end_rva || u64::from(function.end_rva) > size {
        return Err(LoadError::OutOfBounds("exception table"));
    }
    Ok(())
}

/// Checks the chain that `function` starts: its unwind info, and each chained entry's code range and unwind info, in
/// turn, up to `MAX_CHAIN_LINKS` chained entries. The unwind info of `function` is the first one checked. A chain that
/// is longer, or that reaches the entry's own unwind info or one it already reached, is refused, so the walk ends.
///
/// # Errors
///
/// Returns the errors of `check_unwind_info` and `check_code_range` for each link. Returns `Refused` with
/// `the unwind info chain is too long or loops` if a link would be past `MAX_CHAIN_LINKS` or would reach an unwind info
/// the chain has already reached.
fn check_chain(
    image: &[u8],
    size: u64,
    plan: &[Protection],
    function: &RuntimeFunction,
) -> Result<(), LoadError> {
    // The unwind infos that the chain has reached so far. The entry's own is `function.unwind_info_rva`, which is not
    // listed, so a chain that reaches it is caught by its own test. `Vec::new` does not allocate, so an entry without a
    // chain costs nothing here.
    let mut reached: Vec<u32> = Vec::new();
    let mut rva = function.unwind_info_rva;
    while let Some(chained) = check_unwind_info(image, size, plan, rva)? {
        check_code_range(&chained, size)?;
        if reached.len() >= MAX_CHAIN_LINKS
            || chained.unwind_info_rva == function.unwind_info_rva
            || reached.contains(&chained.unwind_info_rva)
        {
            return Err(LoadError::Refused(
                "the unwind info chain is too long or loops".to_string(),
            ));
        }
        reached.push(chained.unwind_info_rva);
        rva = chained.unwind_info_rva;
    }
    Ok(())
}

/// Checks the unwind info at `rva` in an image of `size` bytes: its header and version, the codes that the header
/// counts, and the handler address or chained entry that its flags announce. Each of these is refused if `plan` does not
/// let Windows read it, before its bytes are used. A handler address must be below `size`, but the handler's own
/// exception data is not checked. Returns the chained entry if the flags set `UNW_FLAG_CHAININFO`, so that `check_chain`
/// can follow it, and `None` otherwise.
fn check_unwind_info(
    image: &[u8],
    size: u64,
    plan: &[Protection],
    rva: u32,
) -> Result<Option<RuntimeFunction>, LoadError> {
    if !rva.is_multiple_of(4) {
        return Err(LoadError::Refused(
            "the unwind info is not aligned".to_string(),
        ));
    }
    let outside = || LoadError::OutOfBounds("exception table");
    let unreadable =
        || LoadError::Refused("an unwind info is in memory that cannot be read".to_string());
    let header = bytes_at(image, u64::from(rva), UNWIND_INFO_HEADER_LEN).ok_or_else(outside)?;
    // The codes start after the header.
    let code_start = u64::from(rva)
        .checked_add(UNWIND_INFO_HEADER_LEN)
        .ok_or_else(outside)?;
    if !is_readable(plan, u64::from(rva), code_start) {
        return Err(unreadable());
    }
    let [first, _, codes, _] = <[u8; 4]>::try_from(header).map_err(|_| outside())?;
    // The version is in the low three bits of the first byte, and the flags are in the high five.
    let version = first & 0x07;
    if !matches!(version, 1 | 2) {
        return Err(LoadError::Refused(
            "an unwind info has an unsupported version".to_string(),
        ));
    }
    let flags = first >> 3;
    let has_handler = flags & (UNW_FLAG_EHANDLER | UNW_FLAG_UHANDLER) != 0;
    let has_chain = flags & UNW_FLAG_CHAININFO != 0;
    if has_handler && has_chain {
        return Err(LoadError::Refused(
            "the unwind info has both a handler and a chained entry".to_string(),
        ));
    }
    // Each code is two bytes, and the codes are padded to an even count. The handler address or chained entry
    // starts right after them.
    let code_bytes = u64::from(codes)
        .checked_next_multiple_of(2)
        .and_then(|slots| slots.checked_mul(2))
        .ok_or_else(outside)?;
    let tail = u64::from(rva)
        .checked_add(UNWIND_INFO_HEADER_LEN)
        .and_then(|at| at.checked_add(code_bytes))
        .ok_or_else(outside)?;
    // The codes end at `tail`, so they must lie inside the image even when nothing follows them.
    if tail > size {
        return Err(outside());
    }
    // The codes take `codes` slots from `code_start`, which the tail check has shown lie inside the image.
    let code_len = u64::from(codes).checked_mul(2).ok_or_else(outside)?;
    let unwind_codes = bytes_at(image, code_start, code_len).ok_or_else(outside)?;
    // The read runs to `tail`, so it covers the padding slot after an odd count of codes.
    if !is_readable(plan, code_start, tail) {
        return Err(unreadable());
    }
    check_unwind_codes(unwind_codes, codes, version)?;
    // What follows the codes: a chained entry, a handler address or nothing.
    let tail_len = if has_chain {
        u64::from(RUNTIME_FUNCTION_LEN)
    } else if has_handler {
        HANDLER_ADDRESS_LEN
    } else {
        return Ok(None);
    };
    let bytes = bytes_at(image, tail, tail_len).ok_or_else(outside)?;
    let tail_end = tail.checked_add(tail_len).ok_or_else(outside)?;
    if !is_readable(plan, tail, tail_end) {
        return Err(unreadable());
    }
    if has_chain {
        return Ok(Some(runtime_function(bytes).ok_or_else(outside)?));
    }
    if u64::from(le_u32(bytes, 0).ok_or_else(outside)?) >= size {
        return Err(outside());
    }
    Ok(None)
}

/// Walks the unwind codes that an unwind info's header counts. `codes` holds `count` slots, two bytes each, of an
/// unwind info of `version`. Each code takes the slots that its opcode gives it, and the walk must end when the count
/// is used up exactly. A code whose slots run past the count is out of bounds.
///
/// # Errors
///
/// Returns `Refused` for an opcode or an operation info that `unwind_code_slots` does not accept for `version`. Returns
/// `OutOfBounds("exception table")` if a code's slots run past the count.
fn check_unwind_codes(codes: &[u8], count: u8, version: u8) -> Result<(), LoadError> {
    let outside = || LoadError::OutOfBounds("exception table");
    let declared = usize::from(count);
    let mut walked = 0;
    let mut rest = codes;
    while walked < declared {
        // The first two bytes of what is left are the code: its offset in the prolog, then its opcode and info.
        let [_, op] = *rest.first_chunk::<2>().ok_or_else(outside)?;
        let slots = usize::from(unwind_code_slots(op, version)?);
        let next = walked.checked_add(slots).ok_or_else(outside)?;
        if next > declared {
            return Err(outside());
        }
        walked = next;
        // The operand slots follow the code, and the next code follows them.
        let len = slots.checked_mul(2).ok_or_else(outside)?;
        rest = rest.get(len..).ok_or_else(outside)?;
    }
    Ok(())
}

/// The number of two-byte slots that an unwind code takes: the code itself, and the operand slots after it. The low
/// nibble of `op` is the opcode and the high nibble is the operation info. `UWOP_EPILOG` takes one slot in version 2.
///
/// # Errors
///
/// Returns `Refused` if the opcode is not one the loader knows for `version`: 7 and 11 to 15 in both versions, and 6 in
/// version 2 only. Returns `Refused` if the opcode is `UWOP_ALLOC_LARGE` and its operation info is neither 0, for a
/// 16-bit size, nor 1, for a 32-bit size.
fn unwind_code_slots(op: u8, version: u8) -> Result<u8, LoadError> {
    let info = op >> 4;
    match op & 0x0F {
        UWOP_PUSH_NONVOL | UWOP_ALLOC_SMALL | UWOP_SET_FPREG | UWOP_PUSH_MACHFRAME => Ok(1),
        UWOP_EPILOG if version == 2 => Ok(1),
        UWOP_SAVE_NONVOL | UWOP_SAVE_XMM128 => Ok(2),
        UWOP_SAVE_NONVOL_FAR | UWOP_SAVE_XMM128_FAR => Ok(3),
        UWOP_ALLOC_LARGE => match info {
            0 => Ok(2),
            1 => Ok(3),
            _ => Err(LoadError::Refused(
                "an unwind code has operation info that its opcode does not allow".to_string(),
            )),
        },
        _ => Err(LoadError::Refused(
            "an unwind code has an unknown opcode".to_string(),
        )),
    }
}

/// The `len` bytes from `start`, or `None` if they do not all lie inside `image`.
fn bytes_at(image: &[u8], start: u64, len: u64) -> Option<&[u8]> {
    image.get(window(start, len)?)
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
