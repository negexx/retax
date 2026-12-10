//! Stand-ins for the functions that a program imports and nothing answers. `MissingName` is one such import, with the
//! message that its stand-in prints when the program calls it, and `stub_bytes` gives the 16 bytes of the stand-in.
//! `StubBlock` holds the stand-ins of one load in memory, and each of them jumps to `missing_called`.

use std::sync::{Arc, OnceLock};

use windows_sys::Win32::System::Memory::PAGE_EXECUTE_READ;

use crate::error::LoadError;
use crate::image::Protection;
use crate::memory::Reservation;

/// The number of bytes of one stand-in.
pub(crate) const STUB_LEN: usize = 16;

/// Where the `jmp` of a stand-in ends, counted from its start: the `mov` takes 5 bytes and the `jmp` takes 6. The
/// displacement of the `jmp` counts from here.
const JUMP_END: usize = 11;

/// An import that nothing answers, and that gets a stand-in: its library and symbol, and the module that imports it.
/// Within one importing module, the imports under one import descriptor share its library name, and the stand-ins of
/// the module share the module's name. Each keeps only its symbol. Each module resolves its own imports, so two
/// modules that import one library each keep their own copy of its name.
pub(crate) struct MissingName {
    /// The import name of the module that imports the function, escaped, or empty for the program.
    pub(crate) importer: Arc<str>,
    /// The library's name, escaped, such as `xmem.dll` or `k.dll`.
    pub(crate) library: Arc<str>,
    /// The symbol: the name, escaped, or `ordinal {n}`.
    pub(crate) symbol: String,
}

impl MissingName {
    /// The message that the stand-in prints when it is called: `the program called a missing function: {line}` for the
    /// program, and `{importer} called a missing function: {line}` for a DLL. The line is the library and the symbol,
    /// as `missing_line` writes them, such as `xmem.dll XMemVirtualQuery` or `k.dll ordinal 3`.
    pub(crate) fn message(&self) -> String {
        let line = format!("{} {}", self.library, self.symbol);
        if self.importer.is_empty() {
            format!("the program called a missing function: {line}")
        } else {
            format!("{} called a missing function: {line}", self.importer)
        }
    }
}

/// How a load differs from `load_with_libraries`, which is the default.
///
/// With `stop_on_missing`, an import that nothing answers gets a stand-in, and a call to it passes the stand-in's message
/// to that function, which does not return. Without it, a program with such an import is refused.
///
/// With `program_in_slot_zero`, the program's per-thread data is in slot 0, where an executable's is. That needs this
/// process's executable to be a host program that holds that data.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadOptions {
    /// The function that a stand-in passes its message to when the program calls it. It does not return.
    pub stop_on_missing: Option<fn(&str) -> !>,
    /// Whether the program is loaded at its preferred base, with 0 as its per-thread index and no helper DLL. The load
    /// is refused if the program's preferred base is not a multiple of 64 KiB or is not free. It is also refused if this
    /// process's executable does not hold the program's per-thread data in slot 0: the executable's headers cannot be
    /// read, it has no per-thread data, its per-thread data has a zero fill, Windows did not give it slot 0, or slot 0
    /// does not hold the program's data. DLLs beside the program keep their helper DLLs.
    pub program_in_slot_zero: bool,
}

/// The 16 bytes of the stand-in at `stub_offset` in its block, for the import `index`: `mov ecx, index`, which gives
/// `missing_called` its first argument, then `jmp [rip + rel32]` to the 8-byte pointer at `pointer_offset`, then `int3`
/// padding. The displacement counts from the end of the `jmp`. Gives `None` if the displacement does not fit in 32 bits.
pub(crate) fn stub_bytes(
    index: u32,
    stub_offset: usize,
    pointer_offset: usize,
) -> Option<[u8; STUB_LEN]> {
    let jump_end = stub_offset.checked_add(JUMP_END)?;
    let displacement = i64::try_from(pointer_offset)
        .ok()?
        .checked_sub(i64::try_from(jump_end).ok()?)?;
    let [i0, i1, i2, i3] = index.to_le_bytes();
    let [d0, d1, d2, d3] = i32::try_from(displacement).ok()?.to_le_bytes();
    Some([
        0xB9, i0, i1, i2, i3, 0xFF, 0x25, d0, d1, d2, d3, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC,
    ])
}

