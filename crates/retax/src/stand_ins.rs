//! The stand-ins that answer a test program's imports. Each one returns a fixed value, so a program that calls it shows
//! that the call reached retax. They stand in for the real console libraries, which are not written yet.

use retax_loader::{StandIn, Symbol};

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

/// The stand-ins, one per import that the test programs use. The loader matches each library name without regard to
/// case.
pub fn table() -> Vec<StandIn> {
    vec![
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
    ]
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
        ];
        assert_eq!(table(), expected);
    }
}
