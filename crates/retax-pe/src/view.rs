//! Bounds-checked reads of the input, and the image layout that maps RVAs to file offsets.

use std::ffi::CStr;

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

/// The span of `section` in the image: `VirtualSize`, or `SizeOfRawData` when `VirtualSize` is zero. `layout` in
/// retax-loader uses the same rule.
fn span_of(section: &Section) -> u32 {
    if section.virtual_size == 0 {
        section.raw_size
    } else {
        section.virtual_size
    }
}

/// The input bytes plus the layout needed to map RVAs. Every read is bounds-checked.
pub(crate) struct View<'a> {
    bytes: &'a [u8],
    sections: Vec<Section>,
    image_base: u64,
    size_of_headers: u32,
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

    /// File offset of `rva`, and how many bytes are mapped from there. Only the first `min(SizeOfRawData, span)` bytes
    /// of a section come from the file, as `layout` in retax-loader copies them. The rest of its span is zero in the
    /// loaded image, so an RVA there maps to nothing.
    fn map_rva(&self, rva: u32) -> Option<(u64, u64)> {
        let rva = u64::from(rva);
        let headers = u64::from(self.size_of_headers);
        if rva < headers {
            return Some((rva, headers.checked_sub(rva)?));
        }
        // The first section whose span holds `rva` decides, even if it has no file bytes there.
        let section = self.sections.iter().find(|section| {
            let start = u64::from(section.virtual_address);
            let span = u64::from(span_of(section));
            (start..start.saturating_add(span)).contains(&rva)
        })?;
        let delta = rva.checked_sub(u64::from(section.virtual_address))?;
        let copied = u64::from(section.raw_size.min(span_of(section)));
        let mapped = copied.checked_sub(delta).filter(|&left| left > 0)?;
        let offset = u64::from(section.raw_offset).checked_add(delta)?;
        Some((offset, mapped))
    }

    /// File offset of `len` bytes at `rva`. Errors if the range is not mapped, or if it lies past the input.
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
    pub(crate) fn va_to_rva(&self, va: u64, what: &'static str) -> Result<u32, PeError> {
        va.checked_sub(self.image_base)
            .and_then(|rva| u32::try_from(rva).ok())
            .ok_or(PeError::VaOutOfBounds { what, va })
    }

    /// The NUL-terminated name at `rva`: at most `MAX_NAME_LEN` bytes, all inside the mapped range.
    pub(crate) fn name_at(&mut self, rva: u32, what: &'static str) -> Result<String, PeError> {
        let unterminated = || PeError::UnterminatedName { what, rva };
        let (offset, mapped) = self.map_rva(rva).ok_or_else(unterminated)?;
        // A usize always fits in a u64, so this cast cannot truncate.
        let file_left = (self.bytes.len() as u64)
            .checked_sub(offset)
            .ok_or_else(unterminated)?;
        // One byte more than the name limit, so a NUL right after a full-length name is seen.
        let readable = mapped.min(file_left).min(u64::from(MAX_NAME_LEN) + 1);
        // `readable` is at most `file_left`, so the window lies inside the input. Any error here is
        // a real one, and it is returned as such.
        let window = self.bytes_at(offset, readable, what)?;
        let raw = CStr::from_bytes_until_nul(window)
            .map_err(|_| unterminated())?
            .to_bytes();
        // Charge the stored length: each invalid byte is stored as 3 bytes of U+FFFD.
        let name = String::from_utf8_lossy(raw).into_owned();
        let total = u32::try_from(name.len())
            .ok()
            .and_then(|len| self.name_bytes.checked_add(len))
            .filter(|&total| total <= MAX_TOTAL_NAME_BYTES)
            .ok_or(PeError::TooMany {
                what: "name bytes",
                limit: MAX_TOTAL_NAME_BYTES,
            })?;
        self.name_bytes = total;
        Ok(name)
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
    fn name_starting_past_the_end_of_input_is_unterminated() {
        // The headers are declared 0x400 bytes long, but the input ends at 0x200.
        let bytes = vec![0u8; 0x200];
        let mut view = View::new(&bytes);
        view.set_layout(BASE, 0x400);
        assert_eq!(
            view.name_at(0x300, "export name"),
            Err(PeError::UnterminatedName {
                what: "export name",
                rva: 0x300,
            })
        );
    }

    #[test]
    fn name_of_max_name_len_is_accepted() {
        let len = MAX_NAME_LEN as usize;
        let mut bytes = vec![b'a'; 0x10 + len + 1];
        bytes[0x10 + len] = 0;
        let mut view = View::new(&bytes);
        view.set_layout(
            BASE,
            u32::try_from(bytes.len()).expect("test image fits in 32 bits"),
        );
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
        view.set_layout(
            BASE,
            u32::try_from(bytes.len()).expect("test image fits in 32 bits"),
        );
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

    #[test]
    fn name_at_charges_the_stored_length_not_the_raw_length() {
        // Each 0x80 byte is stored as the 3-byte U+FFFD, so a 4-byte raw name is stored as 12 bytes.
        let len: usize = 4;
        let mut bytes = vec![0x80u8; 0x10 + len + 1];
        bytes[0x10 + len] = 0;
        let mut view = View::new(&bytes);
        view.set_layout(
            BASE,
            u32::try_from(bytes.len()).expect("test image fits in 32 bits"),
        );
        // The raw length fits in what is left of the budget, but the stored length does not.
        view.name_bytes =
            MAX_TOTAL_NAME_BYTES - u32::try_from(len).expect("len is a small test length");
        assert_eq!(
            view.name_at(0x10, "export name"),
            Err(PeError::TooMany {
                what: "name bytes",
                limit: MAX_TOTAL_NAME_BYTES,
            })
        );
    }

    fn section(virtual_address: u32, virtual_size: u32, raw_offset: u32, raw_size: u32) -> Section {
        Section {
            name: ".text".to_string(),
            virtual_address,
            virtual_size,
            raw_offset,
            raw_size,
            characteristics: 0,
        }
    }

    fn view_with<'a>(bytes: &'a [u8], size_of_headers: u32, sections: &[Section]) -> View<'a> {
        let mut view = View::new(bytes);
        view.set_layout(BASE, size_of_headers);
        for section in sections {
            view.push_section(section.clone());
        }
        view
    }

    #[test]
    fn rva_past_first_sections_raw_data_is_not_mapped_by_a_later_section() {
        // Both sections hold RVAs 0x1000..0x2000. The first has raw data only up to 0x1200.
        let bytes = vec![0u8; 0x1800];
        let view = view_with(
            &bytes,
            0x200,
            &[
                section(0x1000, 0x1000, 0x400, 0x200),
                section(0x1000, 0x1000, 0x800, 0x1000),
            ],
        );
        assert_eq!(view.map_rva(0x1100), Some((0x500, 0x100)));
        assert_eq!(view.map_rva(0x1300), None);
        assert_eq!(
            view.rva_to_offset(0x1300, 1, "import"),
            Err(PeError::RvaOutOfBounds {
                what: "import",
                rva: 0x1300,
            })
        );
    }

    #[test]
    fn rva_at_last_header_byte_maps_into_the_headers() {
        let bytes = vec![0u8; 0x400];
        let view = view_with(&bytes, 0x200, &[section(0x200, 0x200, 0x200, 0x200)]);
        assert_eq!(view.map_rva(0x1ff), Some((0x1ff, 1)));
        assert_eq!(view.rva_to_offset(0x1ff, 1, "import"), Ok(0x1ff));
    }

    #[test]
    fn rva_at_size_of_headers_maps_through_the_section_that_starts_there() {
        let bytes = vec![0u8; 0x400];
        let view = view_with(&bytes, 0x200, &[section(0x200, 0x200, 0x200, 0x200)]);
        assert_eq!(view.map_rva(0x200), Some((0x200, 0x200)));
        assert_eq!(view.rva_to_offset(0x200, 1, "import"), Ok(0x200));
    }

    #[test]
    fn range_crossing_size_of_headers_is_out_of_bounds() {
        let bytes = vec![0u8; 0x400];
        let view = view_with(&bytes, 0x200, &[section(0x200, 0x200, 0x200, 0x200)]);
        assert_eq!(view.rva_to_offset(0x1fc, 4, "import"), Ok(0x1fc));
        assert_eq!(
            view.rva_to_offset(0x1fc, 8, "import"),
            Err(PeError::RvaOutOfBounds {
                what: "import",
                rva: 0x1fc,
            })
        );
    }

    #[test]
    fn range_ending_exactly_at_raw_size_is_mapped() {
        let bytes = vec![0u8; 0x400];
        let view = view_with(&bytes, 0x200, &[section(0x200, 0x200, 0x200, 0x200)]);
        assert_eq!(view.rva_to_offset(0x200, 0x200, "import"), Ok(0x200));
        assert_eq!(view.rva_to_offset(0x300, 0x100, "import"), Ok(0x300));
    }

    #[test]
    fn range_one_byte_past_raw_size_is_out_of_bounds() {
        let bytes = vec![0u8; 0x400];
        let view = view_with(&bytes, 0x200, &[section(0x200, 0x200, 0x200, 0x200)]);
        assert_eq!(
            view.rva_to_offset(0x200, 0x201, "import"),
            Err(PeError::RvaOutOfBounds {
                what: "import",
                rva: 0x200,
            })
        );
        assert_eq!(
            view.rva_to_offset(0x300, 0x101, "import"),
            Err(PeError::RvaOutOfBounds {
                what: "import",
                rva: 0x300,
            })
        );
    }

    #[test]
    fn rva_in_virtual_only_tail_is_out_of_bounds() {
        // Raw data covers RVAs 0x200..0x400. The virtual size extends the section to 0x600.
        let bytes = vec![0u8; 0x400];
        let view = view_with(&bytes, 0x200, &[section(0x200, 0x400, 0x200, 0x200)]);
        assert_eq!(
            view.rva_to_offset(0x400, 1, "import"),
            Err(PeError::RvaOutOfBounds {
                what: "import",
                rva: 0x400,
            })
        );
        assert_eq!(view.map_rva(0x500), None);
        assert_eq!(
            view.rva_to_offset(0x500, 1, "import"),
            Err(PeError::RvaOutOfBounds {
                what: "import",
                rva: 0x500,
            })
        );
    }

    #[test]
    fn rva_past_the_last_section_is_out_of_bounds() {
        let bytes = vec![0u8; 0x400];
        let view = view_with(&bytes, 0x200, &[section(0x200, 0x200, 0x200, 0x200)]);
        assert_eq!(view.map_rva(0x400), None);
        assert_eq!(view.map_rva(u32::MAX), None);
        assert_eq!(
            view.rva_to_offset(0x400, 1, "import"),
            Err(PeError::RvaOutOfBounds {
                what: "import",
                rva: 0x400,
            })
        );
    }

    #[test]
    fn mapped_range_past_end_of_input_is_truncated() {
        // The raw data runs from 0x300 to 0x500, but the input ends at 0x400.
        let bytes = vec![0u8; 0x400];
        let view = view_with(&bytes, 0x200, &[section(0x200, 0x200, 0x300, 0x200)]);
        assert_eq!(view.rva_to_offset(0x200, 0x100, "import"), Ok(0x300));
        assert_eq!(
            view.rva_to_offset(0x200, 0x200, "import"),
            Err(PeError::Truncated {
                what: "import",
                offset: 0x300,
            })
        );
        assert_eq!(
            view.rva_to_offset(0x300, 0x100, "import"),
            Err(PeError::Truncated {
                what: "import",
                offset: 0x400,
            })
        );
    }

    #[test]
    fn va_to_rva_maps_image_base_to_zero_and_rejects_below_it() {
        let view = view_with(&[], 0x200, &[]);
        assert_eq!(view.va_to_rva(BASE, "TLS callback"), Ok(0));
        assert_eq!(
            view.va_to_rva(BASE - 1, "TLS callback"),
            Err(PeError::VaOutOfBounds {
                what: "TLS callback",
                va: BASE - 1,
            })
        );
    }

    #[test]
    fn va_to_rva_accepts_32_bit_rvas_and_rejects_larger() {
        let view = view_with(&[], 0x200, &[]);
        assert_eq!(
            view.va_to_rva(BASE + 0xFFFF_FFFF, "TLS callback"),
            Ok(0xFFFF_FFFF)
        );
        assert_eq!(
            view.va_to_rva(BASE + 0x1_0000_0000, "TLS callback"),
            Err(PeError::VaOutOfBounds {
                what: "TLS callback",
                va: BASE + 0x1_0000_0000,
            })
        );
    }

    #[test]
    fn rva_past_virtual_size_in_raw_data_is_not_mapped() {
        // The virtual size covers RVAs 0x1000 to 0x11FF, and the raw data covers 0x1000 to 0x1FFF. `layout` copies
        // only the first 0x200 bytes of the raw data, so the RVAs after them map to nothing.
        let bytes = vec![0u8; 0x1400];
        let view = view_with(&bytes, 0x200, &[section(0x1000, 0x200, 0x400, 0x1000)]);
        assert_eq!(view.map_rva(0x11FF), Some((0x5FF, 1)));
        assert_eq!(view.map_rva(0x1200), None);
        assert_eq!(view.rva_to_offset(0x11F8, 8, "import"), Ok(0x5F8));
        assert_eq!(
            view.rva_to_offset(0x11FC, 8, "import"),
            Err(PeError::RvaOutOfBounds {
                what: "import",
                rva: 0x11FC,
            })
        );
    }

    #[test]
    fn zero_virtual_size_spans_the_raw_size() {
        // With VirtualSize 0, the span is the raw data, which covers RVAs 0x1000 to 0x11FF.
        let bytes = vec![0u8; 0x1000];
        let view = view_with(&bytes, 0x200, &[section(0x1000, 0, 0x400, 0x200)]);
        assert_eq!(view.map_rva(0x11FF), Some((0x5FF, 1)));
        assert_eq!(view.map_rva(0x1200), None);
    }
}
