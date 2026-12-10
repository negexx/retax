#![forbid(unsafe_code)]
//! The checks on the values that the console memory functions receive, and the parsing of the bytes of a program's
//! allocation hooks export. This module makes no Windows calls.

use std::fmt;

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_LARGE_PAGES, MEM_RESERVE, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GRAPHICS_COHERENT, PAGE_GRAPHICS_EXECUTE,
    PAGE_GRAPHICS_EXECUTE_READ, PAGE_GRAPHICS_EXECUTE_READWRITE, PAGE_GRAPHICS_NOACCESS,
    PAGE_GRAPHICS_NOCACHE, PAGE_GRAPHICS_READONLY, PAGE_GRAPHICS_READWRITE, PAGE_GUARD,
    PAGE_NOACCESS, PAGE_NOCACHE, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOMBINE, PAGE_WRITECOPY,
};

use crate::{HOOKS_EXPORT, HOOKS_LEN};

/// `MEM_TOP_DOWN`. `windows-sys` gives it only under `Win32_System_SystemServices`, which this crate does not enable.
pub(crate) const MEM_TOP_DOWN: u32 = 0x0010_0000;
/// The console's `MEM_64K_PAGES`: `MEM_LARGE_PAGES` with `MEM_PHYSICAL` (`0x0040_0000`). A 64 KB request has both bits,
/// and a large-page request has `MEM_LARGE_PAGES` alone.
pub(crate) const MEM_64K_PAGES: u32 = MEM_LARGE_PAGES | 0x0040_0000;
/// The graphics access bits: the eight `PAGE_GRAPHICS_*` values of the Windows SDK, from `0x800` to `0x40000`. The
/// console accepts them, and they are never given to Windows.
pub(crate) const PAGE_GRAPHICS_BITS: u32 = PAGE_GRAPHICS_NOACCESS
    | PAGE_GRAPHICS_READONLY
    | PAGE_GRAPHICS_READWRITE
    | PAGE_GRAPHICS_EXECUTE
    | PAGE_GRAPHICS_EXECUTE_READ
    | PAGE_GRAPHICS_EXECUTE_READWRITE
    | PAGE_GRAPHICS_COHERENT
    | PAGE_GRAPHICS_NOCACHE;
/// The boundary that large-page memory starts on: 2 MB.
pub(crate) const LARGE_BOUNDARY: usize = 0x20_0000;
/// The `XMemVirtualAlloc` console options that are accepted and ignored. `0` is the value of an ordinary call.
pub(crate) const CONSOLE_FLAGS: [u32; 7] = [0, 0x3, 0x21, 0x23, 0x181, 0x183, 0x283];
/// The first arguments of `XMemAllocatePhysicalPages` that are accepted. Each gives 64 KB pages.
pub(crate) const PAGE_FLAGS: [u32; 4] = [MEM_64K_PAGES, 0x180, 0x280, 0x380];

/// A value this crate does not understand. The command prints it and ends the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    /// The console function, such as `XMemVirtualAlloc`.
    pub function: &'static str,
    /// The argument, such as `type`.
    pub argument: &'static str,
    /// The value that was passed.
    pub value: u64,
}

impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "xmem.dll {}: {} {:#x} is not understood",
            self.function, self.argument, self.value
        )
    }
}

/// The allocation hooks of a program: the functions that `XMemAlloc` and `XMemFree` call, in the program's code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocationHooks {
    /// The address of the allocate function.
    pub allocate: usize,
    /// The address of the free function.
    pub free: usize,
}

impl AllocationHooks {
    /// Parses the hooks export of a program from `bytes`, which holds the export's [`HOOKS_LEN`] bytes. `is_code` tells
    /// whether an address is in the program's own executable code. Two zero addresses mean the program has no hooks.
    ///
    /// # Errors
    ///
    /// Returns the reason the program is refused when `bytes` is shorter than [`HOOKS_LEN`], when exactly one
    /// address is zero, or when an address is not in the program's code.
    pub fn from_export(
        bytes: &[u8],
        is_code: impl Fn(usize) -> bool,
    ) -> Result<Option<Self>, String> {
        let (Some(allocate), Some(free)) = (word(bytes, 0), word(bytes, 8)) else {
            return Err(format!("{HOOKS_EXPORT} is shorter than {HOOKS_LEN} bytes"));
        };
        match (allocate, free) {
            (0, 0) => Ok(None),
            (0, _) | (_, 0) => Err(format!(
                "{HOOKS_EXPORT} holds only one of its two functions"
            )),
            _ => Ok(Some(Self {
                allocate: code_address(allocate, "allocate", &is_code)?,
                free: code_address(free, "free", &is_code)?,
            })),
        }
    }
}

