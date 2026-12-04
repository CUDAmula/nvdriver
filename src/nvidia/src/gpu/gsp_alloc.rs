//! Public allocation layouts changed independently of channel descriptors in R620.
//! Published 620.85.02 nvos.h and class/cl503b.h define the additional fields.
use super::ga10x_gsp::{copy, rd32, span, span_mut, wr32, wr64, zero, Error, Result};
use super::gsp_rpc::GspAbiVersion;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocKind {
    Peer,
    ContextShare,
    ChannelGroup,
}
impl AllocKind {
    pub const fn for_class(class: u32) -> Option<Self> {
        match class {
            0x503b => Some(Self::Peer),
            0x9067 => Some(Self::ContextShare),
            0xa06c => Some(Self::ChannelGroup),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocLayout {
    pub kind: AllocKind,
    pub bytes: usize,
}
impl AllocLayout {
    pub const fn for_abi(kind: AllocKind, abi: GspAbiVersion) -> Self {
        let newer = matches!(abi, GspAbiVersion::R620);
        Self {
            kind,
            bytes: match kind {
                AllocKind::Peer => {
                    if newer {
                        88
                    } else {
                        72
                    }
                }
                AllocKind::ContextShare => {
                    if newer {
                        16
                    } else {
                        12
                    }
                }
                AllocKind::ChannelGroup => {
                    if newer {
                        32
                    } else {
                        20
                    }
                }
            },
        }
    }
    pub fn from_size(kind: AllocKind, bytes: usize) -> Result<Self> {
        for abi in [GspAbiVersion::R580, GspAbiVersion::R620] {
            let layout = Self::for_abi(kind, abi);
            if bytes == layout.bytes {
                return Ok(layout);
            }
        }
        Err(Error::BadLayout)
    }
    /// Zero-sized RM_ALLOC uses the calling file's negotiated version.
    pub fn for_request(kind: AllocKind, declared: u32, version: &[u8]) -> Result<Self> {
        if version == b"620.85.02" {
            let layout = Self::for_abi(kind, GspAbiVersion::R620);
            if declared != 0 && declared as usize != layout.bytes {
                return Err(Error::BadLayout);
            }
            Ok(layout)
        } else if declared == 0 {
            Ok(Self::for_abi(kind, GspAbiVersion::R580))
        } else {
            Self::from_size(kind, declared as usize)
        }
    }
    /// Common public fields have unchanged offsets. Reserved and kernel-owned
    /// group internalFlags never come from an untrusted caller.
    pub fn request(self, dst: &mut [u8], src: &[u8]) -> Result<()> {
        Self::from_size(self.kind, src.len())?;
        if dst.len() != self.bytes {
            return Err(Error::BadLayout);
        }
        let common = match self.kind {
            AllocKind::Peer => 40,
            AllocKind::ContextShare => 12,
            AllocKind::ChannelGroup => 17,
        };
        zero(dst);
        copy(span_mut(dst, 0, common)?, span(src, 0, common)?);
        Ok(())
    }
    /// Output of the existing native constructor, after its ownership/parent
    /// checks succeed. This driver has no NVLink fabric address implementation.
    pub fn native_reply(self, dst: &mut [u8], legacy: &[u8]) -> Result<()> {
        if dst.len() != self.bytes
            || legacy.len() != Self::for_abi(self.kind, GspAbiVersion::R580).bytes
        {
            return Err(Error::BadLayout);
        }
        match self.kind {
            AllocKind::Peer => {
                copy(span_mut(dst, 0, 72)?, legacy);
                if self.bytes == 88 {
                    wr64(dst, 72, u64::MAX)?;
                    wr64(dst, 80, u64::MAX)?;
                }
            }
            AllocKind::ContextShare => wr32(dst, 8, rd32(legacy, 8)?)?,
            AllocKind::ChannelGroup => {
                if self.bytes == 32 {
                    wr32(dst, 28, 0)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;

    #[test]
    fn public_fields_survive_both_layouts_but_group_internal_fields_do_not() {
        for kind in [
            AllocKind::Peer,
            AllocKind::ContextShare,
            AllocKind::ChannelGroup,
        ] {
            for caller in [GspAbiVersion::R580, GspAbiVersion::R620] {
                for firmware in [GspAbiVersion::R580, GspAbiVersion::R620] {
                    let c = AllocLayout::for_abi(kind, caller);
                    let f = AllocLayout::for_abi(kind, firmware);
                    let src = vec![0xa5; c.bytes];
                    let mut dst = vec![0x55; f.bytes];
                    f.request(&mut dst, &src).unwrap();
                    let common = match kind {
                        AllocKind::Peer => 40,
                        AllocKind::ContextShare => 12,
                        AllocKind::ChannelGroup => 17,
                    };
                    assert_eq!(&dst[..common], &src[..common]);
                    assert!(dst[common..].iter().all(|&x| x == 0));
                    assert!(f.request(&mut dst, &src[..src.len() - 1]).is_err());
                }
            }
        }
    }

    #[test]
    fn native_outputs_preserve_inputs_and_do_not_invent_fabric_addresses() {
        for kind in [
            AllocKind::Peer,
            AllocKind::ContextShare,
            AllocKind::ChannelGroup,
        ] {
            let c = AllocLayout::for_abi(kind, GspAbiVersion::R620);
            let old = AllocLayout::for_abi(kind, GspAbiVersion::R580);
            let mut dst = vec![0x9a; c.bytes];
            let mut result = vec![0; old.bytes];
            wr32(&mut result, 8, 37).unwrap();
            c.native_reply(&mut dst, &result).unwrap();
            match kind {
                AllocKind::Peer => {
                    assert_eq!(&dst[..72], &result);
                    assert!(dst[72..].iter().all(|&b| b == 0xff));
                }
                AllocKind::ContextShare => {
                    assert_eq!(rd32(&dst, 8), Ok(37));
                    assert!(dst[..8].iter().chain(dst[12..].iter()).all(|&b| b == 0x9a));
                }
                AllocKind::ChannelGroup => {
                    assert_eq!(rd32(&dst, 28), Ok(0));
                    assert!(dst[..28].iter().all(|&b| b == 0x9a));
                }
            }
            let unchanged = dst.clone();
            assert!(c
                .native_reply(&mut dst, &result[..result.len() - 1])
                .is_err());
            assert_eq!(dst, unchanged);
        }
    }
}
