//! The stand-ins that answer a test program's imports. The ones here return a fixed value, so a program that calls one
//! shows that the call reached retax. They stand in for the real console libraries, which are not written yet. The rows
//! of `xmem.dll`, of `VirtualFree` and of `DStorageGetFactory` are the exception: they are the functions of `retax-xmem`
//! and `retax-dstorage`, which do the real work. The graphics stand-ins come from `retax_gpu`, and the file stand-ins
//! from `retax_files`; `table` includes both.

use retax_loader::{StandIn, Symbol};
use retax_xmem::{
    virtual_free, x_mem_alloc, x_mem_alloc_default, x_mem_allocate_physical_pages, x_mem_free,
    x_mem_free_default, x_mem_free_physical_pages, x_mem_is_tools_mem_available,
    x_mem_map_physical_pages, x_mem_map_physical_pages_scatter, x_mem_transfer_memory,
    x_mem_virtual_alloc,
};

/// The stand-in for `XGameRuntimeInitialize`. It returns 0, the success value.
extern "system" fn game_runtime_initialize() -> u32 {
    0
}

/// The stand-in for `XSystemGetDeviceType`.
extern "system" fn device_type() -> u32 {
    0x7E57
}

/// The stand-in for ordinal 1 of `retax_synthetic_ordinals.dll`.
extern "system" fn ordinal_one() -> u32 {
    0x1001
}

/// The stand-in for ordinal 7 of `retax_synthetic_ordinals.dll`.
extern "system" fn ordinal_seven() -> u32 {
    0x1007
}

/// The stand-ins, one per import that the test programs use, and then the graphics and file ones. The loader matches
/// each library name without regard to case.
pub fn table() -> Vec<StandIn> {
    let mut table = vec![
        StandIn {
            library: "xgameruntime.dll",
            symbol: Symbol::Name("XGameRuntimeInitialize"),
            address: game_runtime_initialize as *const () as usize,
        },
        StandIn {
            library: "xgameruntime.dll",
            symbol: Symbol::Name("XSystemGetDeviceType"),
            address: device_type as *const () as usize,
        },
        StandIn {
            library: "retax_synthetic_ordinals.dll",
            symbol: Symbol::Ordinal(1),
            address: ordinal_one as *const () as usize,
        },
        StandIn {
            library: "retax_synthetic_ordinals.dll",
            symbol: Symbol::Ordinal(7),
            address: ordinal_seven as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemAlloc"),
            address: x_mem_alloc as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemFree"),
            address: x_mem_free as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemAllocDefault"),
            address: x_mem_alloc_default as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemFreeDefault"),
            address: x_mem_free_default as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemTransferMemory"),
            address: x_mem_transfer_memory as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemIsToolsMemAvailable"),
            address: x_mem_is_tools_mem_available as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemVirtualAlloc"),
            address: x_mem_virtual_alloc as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemAllocatePhysicalPages"),
            address: x_mem_allocate_physical_pages as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemFreePhysicalPages"),
            address: x_mem_free_physical_pages as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemMapPhysicalPages"),
            address: x_mem_map_physical_pages as *const () as usize,
        },
        StandIn {
            library: "xmem.dll",
            symbol: Symbol::Name("XMemMapPhysicalPagesScatter"),
            address: x_mem_map_physical_pages_scatter as *const () as usize,
        },
        StandIn {
            library: "kernel32.dll",
            symbol: Symbol::Name("VirtualFree"),
            address: virtual_free as *const () as usize,
        },
        StandIn {
            library: "api-ms-win-core-memory-l1-1-0.dll",
            symbol: Symbol::Name("VirtualFree"),
            address: virtual_free as *const () as usize,
        },
        StandIn {
            library: retax_dstorage::LIBRARY,
            symbol: Symbol::Name("DStorageGetFactory"),
            address: retax_dstorage::dstorage_get_factory as *const () as usize,
        },
    ];
    table.extend(graphics());
    table.extend(files());
    table
}

