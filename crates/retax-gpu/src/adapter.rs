//! Chooses the graphics adapter. retax uses only AMD cards, unless Windows' software device is asked for.

/// The PCI vendor ID of AMD.
pub const AMD_VENDOR_ID: u32 = 0x1002;

/// What retax says when there is no AMD card and the software device was not asked for.
pub const NO_AMD_CARD: &str = "no AMD graphics card was found; retax uses only AMD cards, or Windows' software device with --software-device";

/// The graphics device that retax creates.
#[derive(Clone, Copy)]
pub enum DeviceChoice {
    /// The first AMD graphics card that is not a software device.
    Amd,
    /// Windows' software Direct3D 12 device (WARP), used when `--software-device` is given.
    Software,
}

/// One graphics adapter, as Windows reports it.
pub struct AdapterInfo {
    /// The PCI vendor ID of the adapter's maker.
    pub vendor_id: u32,
    /// Whether the adapter is Windows' software device rather than a graphics card.
    pub software: bool,
}

/// The index of the first AMD adapter that is not a software device, if there is one.
#[must_use]
pub fn pick_amd(adapters: &[AdapterInfo]) -> Option<usize> {
    adapters
        .iter()
        .position(|adapter| adapter.vendor_id == AMD_VENDOR_ID && !adapter.software)
}

#[cfg(test)]
mod tests {
    use super::{AMD_VENDOR_ID, AdapterInfo, pick_amd};

    fn adapter(vendor_id: u32, software: bool) -> AdapterInfo {
        AdapterInfo {
            vendor_id,
            software,
        }
    }

    #[test]
    fn picks_the_first_hardware_amd_adapter() {
        let adapters = [
            adapter(0x10DE, false),
            adapter(AMD_VENDOR_ID, true),
            adapter(AMD_VENDOR_ID, false),
            adapter(AMD_VENDOR_ID, false),
        ];
        assert_eq!(pick_amd(&adapters), Some(2));
    }

    #[test]
    fn skips_other_vendors_and_software_adapters() {
        let adapters = [
            adapter(0x10DE, false),
            adapter(0x8086, false),
            adapter(0x1414, false),
            adapter(AMD_VENDOR_ID, true),
        ];
        assert_eq!(pick_amd(&adapters), None);
    }

    #[test]
    fn an_empty_list_has_no_amd_adapter() {
        assert_eq!(pick_amd(&[]), None);
    }
}
