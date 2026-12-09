//! The base relocation directory: the fixups the loader applies when the image is not at its preferred base.

use crate::error::PeError;
use crate::view::{View, add, element};
use crate::{MAX_RELOCATIONS, PeFile};

/// Directory index of the base relocation table.
const BASE_RELOCATION_DIRECTORY: usize = 5;
/// The `PageRVA` and `SizeOfBlock` fields that start each block.
const BLOCK_HEADER_SIZE: u32 = 8;
const ENTRY_SIZE: u64 = 2;

/// A page's fixups. `page_rva` is the page they patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationBlock {
    pub page_rva: u32,
    pub entries: Vec<Relocation>,
}

/// One fixup: its type, and its offset within the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relocation {
    pub kind: u8,
    pub offset: u16,
}

/// Reads the base relocation directory, if the image has one. Blocks run back to back until the
/// directory size is used up. Each block takes at least its 8-byte header, so the number of blocks is
/// at most the directory size divided by 8. That size lies inside the input, which `rva_to_offset` checks.
pub(crate) fn read_relocations(
    pe: &PeFile,
    view: &View<'_>,
) -> Result<Vec<RelocationBlock>, PeError> {
    let Some(dir) = pe.dir(BASE_RELOCATION_DIRECTORY) else {
        return Ok(Vec::new());
    };
    let what = "base relocation block";
    let start = view.rva_to_offset(dir.rva, dir.size, "base relocation directory")?;
    let mut at = start;
    let mut remaining = u64::from(dir.size);
    let mut blocks = Vec::new();
    // The fixups kept so far, across all blocks. Padding is not counted.
    let mut kept: usize = 0;
    while remaining > 0 {
        if remaining < u64::from(BLOCK_HEADER_SIZE) {
            return Err(PeError::Malformed { what });
        }
        let page_rva = view.u32_at(at, what)?;
        let block_size = view.u32_at(add(at, 4, what)?, what)?;
        // A block holds its header, an even number of bytes, and no more than the directory has left.
        let entry_bytes = block_size
            .checked_sub(BLOCK_HEADER_SIZE)
            .filter(|_| block_size % 2 == 0 && u64::from(block_size) <= remaining)
            .ok_or(PeError::Malformed { what })?;
        let entries_at = add(at, u64::from(BLOCK_HEADER_SIZE), what)?;
        let mut entries = Vec::new();
        for index in 0..entry_bytes / 2 {
            let entry_at = element(entries_at, u64::from(index), ENTRY_SIZE, what)?;
            let entry = view.u16_at(entry_at, what)?;
            let kind = (entry >> 12) as u8;
            if kind == 0 {
                continue;
            }
            if kept >= MAX_RELOCATIONS as usize {
                return Err(PeError::TooMany {
                    what: "relocations",
                    limit: MAX_RELOCATIONS,
                });
            }
            // The limit check above keeps `kept` below MAX_RELOCATIONS, so this never saturates.
            kept = kept.saturating_add(1);
            entries.push(Relocation {
                kind,
                offset: entry & 0x0FFF,
            });
        }
        // A block with no fixups (only padding, or none at all) is not kept.
        if !entries.is_empty() {
            blocks.push(RelocationBlock { page_rva, entries });
        }
        remaining = remaining
            .checked_sub(u64::from(block_size))
            .ok_or(PeError::Malformed { what })?;
        at = add(at, u64::from(block_size), what)?;
    }
    Ok(blocks)
}
