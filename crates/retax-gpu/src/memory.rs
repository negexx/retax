//! The console's setup of GPU memory. Windows manages the card's address tables itself, so retax changes nothing and
//! only checks that the program asks for nothing retax does not understand.

use std::ffi::c_void;

use windows::Win32::Foundation::S_OK;
use windows::core::HRESULT;

/// The size of the settings structure the program passes.
pub(crate) const SETTINGS_LEN: usize = 32;

/// Checks the settings: the second 32-bit field may hold anything, and every other byte must be zero.
pub(crate) fn check_settings(bytes: &[u8; SETTINGS_LEN]) -> Result<(), String> {
    let stray = bytes
        .iter()
        .enumerate()
        .find(|&(offset, &value)| value != 0 && !(4..8).contains(&offset));
    match stray {
        Some((offset, value)) => Err(format!(
            "D3D12ConfigureVirtualMemoryX: settings byte {offset} is {value:#x}, which retax does not understand"
        )),
        None => Ok(()),
    }
}

/// The console's `D3D12ConfigureVirtualMemoryX`. It writes nothing.
///
/// Source: observed: one argument, the address of a 32-byte structure; returns an `HRESULT`.
///
/// # Safety
///
/// `settings` must be null, or the address of `SETTINGS_LEN` initialized bytes that stay readable for the whole call,
/// with nothing writing to them during the call. A null address stops the program before anything is read.
pub(crate) unsafe extern "system" fn configure_virtual_memory(settings: *const c_void) -> HRESULT {
    if settings.is_null() {
        crate::stop::stop("D3D12ConfigureVirtualMemoryX was passed a null address");
    }
    // SAFETY: the caller gives `SETTINGS_LEN` initialized bytes at `settings` that stay readable for the whole call,
    // with nothing writing them during it. That is why the read is sound; the null check only keeps it off address 0.
    // Bytes need no alignment, which `read_unaligned` allows.
    let bytes = unsafe { settings.cast::<[u8; SETTINGS_LEN]>().read_unaligned() };
    if let Err(message) = check_settings(&bytes) {
        crate::stop::stop(&message);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::{S_OK, SETTINGS_LEN, check_settings, configure_virtual_memory};

    #[test]
    fn zero_settings_are_accepted() {
        assert_eq!(check_settings(&[0; SETTINGS_LEN]), Ok(()));
    }

    #[test]
    fn the_second_field_may_hold_anything() {
        let mut bytes = [0; SETTINGS_LEN];
        bytes[4..8].fill(0xFF);
        assert_eq!(check_settings(&bytes), Ok(()));
    }

    #[test]
    fn a_byte_outside_the_second_field_is_refused() {
        for offset in [0, 3, 8, 31] {
            let mut bytes = [0; SETTINGS_LEN];
            bytes[offset] = 0x01;
            assert_eq!(
                check_settings(&bytes),
                Err(format!(
                    "D3D12ConfigureVirtualMemoryX: settings byte {offset} is 0x1, which retax does not understand"
                ))
            );
        }
    }

    #[test]
    fn a_successful_call_changes_no_byte() {
        // Bytes 4 to 7 hold a value, and the 8 bytes after the structure hold another. The call must leave all of them.
        let mut memory = [0_u8; SETTINGS_LEN + 8];
        memory[4..8].fill(0xAB);
        memory[SETTINGS_LEN..].fill(0xCD);
        let before = memory;
        // SAFETY: `memory` holds the 32-byte structure and the 8 bytes after it, all initialized, and nothing writes them
        // during the call.
        let result = unsafe { configure_virtual_memory(memory.as_ptr().cast()) };
        assert_eq!(result, S_OK);
        assert_eq!(memory, before);
    }
}
