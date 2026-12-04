//! Post-init GSP control layouts, selected independently from transport framing.
//! NVIDIA 620.85.02 ctrl2080internal.h / ctrl2080fifo.h are the R620 reference.
use super::ga10x_gsp::{rd32, span, Error, Result};
use super::gsp_rpc::GspAbiVersion;

pub const GR_CONTEXT_INFO_BYTES: usize = 0x680;
pub const GR_CONTEXT_COUNT: usize = 0x1a;
pub const GR_MAX_SUBCONTEXT_DATA: usize = 0x164;
pub const GR_PDB_PROPERTIES_BYTES: usize = 8;
pub const FIFO_PAGE_ENTRIES: u32 = 32;
pub const FIFO_MAX_DEVICES: u32 = 256;
pub const FIFO_ENTRIES_OFFSET: usize = 12;
pub const LOCKDOWN_NOTICE_BYTES: usize = 1;

pub fn decode_lockdown(bytes: &[u8]) -> Result<bool> {
    Ok(span(bytes, 0, LOCKDOWN_NOTICE_BYTES)?[0] != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlLayout {
    pub gr_info_bytes: usize,
    pub fifo_entry_bytes: usize,
}
impl ControlLayout {
    pub const fn for_abi(abi: GspAbiVersion) -> Self {
        match abi {
            GspAbiVersion::R580 => Self {
                gr_info_bytes: 0xe80,
                fifo_entry_bytes: 100,
            },
            // GR info has 63 entries/engine; FIFO engineData grew 16 -> 18.
            GspAbiVersion::R620 => Self {
                gr_info_bytes: 0xfc0,
                fifo_entry_bytes: 108,
            },
        }
    }
    pub const fn fifo_bytes(self) -> usize {
        FIFO_ENTRIES_OFFSET + FIFO_PAGE_ENTRIES as usize * self.fifo_entry_bytes
    }
    /// Validate a complete returned control before exposing any engine entry.
    pub fn fifo_page(self, bytes: &[u8]) -> Result<FifoPage<'_>> {
        span(bytes, 0, self.fifo_bytes())?;
        let base = rd32(bytes, 0)?;
        let count = rd32(bytes, 4)?;
        let more = bytes[8];
        if base >= FIFO_MAX_DEVICES
            || !base.is_multiple_of(FIFO_PAGE_ENTRIES)
            || count > FIFO_PAGE_ENTRIES
            || more > 1
            || (more != 0 && base + FIFO_PAGE_ENTRIES >= FIFO_MAX_DEVICES)
        {
            return Err(Error::BadLayout);
        }
        Ok(FifoPage {
            bytes,
            stride: self.fifo_entry_bytes,
            count,
            more: more != 0,
            next_base: base + FIFO_PAGE_ENTRIES,
        })
    }
}

pub struct FifoPage<'a> {
    bytes: &'a [u8],
    stride: usize,
    pub count: u32,
    pub more: bool,
    /// NVIDIA requires baseIndex to advance by a full page, even for short pages.
    pub next_base: u32,
}
impl FifoPage<'_> {
    pub fn engine_runlist(&self, index: u32) -> Result<(u32, u32)> {
        if index >= self.count {
            return Err(Error::BadLayout);
        }
        let off = FIFO_ENTRIES_OFFSET + self.stride * index as usize;
        Ok((rd32(self.bytes, off + 8)?, rd32(self.bytes, off + 12)?))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::super::ga10x_gsp::wr32;
    use super::*;
    use std::vec;

    #[test]
    fn selected_stride_keeps_second_engine_and_sparse_pagination() {
        for abi in [GspAbiVersion::R580, GspAbiVersion::R620] {
            let l = ControlLayout::for_abi(abi);
            let mut bytes = vec![0; l.fifo_bytes()];
            wr32(&mut bytes, 0, 64).unwrap();
            wr32(&mut bytes, 4, 2).unwrap();
            bytes[8] = 1;
            for (i, (engine, runlist)) in [(1, 3), (11, 7)].into_iter().enumerate() {
                let off = 12 + l.fifo_entry_bytes * i;
                wr32(&mut bytes, off + 8, engine).unwrap();
                wr32(&mut bytes, off + 12, runlist).unwrap();
            }
            let p = l.fifo_page(&bytes).unwrap();
            assert_eq!(p.engine_runlist(0), Ok((1, 3)));
            assert_eq!(p.engine_runlist(1), Ok((11, 7)));
            assert!(p.engine_runlist(2).is_err());
            assert!(p.more);
            assert_eq!(p.next_base, 96);
        }
    }

    #[test]
    fn malformed_pages_do_not_expose_partial_tables() {
        let l = ControlLayout::for_abi(GspAbiVersion::R620);
        let mut bytes = vec![0; l.fifo_bytes()];
        assert!(l.fifo_page(&bytes[..bytes.len() - 1]).is_err());
        for (off, value) in [(0, 1), (0, 256), (4, 33), (8, 2)] {
            wr32(&mut bytes, off, value).unwrap();
            assert!(l.fifo_page(&bytes).is_err());
            wr32(&mut bytes, off, 0).unwrap();
        }
        wr32(&mut bytes, 0, 224).unwrap();
        bytes[8] = 1;
        assert!(l.fifo_page(&bytes).is_err());
        bytes[8] = 0;
        assert!(l.fifo_page(&bytes).is_ok());
    }

    #[test]
    fn lockdown_is_one_nvbool_not_a_padded_word() {
        assert_eq!(decode_lockdown(&[1]), Ok(true));
        assert_eq!(decode_lockdown(&[0]), Ok(false));
        assert_eq!(decode_lockdown(&[0, 1, 1, 1]), Ok(false));
        assert!(decode_lockdown(&[]).is_err());
    }
}