/// The graphics stand-ins, from `retax_gpu`, each under the library that a program imports it from.
fn graphics() -> impl Iterator<Item = StandIn> {
    retax_gpu::functions()
        .into_iter()
        .map(|(name, address)| StandIn {
            library: retax_gpu::LIBRARY,
            symbol: Symbol::Name(name),
            address,
        })
}

/// The file stand-ins, from `retax_files`, each under the library that a program imports it from.
fn files() -> impl Iterator<Item = StandIn> {
    retax_files::functions()
        .into_iter()
        .map(|(library, name, address)| StandIn {
            library,
            symbol: Symbol::Name(name),
            address,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_stand_in_returns_its_planned_value() {
        assert_eq!(game_runtime_initialize(), 0);
        assert_eq!(device_type(), 0x7E57);
        assert_eq!(ordinal_one(), 0x1001);
        assert_eq!(ordinal_seven(), 0x1007);
    }

    #[test]
    fn the_table_gives_each_import_its_own_stand_in() {
        let expected = [
            StandIn {
                library: "xgameruntime.dll",
                symbol: Symbol::Name("XGameRuntimeInitialize"),
                address: game_runtime_initialize as *const () as usize,
            },
            StandIn {
                library: "xgameruntime.dll",
                symbol: Symbol::Name("XSystemGetDeviceType"),
                address: device_type as *const () as usize,
            },
            StandIn {
                library: "retax_synthetic_ordinals.dll",
                symbol: Symbol::Ordinal(1),
                address: ordinal_one as *const () as usize,
            },
            StandIn {
                library: "retax_synthetic_ordinals.dll",
                symbol: Symbol::Ordinal(7),
                address: ordinal_seven as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemAlloc"),
                address: x_mem_alloc as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemFree"),
                address: x_mem_free as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemAllocDefault"),
                address: x_mem_alloc_default as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemFreeDefault"),
                address: x_mem_free_default as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemTransferMemory"),
                address: x_mem_transfer_memory as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemIsToolsMemAvailable"),
                address: x_mem_is_tools_mem_available as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemVirtualAlloc"),
                address: x_mem_virtual_alloc as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemAllocatePhysicalPages"),
                address: x_mem_allocate_physical_pages as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemFreePhysicalPages"),
                address: x_mem_free_physical_pages as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemMapPhysicalPages"),
                address: x_mem_map_physical_pages as *const () as usize,
            },
            StandIn {
                library: "xmem.dll",
                symbol: Symbol::Name("XMemMapPhysicalPagesScatter"),
                address: x_mem_map_physical_pages_scatter as *const () as usize,
            },
            StandIn {
                library: "kernel32.dll",
                symbol: Symbol::Name("VirtualFree"),
                address: virtual_free as *const () as usize,
            },
            StandIn {
                library: "api-ms-win-core-memory-l1-1-0.dll",
                symbol: Symbol::Name("VirtualFree"),
                address: virtual_free as *const () as usize,
            },
            StandIn {
                library: "XCRDAPI.dll",
                symbol: Symbol::Name("DStorageGetFactory"),
                address: retax_dstorage::dstorage_get_factory as *const () as usize,
            },
        ];
        assert_eq!(table()[..expected.len()], expected);
    }

    #[test]
    fn the_device_function_is_answered_from_the_console_library() {
        let stand_in = table()
            .into_iter()
            .find(|stand_in| stand_in.symbol == Symbol::Name("D3D12XboxCreateDevice"))
            .expect("the table has D3D12XboxCreateDevice");
        assert_eq!(stand_in.library, "d3d12_xs.dll");
    }

    #[test]
    fn the_memory_setup_function_is_answered_from_the_console_library() {
        let stand_in = table()
            .into_iter()
            .find(|stand_in| stand_in.symbol == Symbol::Name("D3D12ConfigureVirtualMemoryX"))
            .expect("the table has D3D12ConfigureVirtualMemoryX");
        assert_eq!(stand_in.library, "d3d12_xs.dll");
    }

    #[test]
    fn the_storage_factory_function_is_answered_from_the_console_library() {
        let stand_in = table()
            .into_iter()
            .find(|stand_in| stand_in.symbol == Symbol::Name("DStorageGetFactory"))
            .expect("the table has DStorageGetFactory");
        assert_eq!(stand_in.library, "XCRDAPI.dll");
        assert_eq!(
            stand_in.address,
            retax_dstorage::dstorage_get_factory as *const () as usize
        );
    }

    /// Each covered file function is answered once, at the address of its own function in `retax_files`. The 28 rows
    /// are the ten functions of `api-ms-win-core-file-l1-1-0.dll`, and `MoveFileExW` and `ReOpenFile` from
    /// `api-ms-win-core-file-l2-1-0.dll`, each also under `kernel32.dll`, and the four C runtime functions. The
    /// addresses are named here, not read from `retax_files::functions()`, which the table reads too, so a swapped
    /// address there fails this test.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one row per covered function, each address named"
    )]
    fn every_covered_file_function_is_answered_by_retax_files() {
        let expected: [(&'static str, &'static str, usize); 28] = [
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "CreateFileW",
                retax_files::create_file_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "CreateDirectoryW",
                retax_files::create_directory_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "DeleteFileW",
                retax_files::delete_file_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "FindFirstFileW",
                retax_files::find_first_file_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "GetDiskFreeSpaceExW",
                retax_files::get_disk_free_space_ex_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "GetFileAttributesA",
                retax_files::get_file_attributes_a as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "GetFileAttributesW",
                retax_files::get_file_attributes_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "GetFileAttributesExW",
                retax_files::get_file_attributes_ex_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "RemoveDirectoryW",
                retax_files::remove_directory_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l1-1-0.dll",
                "SetFileAttributesW",
                retax_files::set_file_attributes_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l2-1-0.dll",
                "MoveFileExW",
                retax_files::move_file_ex_w as *const () as usize,
            ),
            (
                "api-ms-win-core-file-l2-1-0.dll",
                "ReOpenFile",
                retax_files::re_open_file as *const () as usize,
            ),
            (
                "api-ms-win-crt-stdio-l1-1-0.dll",
                "fopen",
                retax_files::fopen as *const () as usize,
            ),
            (
                "api-ms-win-crt-stdio-l1-1-0.dll",
                "_wfopen",
                retax_files::wfopen as *const () as usize,
            ),
            (
                "api-ms-win-crt-filesystem-l1-1-0.dll",
                "_wstat64",
                retax_files::wstat64 as *const () as usize,
            ),
            (
                "api-ms-win-crt-filesystem-l1-1-0.dll",
                "remove",
                retax_files::remove as *const () as usize,
            ),
            (
                "kernel32.dll",
                "CreateFileW",
                retax_files::create_file_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "CreateDirectoryW",
                retax_files::create_directory_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "DeleteFileW",
                retax_files::delete_file_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "FindFirstFileW",
                retax_files::find_first_file_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "GetDiskFreeSpaceExW",
                retax_files::get_disk_free_space_ex_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "GetFileAttributesA",
                retax_files::get_file_attributes_a as *const () as usize,
            ),
            (
                "kernel32.dll",
                "GetFileAttributesW",
                retax_files::get_file_attributes_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "GetFileAttributesExW",
                retax_files::get_file_attributes_ex_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "RemoveDirectoryW",
                retax_files::remove_directory_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "SetFileAttributesW",
                retax_files::set_file_attributes_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "MoveFileExW",
                retax_files::move_file_ex_w as *const () as usize,
            ),
            (
                "kernel32.dll",
                "ReOpenFile",
                retax_files::re_open_file as *const () as usize,
            ),
        ];
        let all = table();
        assert_eq!(retax_files::functions().len(), expected.len());
        for (library, name, address) in expected {
            let answers: Vec<usize> = all
                .iter()
                .filter(|stand_in| {
                    stand_in.library == library && stand_in.symbol == Symbol::Name(name)
                })
                .map(|stand_in| stand_in.address)
                .collect();
            assert_eq!(
                answers.len(),
                1,
                "{library} {name} is answered {} times",
                answers.len()
            );
            assert_eq!(answers, [address], "{library} {name}");
        }
    }
}
