//! NV_CHANNEL_ALLOC_PARAMS: caller layout and firmware layout are independent.
//! R620 offsets come from the pinned 620.85.02 alloc/alloc_channel.h.
use super::ga10x_gsp::{copy, rd32, span, span_mut, wr32, zero, Error, Result};
use super::gsp_rpc::GspAbiVersion;

pub const LEGACY_BYTES: usize = 368;
pub const R620_BYTES: usize = 376;

pub const fn is_gsp_channel_class(class: u32) -> bool {
    matches!(class, 0xc46f | 0xc56f | 0xc86f | 0xc96f | 0xca6f)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelLayout {
    pub bytes: usize,
    pub userd_handle: usize,
    pub userd_offset: usize,
    pub engine: usize,
    pub cid: usize,
    pub instance: usize,
    pub userd: usize,
    pub ramfc: usize,
    pub method: usize,
    pub physical_group: usize,
    pub internal_flags: usize,
    pub error: usize,
    pub ecc_error: usize,
    pub process: usize,
}
impl ChannelLayout {
    pub const fn for_abi(abi: GspAbiVersion) -> Self {
        let newer = matches!(abi, GspAbiVersion::R620);
        let delta = if newer { 8 } else { 0 };
        Self {
            bytes: LEGACY_BYTES + delta,
            userd_handle: if newer { 0x24 } else { 0x20 },
            userd_offset: 0x40 + delta,
            engine: 0x80 + delta,
            cid: 0x84 + delta,
            instance: 0x90 + delta,
            userd: 0xa8 + delta,
            ramfc: 0xc0 + delta,
            method: 0xd8 + delta,
            physical_group: 0xf0 + delta,
            internal_flags: 0xf4 + delta,
            error: 0xf8 + delta,
            ecc_error: 0x110 + delta,
            process: 0x128 + delta,
        }
    }

    pub fn from_size(bytes: usize) -> Result<Self> {
        match bytes {
            LEGACY_BYTES => Ok(Self::for_abi(GspAbiVersion::R580)),
            R620_BYTES => Ok(Self::for_abi(GspAbiVersion::R620)),
            _ => Err(Error::BadLayout),
        }
    }

    /// An explicit known size selects the caller ABI. A zero size uses the
    /// selected caller release (per-file negotiation, or the configured stack
    /// when absent); never the mutable global banner.
    pub fn for_request(declared: u32, version: &[u8]) -> Result<Self> {
        if version == b"620.85.02" {
            if declared != 0 && declared as usize != R620_BYTES {
                return Err(Error::BadLayout);
            }
            Ok(Self::for_abi(GspAbiVersion::R620))
        } else if declared == 0 {
            Ok(Self::for_abi(GspAbiVersion::R580))
        } else {
            Self::from_size(declared as usize)
        }
    }

    pub fn check_user(self, src: &[u8]) -> Result<()> {
        if src.len() != self.bytes {
            return Err(Error::BadLayout);
        }
        // The target's pointer-based VAS path has no implementation for this
        // newly added handle-based VAS. NVIDIA's published RPC builder omits it.
        if self.bytes == R620_BYTES && rd32(src, 0x20)? != 0 {
            return Err(Error::Unsupported);
        }
        Ok(())
    }

    /// Copy only public fields into a zeroed destination of the selected ABI.
    /// Kernel-owned descriptors, padding and new optional fields stay zero.
    /// CID is included for the legacy metadata adapter; firmware callers reset it.
    pub fn copy_user_prefix(self, dst: &mut [u8], src: &[u8]) -> Result<()> {
        let input = Self::from_size(src.len())?;
        input.check_user(src)?;
        if dst.len() != self.bytes {
            return Err(Error::BadLayout);
        }
        zero(dst);
        for (to, from, len) in [
            (0, 0, 0x20),
            (self.userd_handle, input.userd_handle, 32),
            (self.userd_offset, input.userd_offset, 64),
            (self.engine, input.engine, 16),
        ] {
            copy(span_mut(dst, to, len)?, span(src, from, len)?);
        }
        Ok(())
    }

    /// Firmware request prefix, before the kernel installs owned descriptors.
    /// R620's _kchannelSendChannelAllocRpc clears hObjectBuffer and leaves CID zero.
    pub fn firmware_prefix(self, dst: &mut [u8], src: &[u8]) -> Result<()> {
        self.copy_user_prefix(dst, src)?;
        wr32(dst, self.cid, 0)?;
        if self.bytes == R620_BYTES {
            wr32(dst, 4, 0)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::super::ga10x_gsp::{wr32, wr64};
    use super::*;
    use std::vec;

    #[test]
    fn caller_selection_is_exact_and_does_not_guess_version_ranges() {
        assert_eq!(
            ChannelLayout::for_request(0, b"620.85.02").unwrap().bytes,
            376
        );
        assert_eq!(
            ChannelLayout::for_request(0, b"580.178.04").unwrap().bytes,
            368
        );
        assert_eq!(
            ChannelLayout::for_request(0, b"620.99.99").unwrap().bytes,
            368
        );
        assert_eq!(ChannelLayout::for_request(376, b"").unwrap().bytes, 376);
        assert!(ChannelLayout::for_request(368, b"620.85.02").is_err());
        assert!(ChannelLayout::for_request(375, b"").is_err());
    }

    #[test]
    fn both_caller_layouts_translate_to_both_firmware_layouts() {
        for from in [GspAbiVersion::R580, GspAbiVersion::R620] {
            let input = ChannelLayout::for_abi(from);
            let mut src = vec![0; input.bytes];
            wr32(&mut src, 0x1c, 0x1234).unwrap();
            for i in 0..8 {
                wr32(&mut src, input.userd_handle + i * 4, 0x12340000 + i as u32).unwrap();
                wr64(
                    &mut src,
                    input.userd_offset + i * 8,
                    0x100000000 + i as u64 * 512,
                )
                .unwrap();
            }
            wr32(&mut src, input.engine, 11).unwrap();
            wr32(&mut src, input.cid, 39).unwrap();
            src[input.instance..].fill(0xa5); // Untrusted descriptors never cross.
            for to in [GspAbiVersion::R580, GspAbiVersion::R620] {
                let output = ChannelLayout::for_abi(to);
                let mut dst = vec![0x77; output.bytes];
                output.copy_user_prefix(&mut dst, &src).unwrap();
                let mut roundtrip = vec![0x77; input.bytes];
                input.copy_user_prefix(&mut roundtrip, &dst).unwrap();
                assert_eq!(&roundtrip[..input.instance], &src[..input.instance]);
                assert!(dst[output.instance..].iter().all(|&x| x == 0));
                assert_eq!(rd32(&dst, output.cid), Ok(39));
            }
        }
    }

    #[test]
    fn unsupported_handle_vas_and_bad_lengths_leave_destination_untouched() {
        let l = ChannelLayout::for_abi(GspAbiVersion::R620);
        let mut src = vec![0; l.bytes];
        let mut dst = vec![0x77; l.bytes];
        wr32(&mut src, 0x20, 1).unwrap();
        assert_eq!(l.copy_user_prefix(&mut dst, &src), Err(Error::Unsupported));
        assert!(dst.iter().all(|&x| x == 0x77));
        wr32(&mut src, 0x20, 0).unwrap();
        assert!(l.copy_user_prefix(&mut dst, &src[..375]).is_err());
        assert!(l.copy_user_prefix(&mut dst[..375], &src).is_err());
        assert!(dst.iter().all(|&x| x == 0x77));
    }
}