/// The little-endian `u64` that starts `at` bytes into `bytes`, or `None` if fewer than eight bytes follow.
fn word(bytes: &[u8], at: usize) -> Option<u64> {
    let chunk = bytes.get(at..)?.get(..8)?;
    Some(u64::from_le_bytes(chunk.try_into().ok()?))
}

/// The address `value`, if it is in the program's code. `which` names the function in the refusal.
fn code_address(
    value: u64,
    which: &str,
    is_code: &impl Fn(usize) -> bool,
) -> Result<usize, String> {
    match usize::try_from(value) {
        Ok(address) if is_code(address) => Ok(address),
        _ => Err(format!(
            "the {which} function of {HOOKS_EXPORT} is not in the program's code"
        )),
    }
}

/// What an `XMemVirtualAlloc` request becomes, once its arguments are checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// A reservation of 64 KB pages, without commit, that physical pages can be mapped into.
    Mappable {
        /// Whether the reservation is top-down.
        top_down: bool,
        /// The protection of the pages mapped into the reservation.
        protect: u32,
    },
    /// An ordinary Windows allocation, with the allocation type and the protection to give Windows.
    Plain {
        /// The allocation type, without the console's 64 KB flag.
        windows_type: u32,
        /// The protection to give Windows, without the graphics access bits.
        windows_protect: u32,
    },
    /// A large-page allocation: normal pages on a 2 MB boundary, with the protection to give Windows.
    Large {
        /// The protection to give Windows, without the graphics access bits.
        windows_protect: u32,
    },
}

/// Checks the arguments of an `XMemVirtualAlloc` call and says what the call becomes. The type is checked first,
/// then the console flags, then the protection.
pub(crate) fn virtual_alloc_request(
    allocation_type: u32,
    console_flags: u32,
    protect: u32,
) -> Result<Request, Stop> {
    let refuse = |argument: &'static str, value: u32| Stop {
        function: "XMemVirtualAlloc",
        argument,
        value: u64::from(value),
    };
    let known_bits = MEM_COMMIT | MEM_RESERVE | MEM_TOP_DOWN | MEM_64K_PAGES;
    let pages = allocation_type & MEM_64K_PAGES;
    let large = pages == MEM_LARGE_PAGES;
    let reserve_or_commit = (allocation_type & (MEM_COMMIT | MEM_RESERVE)) != 0;
    let whole_pages = pages == 0 || pages == MEM_64K_PAGES;
    // The large page bit alone is a large-page request, and it must come with exactly reserve and commit.
    let accepted_type = if large {
        allocation_type == (MEM_COMMIT | MEM_RESERVE | MEM_LARGE_PAGES)
    } else {
        (allocation_type & !known_bits) == 0 && reserve_or_commit && whole_pages
    };
    if !accepted_type {
        return Err(refuse("type", allocation_type));
    }
    if !CONSOLE_FLAGS.contains(&console_flags) {
        return Err(refuse("flags", console_flags));
    }
    let base = protect & !(PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE | PAGE_GRAPHICS_BITS);
    if !matches!(
        base,
        PAGE_NOACCESS
            | PAGE_READONLY
            | PAGE_READWRITE
            | PAGE_WRITECOPY
            | PAGE_EXECUTE
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY
    ) {
        return Err(refuse("protect", protect));
    }
    let windows_protect = protect & !PAGE_GRAPHICS_BITS;
    if large {
        Ok(Request::Large { windows_protect })
    } else if pages == MEM_64K_PAGES && (allocation_type & MEM_COMMIT) == 0 {
        Ok(Request::Mappable {
            top_down: (allocation_type & MEM_TOP_DOWN) != 0,
            protect: map_protection(protect)?,
        })
    } else {
        Ok(Request::Plain {
            windows_type: allocation_type & !MEM_64K_PAGES,
            windows_protect,
        })
    }
}