/// The memory of the stand-ins of one load. The first 16 bytes start with the address of `missing_called`, which every
/// stand-in jumps through, and the stand-in of import `index` follows at `16 * (index + 1)`. The memory is read-write
/// until `protect`, and is released if the block is dropped before that.
pub(crate) struct StubBlock {
    memory: Reservation,
    /// The bytes of the block.
    size: u32,
}

impl StubBlock {
    /// A block of `count` stand-ins, for the imports 0 to `count - 1`.
    ///
    /// # Errors
    ///
    /// Returns `Refused` if the block is too large for its stand-ins to be written, and `Windows` if Windows refuses the
    /// memory.
    pub(crate) fn new(count: usize) -> Result<Self, LoadError> {
        let too_large = || {
            LoadError::Refused(
                "the stand-ins for the missing functions do not fit in one block".to_string(),
            )
        };
        let len = count
            .checked_add(1)
            .and_then(|cells| cells.checked_mul(STUB_LEN))
            .ok_or_else(too_large)?;
        let size = u32::try_from(len).map_err(|_| too_large())?;
        let mut memory = Reservation::new(len)?;
        let (cells, _) = memory.bytes_mut().as_chunks_mut::<STUB_LEN>();
        let (head, stubs) = cells.split_first_mut().ok_or_else(too_large)?;
        let target = missing_called as *const () as usize as u64;
        *head.first_chunk_mut().ok_or_else(too_large)? = target.to_le_bytes();
        for (index, cell) in (0u32..).zip(stubs) {
            // The pointer is at offset 0 of the block.
            *cell = stub_offset(index)
                .and_then(|offset| stub_bytes(index, offset, 0))
                .ok_or_else(too_large)?;
        }
        Ok(Self { memory, size })
    }

    /// The address of the stand-in of the import `index`, or `None` if the block has no such stand-in.
    pub(crate) fn address(&self, index: u32) -> Option<u64> {
        let size = usize::try_from(self.size).ok()?;
        let offset = stub_offset(index).filter(|&offset| offset < size)?;
        u64::try_from(self.memory.address().checked_add(offset)?).ok()
    }

    /// Makes the block executable and no longer writable, and keeps it for the rest of the process. A failure releases it.
    ///
    /// # Errors
    ///
    /// Returns `Windows` if Windows refuses the protection or the flush of the instruction cache.
    pub(crate) fn protect(self) -> Result<(), LoadError> {
        let plan = [Protection {
            rva: 0,
            size: self.size,
            flags: PAGE_EXECUTE_READ,
        }];
        self.memory.protect(&plan).map(|_base| ())
    }
}

/// Where the stand-in of the import `index` starts in its block, after the 16 bytes that hold the pointer.
fn stub_offset(index: u32) -> Option<usize> {
    usize::try_from(index)
        .ok()?
        .checked_add(1)?
        .checked_mul(STUB_LEN)
}

// `StubBlock::new` gets one count per missing import, and a load has at most `MAX_TOTAL_IMPORTS` imports. Below 2^27
// stand-ins, every displacement fits in 32 bits and every block's size fits in a `u32`, so the refusals for those in
// `StubBlock::new` and `stub_bytes` are never reached.
const _: () = assert!(retax_pe::MAX_TOTAL_IMPORTS < 1 << 27);

/// The imports that have stand-ins, in stub order, and the function that their messages go to.
type Table = (Vec<MissingName>, fn(&str) -> !);

/// The table of the loaded program. The load that succeeds sets it, and a process holds one loaded program.
static MISSING: OnceLock<Table> = OnceLock::new();

/// Keeps what the stand-ins of the loaded program report: the message of `names[i]` goes to `stop` when stand-in `i` is
/// called. A second table would leave the first one in place, so the process aborts instead.
pub(crate) fn set_table(names: Vec<MissingName>, stop: fn(&str) -> !) {
    if MISSING.set((names, stop)).is_err() {
        std::process::abort();
    }
}

