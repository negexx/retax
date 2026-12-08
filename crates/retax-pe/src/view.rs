//! Bounds-checked reads of the input, and the image layout that maps RVAs to file offsets.

use crate::error::PeError;
use crate::{MAX_NAME_LEN, MAX_TOTAL_NAME_BYTES, Section};

/// `base + delta`. Overflow reports `Truncated`, since no input can hold that offset.
pub(crate) fn add(base: u64, delta: u64, what: &'static str) -> Result<u64, PeError> {
    base.checked_add(delta)
        .ok_or(PeError::Truncated { what, offset: base })
}

/// Offset of record `index` in a table of `stride`-byte records that starts at `base`.
pub(crate) fn element(
    base: u64,
    index: u64,
    stride: u64,
    what: &'static str,
) -> Result<u64, PeError> {
    let delta = index
        .checked_mul(stride)
        .ok_or(PeError::Truncated { what, offset: base })?;
    add(base, delta, what)
}

/// The input bytes plus the layout needed to map RVAs. Every read is bounds-checked.
pub(crate) struct View<'a> {
    bytes: &'a [u8],
    sections: Vec<Section>,
    // Read by `va_to_rva`, which step 5 (TLS) uses.
    #[allow(dead_code)]
    image_base: u64,
    // Read by `map_rva`, which step 3 (imports) uses.
    #[allow(dead_code)]
    size_of_headers: u32,
    // Read by `name_at`, which step 3 (imports) uses.
    #[allow(dead_code)]
    name_bytes: u32,
}