/// The protection that the pages mapped into a reservation get, from the protection that `XMemVirtualAlloc` was given.
/// `PAGE_NOCACHE`, `PAGE_WRITECOMBINE` and the graphics access bits are removed. The `Stop` names `XMemVirtualAlloc`.
pub(crate) fn map_protection(protect: u32) -> Result<u32, Stop> {
    let base = protect & !(PAGE_NOCACHE | PAGE_WRITECOMBINE | PAGE_GRAPHICS_BITS);
    match base {
        PAGE_NOACCESS | PAGE_READONLY | PAGE_READWRITE => Ok(base),
        _ => Err(Stop {
            function: "XMemVirtualAlloc",
            argument: "protect",
            value: u64::from(protect),
        }),
    }
}

/// Checks the first argument of an `XMemAllocatePhysicalPages` call. The `Stop` names `XMemAllocatePhysicalPages`.
pub(crate) fn physical_pages_flags(flags: u32) -> Result<(), Stop> {
    if PAGE_FLAGS.contains(&flags) {
        Ok(())
    } else {
        Err(Stop {
            function: "XMemAllocatePhysicalPages",
            argument: "flags",
            value: u64::from(flags),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Windows bits that the console type does not understand: MEM_PHYSICAL, MEM_RESET, MEM_DECOMMIT and
    // MEM_RESERVE_PLACEHOLDER.
    const MEM_PHYSICAL: u32 = 0x0040_0000;
    const MEM_RESET: u32 = 0x0008_0000;
    const MEM_DECOMMIT: u32 = 0x0000_4000;
    const MEM_RESERVE_PLACEHOLDER: u32 = 0x0004_0000;

    /// The export's bytes: the allocate address, then the free address, each little-endian.
    fn export(allocate: u64, free: u64) -> Vec<u8> {
        let mut bytes = allocate.to_le_bytes().to_vec();
        bytes.extend_from_slice(&free.to_le_bytes());
        bytes
    }

    #[test]
    fn stop_message_names_the_function_argument_and_value() {
        let stop = Stop {
            function: "XMemVirtualAlloc",
            argument: "type",
            value: 0x80,
        };
        assert_eq!(
            stop.to_string(),
            "xmem.dll XMemVirtualAlloc: type 0x80 is not understood"
        );
    }

    #[test]
    fn accepted_types_become_plain_or_mappable_requests() {
        let cases = [
            (
                MEM_COMMIT,
                Request::Plain {
                    windows_type: MEM_COMMIT,
                    windows_protect: PAGE_READWRITE,
                },
            ),
            (
                MEM_RESERVE,
                Request::Plain {
                    windows_type: MEM_RESERVE,
                    windows_protect: PAGE_READWRITE,
                },
            ),
            (
                MEM_COMMIT | MEM_RESERVE,
                Request::Plain {
                    windows_type: MEM_COMMIT | MEM_RESERVE,
                    windows_protect: PAGE_READWRITE,
                },
            ),
            (
                MEM_RESERVE | MEM_TOP_DOWN,
                Request::Plain {
                    windows_type: MEM_RESERVE | MEM_TOP_DOWN,
                    windows_protect: PAGE_READWRITE,
                },
            ),
            // 64 KB pages with commit are an ordinary allocation, and the console flag is removed.
            (
                MEM_COMMIT | MEM_64K_PAGES,
                Request::Plain {
                    windows_type: MEM_COMMIT,
                    windows_protect: PAGE_READWRITE,
                },
            ),
            (
                MEM_COMMIT | MEM_RESERVE | MEM_64K_PAGES,
                Request::Plain {
                    windows_type: MEM_COMMIT | MEM_RESERVE,
                    windows_protect: PAGE_READWRITE,
                },
            ),
            (
                MEM_RESERVE | MEM_64K_PAGES,
                Request::Mappable {
                    top_down: false,
                    protect: PAGE_READWRITE,
                },
            ),
            (
                MEM_RESERVE | MEM_64K_PAGES | MEM_TOP_DOWN,
                Request::Mappable {
                    top_down: true,
                    protect: PAGE_READWRITE,
                },
            ),
        ];
        for (allocation_type, expected) in cases {
            assert_eq!(
                virtual_alloc_request(allocation_type, 0, PAGE_READWRITE),
                Ok(expected),
                "type {allocation_type:#x}"
            );
        }
    }

    #[test]
    fn refused_types_name_the_type_argument() {
        let cases = [
            0,
            MEM_64K_PAGES,
            MEM_RESERVE | MEM_LARGE_PAGES,
            MEM_RESERVE | MEM_PHYSICAL,
            MEM_RESERVE | MEM_RESET,
            MEM_COMMIT | MEM_DECOMMIT,
            MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
            MEM_RESERVE | 0x8000_0000,
        ];
        for allocation_type in cases {
            assert_eq!(
                virtual_alloc_request(allocation_type, 0, PAGE_READWRITE),
                Err(Stop {
                    function: "XMemVirtualAlloc",
                    argument: "type",
                    value: u64::from(allocation_type),
                }),
                "type {allocation_type:#x}"
            );
        }
    }

    #[test]
    fn console_flags_other_than_zero_are_refused() {
        assert_eq!(
            virtual_alloc_request(MEM_COMMIT, 1, PAGE_READWRITE),
            Err(Stop {
                function: "XMemVirtualAlloc",
                argument: "flags",
                value: 1
            })
        );
        assert_eq!(
            virtual_alloc_request(MEM_RESERVE, 0x8000_0000, PAGE_NOACCESS),
            Err(Stop {
                function: "XMemVirtualAlloc",
                argument: "flags",
                value: 0x8000_0000
            })
        );
    }

    #[test]
    fn a_protection_is_one_base_value_with_optional_modifiers() {
        let bases = [
            PAGE_NOACCESS,
            PAGE_READONLY,
            PAGE_READWRITE,
            PAGE_WRITECOPY,
            PAGE_EXECUTE,
            PAGE_EXECUTE_READ,
            PAGE_EXECUTE_READWRITE,
            PAGE_EXECUTE_WRITECOPY,
        ];
        let modifiers = [
            0,
            PAGE_GUARD,
            PAGE_NOCACHE,
            PAGE_WRITECOMBINE,
            PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE,
        ];
        for base in bases {
            for modifier in modifiers {
                let protect = base | modifier;
                assert_eq!(
                    virtual_alloc_request(MEM_COMMIT, 0, protect),
                    Ok(Request::Plain {
                        windows_type: MEM_COMMIT,
                        windows_protect: protect,
                    }),
                    "protect {protect:#x}"
                );
            }
        }
    }

    #[test]
    fn protections_that_are_not_one_base_value_name_the_protect_argument() {
        let cases = [
            0,
            PAGE_NOACCESS | PAGE_READONLY,
            PAGE_READWRITE | PAGE_EXECUTE,
            PAGE_GUARD,
            PAGE_NOCACHE | PAGE_WRITECOMBINE,
            0x0800,
            PAGE_READWRITE | 0x0008_0000,
            0x2000,
        ];
        for protect in cases {
            assert_eq!(
                virtual_alloc_request(MEM_COMMIT, 0, protect),
                Err(Stop {
                    function: "XMemVirtualAlloc",
                    argument: "protect",
                    value: u64::from(protect)
                }),
                "protect {protect:#x}"
            );
        }
    }

    #[test]
    fn a_mappable_request_keeps_its_protection_without_the_cache_modifiers() {
        let bases = [PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE];
        let modifiers = [
            0,
            PAGE_NOCACHE,
            PAGE_WRITECOMBINE,
            PAGE_NOCACHE | PAGE_WRITECOMBINE,
        ];
        for base in bases {
            for modifier in modifiers {
                let protect = base | modifier;
                assert_eq!(
                    virtual_alloc_request(MEM_RESERVE | MEM_64K_PAGES, 0, protect),
                    Ok(Request::Mappable {
                        top_down: false,
                        protect: base,
                    }),
                    "protect {protect:#x}"
                );
            }
        }
    }

    #[test]
    fn a_mappable_request_refuses_an_execute_protection_or_a_guard_page() {
        let cases = [
            PAGE_WRITECOPY,
            PAGE_EXECUTE,
            PAGE_EXECUTE_READ,
            PAGE_EXECUTE_READWRITE,
            PAGE_EXECUTE_WRITECOPY,
            PAGE_READWRITE | PAGE_GUARD,
        ];
        for protect in cases {
            assert_eq!(
                virtual_alloc_request(MEM_RESERVE | MEM_64K_PAGES, 0, protect),
                Err(Stop {
                    function: "XMemVirtualAlloc",
                    argument: "protect",
                    value: u64::from(protect)
                }),
                "protect {protect:#x}"
            );
        }
    }

    #[test]
    fn mapped_pages_take_no_access_read_only_or_read_write() {
        assert_eq!(map_protection(PAGE_NOACCESS), Ok(PAGE_NOACCESS));
        assert_eq!(map_protection(PAGE_READONLY), Ok(PAGE_READONLY));
        assert_eq!(map_protection(PAGE_READWRITE), Ok(PAGE_READWRITE));
        assert_eq!(
            map_protection(PAGE_READWRITE | PAGE_NOCACHE),
            Ok(PAGE_READWRITE)
        );
        assert_eq!(
            map_protection(PAGE_NOACCESS | PAGE_WRITECOMBINE),
            Ok(PAGE_NOACCESS)
        );
        assert_eq!(
            map_protection(PAGE_READONLY | PAGE_NOCACHE | PAGE_WRITECOMBINE),
            Ok(PAGE_READONLY)
        );
    }

    #[test]
    fn other_mapped_protections_name_the_protect_argument() {
        let cases = [
            0,
            PAGE_WRITECOPY,
            PAGE_EXECUTE,
            PAGE_EXECUTE_READ,
            PAGE_EXECUTE_READWRITE,
            PAGE_EXECUTE_WRITECOPY,
            PAGE_NOACCESS | PAGE_READONLY,
            PAGE_READWRITE | PAGE_GUARD,
            PAGE_NOACCESS | 0x0008_0000,
            0x0800,
        ];
        for protect in cases {
            assert_eq!(
                map_protection(protect),
                Err(Stop {
                    function: "XMemVirtualAlloc",
                    argument: "protect",
                    value: u64::from(protect)
                }),
                "protect {protect:#x}"
            );
        }
    }

    #[test]
    fn hooks_with_both_addresses_zero_mean_no_hooks() {
        assert_eq!(
            AllocationHooks::from_export(&export(0, 0), |_| false),
            Ok(None)
        );
    }

    #[test]
    fn hooks_with_exactly_one_zero_address_are_refused() {
        let refusal = "__XMemAllocationHooks__ holds only one of its two functions";
        assert_eq!(
            AllocationHooks::from_export(&export(0x1000, 0), |_| true),
            Err(refusal.to_string())
        );
        assert_eq!(
            AllocationHooks::from_export(&export(0, 0x2000), |_| true),
            Err(refusal.to_string())
        );
    }

    #[test]
    fn hooks_outside_the_program_code_are_refused_naming_the_function() {
        let allocate =
            "the allocate function of __XMemAllocationHooks__ is not in the program's code";
        let free = "the free function of __XMemAllocationHooks__ is not in the program's code";
        let bytes = export(0x1000, 0x2000);
        assert_eq!(
            AllocationHooks::from_export(&bytes, |_| false),
            Err(allocate.to_string())
        );
        assert_eq!(
            AllocationHooks::from_export(&bytes, |address| address == 0x2000),
            Err(allocate.to_string())
        );
        assert_eq!(
            AllocationHooks::from_export(&bytes, |address| address == 0x1000),
            Err(free.to_string())
        );
    }

    #[test]
    fn hooks_in_the_program_code_are_read_as_little_endian_addresses() {
        let bytes = export(0x1_4000_1000, 0x1_4000_2000);
        let in_program = |address: usize| (0x1_4000_0000..0x1_4001_0000).contains(&address);
        assert_eq!(
            AllocationHooks::from_export(&bytes, in_program),
            Ok(Some(AllocationHooks {
                allocate: 0x1_4000_1000,
                free: 0x1_4000_2000
            })),
        );
    }

    #[test]
    fn a_short_export_is_refused() {
        let refusal = "__XMemAllocationHooks__ is shorter than 16 bytes";
        let bytes = export(0x1000, 0x2000);
        assert_eq!(
            AllocationHooks::from_export(&bytes[..15], |_| true),
            Err(refusal.to_string())
        );
        assert_eq!(
            AllocationHooks::from_export(&[], |_| true),
            Err(refusal.to_string())
        );
    }

    /// The eight graphics access bits, as the Windows SDK names them.
    const GRAPHICS: [u32; 8] = [
        PAGE_GRAPHICS_NOACCESS,
        PAGE_GRAPHICS_READONLY,
        PAGE_GRAPHICS_READWRITE,
        PAGE_GRAPHICS_EXECUTE,
        PAGE_GRAPHICS_EXECUTE_READ,
        PAGE_GRAPHICS_EXECUTE_READWRITE,
        PAGE_GRAPHICS_COHERENT,
        PAGE_GRAPHICS_NOCACHE,
    ];

    #[test]
    fn the_graphics_access_bits_are_0x7f800() {
        assert_eq!(PAGE_GRAPHICS_BITS, 0x0007_F800);
    }

    #[test]
    fn listed_console_flags_are_accepted() {
        for flags in [0, 0x3, 0x21, 0x23, 0x181, 0x183, 0x283] {
            assert_eq!(
                virtual_alloc_request(MEM_COMMIT, flags, PAGE_READWRITE),
                Ok(Request::Plain {
                    windows_type: MEM_COMMIT,
                    windows_protect: PAGE_READWRITE,
                }),
                "flags {flags:#x}"
            );
        }
    }

    #[test]
    fn unlisted_console_flags_are_refused() {
        for flags in [0x1, 0x2, 0x22, 0x180, 0x383, 0x8000_0000] {
            assert_eq!(
                virtual_alloc_request(MEM_COMMIT, flags, PAGE_READWRITE),
                Err(Stop {
                    function: "XMemVirtualAlloc",
                    argument: "flags",
                    value: u64::from(flags),
                }),
                "flags {flags:#x}"
            );
        }
    }

    #[test]
    fn the_large_page_bit_needs_reserve_and_commit_together() {
        assert_eq!(
            virtual_alloc_request(
                MEM_COMMIT | MEM_RESERVE | MEM_LARGE_PAGES,
                0,
                PAGE_READWRITE
            ),
            Ok(Request::Large {
                windows_protect: PAGE_READWRITE,
            })
        );
        let refused = [
            MEM_RESERVE | MEM_LARGE_PAGES,
            MEM_COMMIT | MEM_LARGE_PAGES,
            MEM_COMMIT | MEM_RESERVE | MEM_LARGE_PAGES | MEM_TOP_DOWN,
            MEM_LARGE_PAGES,
        ];
        for allocation_type in refused {
            assert_eq!(
                virtual_alloc_request(allocation_type, 0, PAGE_READWRITE),
                Err(Stop {
                    function: "XMemVirtualAlloc",
                    argument: "type",
                    value: u64::from(allocation_type),
                }),
                "type {allocation_type:#x}"
            );
        }
    }

    #[test]
    fn graphics_bits_are_removed_from_an_accepted_protection() {
        for bit in GRAPHICS {
            let protect = PAGE_READWRITE | bit;
            assert_eq!(
                virtual_alloc_request(MEM_COMMIT, 0, protect),
                Ok(Request::Plain {
                    windows_type: MEM_COMMIT,
                    windows_protect: PAGE_READWRITE,
                }),
                "protect {protect:#x}"
            );
            let guarded = PAGE_READONLY | PAGE_GUARD | bit;
            assert_eq!(
                virtual_alloc_request(MEM_COMMIT, 0, guarded),
                Ok(Request::Plain {
                    windows_type: MEM_COMMIT,
                    windows_protect: PAGE_READONLY | PAGE_GUARD,
                }),
                "protect {guarded:#x}"
            );
        }
    }

    #[test]
    fn graphics_bits_alone_are_refused() {
        for bit in GRAPHICS {
            assert_eq!(
                virtual_alloc_request(MEM_COMMIT, 0, bit),
                Err(Stop {
                    function: "XMemVirtualAlloc",
                    argument: "protect",
                    value: u64::from(bit),
                }),
                "protect {bit:#x}"
            );
        }
    }

    #[test]
    fn a_mappable_protection_drops_graphics_bits() {
        for bit in GRAPHICS {
            let protect = PAGE_READWRITE | bit;
            assert_eq!(
                virtual_alloc_request(MEM_RESERVE | MEM_64K_PAGES, 0, protect),
                Ok(Request::Mappable {
                    top_down: false,
                    protect: PAGE_READWRITE,
                }),
                "protect {protect:#x}"
            );
            let mapped = PAGE_NOACCESS | bit;
            assert_eq!(
                map_protection(mapped),
                Ok(PAGE_NOACCESS),
                "protect {mapped:#x}"
            );
        }
    }

    #[test]
    fn physical_page_flags_are_the_listed_four() {
        for flags in [MEM_64K_PAGES, 0x180, 0x280, 0x380] {
            assert_eq!(physical_pages_flags(flags), Ok(()), "flags {flags:#x}");
        }
        for flags in [0, MEM_PHYSICAL, 0x480, 0x181] {
            assert_eq!(
                physical_pages_flags(flags),
                Err(Stop {
                    function: "XMemAllocatePhysicalPages",
                    argument: "flags",
                    value: u64::from(flags),
                }),
                "flags {flags:#x}"
            );
        }
    }
}