/// What every stand-in jumps to, with its index in `ecx`, which is where the first argument goes. The stand-in changes
/// neither the stack nor the return address, so this function is entered as if the program had called it.
extern "system" fn missing_called(index: u32) -> ! {
    if let Some((names, stop)) = MISSING.get()
        && let Some(name) = usize::try_from(index).ok().and_then(|i| names.get(i))
    {
        stop(&name.message());
    }
    // Only the code of a loaded program reaches a stand-in, and its load set the table, with a name for each stand-in.
    std::process::abort()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, PoisonError};

    use super::{MissingName, STUB_LEN, StubBlock, missing_called, stub_bytes};
    use crate::memory::RESERVING;

    #[test]
    fn a_block_holds_the_pointer_and_then_a_stand_in_for_each_import_in_order() {
        let _reserving = RESERVING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut block = StubBlock::new(2).expect("Windows reserves the block");
        let base = u64::try_from(block.memory.address()).expect("an address fits in 64 bits");
        assert_eq!(block.address(0), Some(base.wrapping_add(16)));
        assert_eq!(block.address(1), Some(base.wrapping_add(32)));
        assert_eq!(block.address(2), None, "the block has two stand-ins");

        let pointer = missing_called as *const () as usize as u64;
        let bytes = block.memory.bytes_mut();
        assert_eq!(bytes.len(), 48);
        assert_eq!(bytes[..8], pointer.to_le_bytes());
        assert_eq!(bytes[16..32], stub_bytes(0, 16, 0).expect("it fits"));
        assert_eq!(bytes[32..48], stub_bytes(1, 32, 0).expect("it fits"));
    }

    /// Whether the `jmp` of the stand-in at `stub_offset` reads the pointer at `pointer_offset`. The displacement of the
    /// jump counts from its end, which is 11 bytes into the stand-in, and the displacement is bytes 7 to 10 of the stand-in.
    fn jump_reaches(bytes: &[u8; STUB_LEN], stub_offset: usize, pointer_offset: usize) -> bool {
        let displacement = i32::from_le_bytes([bytes[7], bytes[8], bytes[9], bytes[10]]);
        let end = stub_offset
            .checked_add(11)
            .and_then(|end| i64::try_from(end).ok());
        let target = end.and_then(|end| end.checked_add(i64::from(displacement)));
        target == i64::try_from(pointer_offset).ok()
    }

    #[test]
    fn a_stand_in_puts_its_index_in_ecx_and_jumps_to_the_pointer_it_is_given() {
        // The first stand-in of a block starts at 16. The last stand-in of the largest table, index 1,048,575 of
        // 1,048,576, starts at 0x0100_0000.
        let first = stub_bytes(0, 16, 0).expect("the displacement fits");
        assert_eq!(
            first,
            [
                0xB9, 0, 0, 0, 0, 0xFF, 0x25, 0xE5, 0xFF, 0xFF, 0xFF, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC
            ]
        );
        assert!(jump_reaches(&first, 16, 0), "the jump reads the pointer");

        let last = stub_bytes(1_048_575, 0x0100_0000, 0).expect("the displacement fits");
        assert_eq!(
            last,
            [
                0xB9, 0xFF, 0xFF, 0x0F, 0x00, 0xFF, 0x25, 0xF5, 0xFF, 0xFF, 0xFE, 0xCC, 0xCC, 0xCC,
                0xCC, 0xCC
            ]
        );
        assert!(
            jump_reaches(&last, 0x0100_0000, 0),
            "the jump reads the pointer"
        );
    }

    #[test]
    fn a_displacement_that_does_not_fit_in_32_bits_gives_no_stand_in() {
        // A stand-in at 0x7FFF_FFF5 ends its jump at 0x8000_0000, so a displacement of -2^31 fits, and one at 0x7FFF_FFF6
        // does not.
        assert!(stub_bytes(0, 0x7FFF_FFF5, 0).is_some());
        assert!(stub_bytes(0, 0x7FFF_FFF6, 0).is_none());
        // A stand-in at 0 ends its jump at 11, so a pointer at 0x8000_000A is the largest displacement, 2^31 - 1, and
        // 0x8000_000B is one past it.
        assert!(stub_bytes(0, 0, 0x8000_000A).is_some());
        assert!(stub_bytes(0, 0, 0x8000_000B).is_none());
    }

    #[test]
    fn a_message_names_the_program_or_the_dll_that_imports_the_function() {
        let program = MissingName {
            importer: Arc::from(""),
            library: Arc::from("xmem.dll"),
            symbol: "XMemVirtualQuery".to_string(),
        };
        assert_eq!(
            program.message(),
            "the program called a missing function: xmem.dll XMemVirtualQuery"
        );
        let dll = MissingName {
            importer: Arc::from("mid.dll"),
            library: Arc::from("x.dll"),
            symbol: "ordinal 3".to_string(),
        };
        assert_eq!(
            dll.message(),
            "mid.dll called a missing function: x.dll ordinal 3"
        );
    }
}