impl<'a> View<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            sections: Vec::new(),
            image_base: 0,
            size_of_headers: 0,
            name_bytes: 0,
        }
    }

    pub(crate) fn set_layout(&mut self, image_base: u64, size_of_headers: u32) {
        self.image_base = image_base;
        self.size_of_headers = size_of_headers;
    }

    pub(crate) fn push_section(&mut self, section: Section) {
        self.sections.push(section);
    }

    pub(crate) fn into_sections(self) -> Vec<Section> {
        self.sections
    }

    /// The `len` bytes at file `offset`, or `Truncated` if they do not all lie inside the input.
    pub(crate) fn bytes_at(
        &self,
        offset: u64,
        len: u64,
        what: &'static str,
    ) -> Result<&'a [u8], PeError> {
        let truncated = || PeError::Truncated { what, offset };
        let end = offset.checked_add(len).ok_or_else(truncated)?;
        let start = usize::try_from(offset).map_err(|_| truncated())?;
        let end = usize::try_from(end).map_err(|_| truncated())?;
        let bytes: &'a [u8] = self.bytes;
        bytes.get(start..end).ok_or_else(truncated)
    }

    pub(crate) fn array<const N: usize>(
        &self,
        offset: u64,
        what: &'static str,
    ) -> Result<[u8; N], PeError> {
        let slice = self.bytes_at(offset, N as u64, what)?;
        slice
            .try_into()
            .map_err(|_| PeError::Truncated { what, offset })
    }

    pub(crate) fn u16_at(&self, offset: u64, what: &'static str) -> Result<u16, PeError> {
        Ok(u16::from_le_bytes(self.array::<2>(offset, what)?))
    }

    pub(crate) fn u32_at(&self, offset: u64, what: &'static str) -> Result<u32, PeError> {
        Ok(u32::from_le_bytes(self.array::<4>(offset, what)?))
    }

    pub(crate) fn u64_at(&self, offset: u64, what: &'static str) -> Result<u64, PeError> {
        Ok(u64::from_le_bytes(self.array::<8>(offset, what)?))
    }

    /// File offset of `rva`, and how many bytes are mapped from there.
    // Used from step 3 (imports) through `rva_to_offset` and `name_at`.
    #[allow(dead_code)]
    fn map_rva(&self, rva: u32) -> Option<(u64, u64)> {
        let rva = u64::from(rva);
        let headers = u64::from(self.size_of_headers);
        if rva < headers {
            return Some((rva, headers.checked_sub(rva)?));
        }
        self.sections.iter().find_map(|section| {
            let start = u64::from(section.virtual_address);
            let span = u64::from(section.virtual_size.max(section.raw_size));
            let end = start.checked_add(span)?;
            if rva < start || rva >= end {
                return None;
            }
            let delta = rva.checked_sub(start)?;
            let offset = u64::from(section.raw_offset).checked_add(delta)?;
            let mapped = u64::from(section.raw_size).checked_sub(delta)?;
            Some((offset, mapped))
        })
    }

    /// File offset of `len` bytes at `rva`. Errors if the range is not mapped, or if it lies past the input.
    // Used from step 3 (imports).
    #[allow(dead_code)]
    pub(crate) fn rva_to_offset(
        &self,
        rva: u32,
        len: u32,
        what: &'static str,
    ) -> Result<u64, PeError> {
        let out_of_bounds = || PeError::RvaOutOfBounds { what, rva };
        let (offset, mapped) = self.map_rva(rva).ok_or_else(out_of_bounds)?;
        if u64::from(len) > mapped {
            return Err(out_of_bounds());
        }
        self.bytes_at(offset, u64::from(len), what)?;
        Ok(offset)
    }

    /// RVA of virtual address `va`, which must lie at or above the image base and fit in 32 bits.
    // Used from step 5 (TLS).
    #[allow(dead_code)]
    pub(crate) fn va_to_rva(&self, va: u64, what: &'static str) -> Result<u32, PeError> {
        va.checked_sub(self.image_base)
            .and_then(|rva| u32::try_from(rva).ok())
            .ok_or(PeError::VaOutOfBounds { what, va })
    }

    /// The NUL-terminated name at `rva`: at most `MAX_NAME_LEN` bytes, all inside the mapped range.
    // Used from step 3 (imports).
    #[allow(dead_code)]
    pub(crate) fn name_at(&mut self, rva: u32, what: &'static str) -> Result<String, PeError> {
        let unterminated = || PeError::UnterminatedName { what, rva };
        let (offset, mapped) = self.map_rva(rva).ok_or_else(unterminated)?;
        let file_len = u64::try_from(self.bytes.len()).unwrap_or(u64::MAX);
        let file_left = file_len.checked_sub(offset).ok_or_else(unterminated)?;
        // One byte more than the name limit, so a NUL right after a full-length name is seen.
        let readable = mapped.min(file_left).min(u64::from(MAX_NAME_LEN) + 1);
        let window = self
            .bytes_at(offset, readable, what)
            .map_err(|_| unterminated())?;
        let terminator = window
            .iter()
            .position(|&byte| byte == 0)
            .ok_or_else(unterminated)?;
        let name = window.get(..terminator).ok_or_else(unterminated)?;
        let total = u32::try_from(name.len())
            .ok()
            .and_then(|len| self.name_bytes.checked_add(len))
            .filter(|&total| total <= MAX_TOTAL_NAME_BYTES)
            .ok_or(PeError::TooMany {
                what: "name bytes",
                limit: MAX_TOTAL_NAME_BYTES,
            })?;
        self.name_bytes = total;
        Ok(String::from_utf8_lossy(name).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x1_4000_0000;

    #[test]
    fn name_at_reads_name_up_to_nul() {
        let mut bytes = vec![0u8; 0x200];
        bytes[0x10..0x19].copy_from_slice(b"Exported\0");
        let mut view = View::new(&bytes);
        view.set_layout(BASE, 0x200);
        assert_eq!(
            view.name_at(0x10, "export name"),
            Ok("Exported".to_string())
        );
    }

    #[test]
    fn name_at_without_nul_is_unterminated() {
        let bytes = vec![b'a'; 0x200];
        let mut view = View::new(&bytes);
        view.set_layout(BASE, 0x200);
        assert_eq!(
            view.name_at(0x10, "export name"),
            Err(PeError::UnterminatedName {
                what: "export name",
                rva: 0x10,
            })
        );
    }

    #[test]
    fn name_of_max_name_len_is_accepted() {
        let len = MAX_NAME_LEN as usize;
        let mut bytes = vec![b'a'; 0x10 + len + 1];
        bytes[0x10 + len] = 0;
        let mut view = View::new(&bytes);
        view.set_layout(BASE, bytes.len() as u32);
        let name = view
            .name_at(0x10, "export name")
            .expect("name fits the limit");
        assert_eq!(name.len(), len);
    }

    #[test]
    fn name_longer_than_max_name_len_is_unterminated() {
        let len = MAX_NAME_LEN as usize + 1;
        let mut bytes = vec![b'a'; 0x10 + len + 1];
        bytes[0x10 + len] = 0;
        let mut view = View::new(&bytes);
        view.set_layout(BASE, bytes.len() as u32);
        assert_eq!(
            view.name_at(0x10, "export name"),
            Err(PeError::UnterminatedName {
                what: "export name",
                rva: 0x10,
            })
        );
    }

    #[test]
    fn name_at_over_total_name_limit_is_too_many() {
        let mut bytes = vec![0u8; 0x200];
        bytes[0x10..0x19].copy_from_slice(b"Exported\0");
        let mut view = View::new(&bytes);
        view.set_layout(BASE, 0x200);
        view.name_bytes = MAX_TOTAL_NAME_BYTES;
        assert_eq!(
            view.name_at(0x10, "export name"),
            Err(PeError::TooMany {
                what: "name bytes",
                limit: MAX_TOTAL_NAME_BYTES,
            })
        );
    }
}
