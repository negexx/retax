//! Stand-ins for the functions that a program imports and nothing answers. `MissingName` is one such import, with the
//! message that its stand-in prints when the program calls it, and `stub_bytes` gives the 16 bytes of the stand-in.

/// The number of bytes of one stand-in.
#[allow(dead_code, reason = "used from step 5")]
pub(crate) const STUB_LEN: usize = 16;

/// Where the `jmp` of a stand-in ends, counted from its start: the `mov` takes 5 bytes and the `jmp` takes 6. The
/// displacement of the `jmp` counts from here.
#[allow(dead_code, reason = "used from step 5")]
const JUMP_END: usize = 11;

/// An import that nothing answers, and that gets a stand-in: its library and symbol, and the module that imports it.
pub(crate) struct MissingName {
    /// The import name of the module that imports the function, escaped, or empty for the program.
    pub(crate) importer: String,
    /// The library and symbol, as `missing_line` writes them, such as `xmem.dll XMemVirtualQuery` or `k.dll ordinal 3`.
    pub(crate) line: String,
}

impl MissingName {
    /// The message that the stand-in prints when it is called: `the program called a missing function: {line}` for the
    /// program, and `{importer} called a missing function: {line}` for a DLL.
    pub(crate) fn message(&self) -> String {
        if self.importer.is_empty() {
            format!("the program called a missing function: {}", self.line)
        } else {
            format!("{} called a missing function: {}", self.importer, self.line)
        }
    }
}

/// How a load treats an import that nothing answers. With `stop_on_missing`, the import gets a stand-in, and a call to it
/// passes the stand-in's message to that function, which does not return. Without it, a program with such an import is
/// refused, as before.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadOptions {
    /// The function that a stand-in passes its message to when the program calls it. It does not return.
    pub stop_on_missing: Option<fn(&str) -> !>,
}

/// The 16 bytes of the stand-in at `stub_offset` in its block, for the import `index`: `mov ecx, index`, which gives
/// `missing_called` its first argument, then `jmp [rip + rel32]` to the 8-byte pointer at `pointer_offset`, then `int3`
/// padding. The displacement counts from the end of the `jmp`. Gives `None` if the displacement does not fit in 32 bits.
#[allow(dead_code, reason = "used from step 5")]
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

#[cfg(test)]
mod tests {
    use super::{MissingName, STUB_LEN, stub_bytes};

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
            importer: String::new(),
            line: "xmem.dll XMemVirtualQuery".to_string(),
        };
        assert_eq!(
            program.message(),
            "the program called a missing function: xmem.dll XMemVirtualQuery"
        );
        let dll = MissingName {
            importer: "mid.dll".to_string(),
            line: "x.dll ordinal 3".to_string(),
        };
        assert_eq!(
            dll.message(),
            "mid.dll called a missing function: x.dll ordinal 3"
        );
    }
}
