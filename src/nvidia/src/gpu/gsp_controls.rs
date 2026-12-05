//! Explicit caller/firmware layouts for the public GPU/GR information queries.
//! Sizes and route offsets are checked against NVIDIA 620.85.02 SDK headers.
use super::ga10x_gsp::{copy, rd32, span, span_mut, wr32, zero, Error, Result};
use super::gsp_rpc::GspAbiVersion;

/// Public R620 NVOC permission for CE_GET_LCE_SHIM_INFO. Its 12-byte
/// parameter layout is unchanged, but 620.85.02 replaces PRIVILEGED (4)
/// with NON_PRIVILEGED (8). Keep the legacy table and all other permissions.
pub const fn control_flags(cmd: u32, legacy: u32, abi: GspAbiVersion) -> u32 {
    if matches!(abi, GspAbiVersion::R620) && cmd == 0x2080_2a0c && legacy == 0x145 {
        0x149
    } else {
        legacy
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InfoKind {
    Gpu,
    Gr,
}
impl InfoKind {
    pub const fn for_command(cmd: u32) -> Option<Self> {
        match cmd {
            0x2080_0102 | 0x2080_0182 => Some(Self::Gpu),
            0x0080_1110 | 0x2080_1228 => Some(Self::Gr),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoLayout {
    pub kind: InfoKind,
    pub count: usize,
    pub bytes: usize,
    pub route: Option<usize>,
}
impl InfoLayout {
    pub const fn for_abi(kind: InfoKind, abi: GspAbiVersion) -> Self {
        let newer = matches!(abi, GspAbiVersion::R620);
        match kind {
            InfoKind::Gpu => Self {
                kind,
                count: if newer { 73 } else { 70 },
                bytes: if newer { 588 } else { 564 },
                route: None,
            },
            InfoKind::Gr => Self {
                kind,
                count: if newer { 63 } else { 58 },
                bytes: if newer { 528 } else { 488 },
                route: Some(if newer { 512 } else { 472 }),
            },
        }
    }
    pub fn from_size(kind: InfoKind, size: usize) -> Result<Self> {
        for abi in [GspAbiVersion::R580, GspAbiVersion::R620] {
            let l = Self::for_abi(kind, abi);
            if l.bytes == size {
                return Ok(l);
            }
        }
        Err(Error::BadLayout)
    }
    pub fn checked_count(self, p: &[u8]) -> Result<usize> {
        if p.len() != self.bytes {
            return Err(Error::BadLayout);
        }
        let n = rd32(p, 0)? as usize;
        if n == 0 || n > self.count {
            return Err(Error::BadLayout);
        }
        Ok(n)
    }
    /// Translate a public inline query to this firmware's layout.
    pub fn request(self, dst: &mut [u8], src: &[u8]) -> Result<()> {
        let input = Self::from_size(self.kind, src.len())?;
        let n = input.checked_count(src)?;
        if dst.len() != self.bytes {
            return Err(Error::BadLayout);
        }
        if n > self.count {
            return Err(Error::Unsupported);
        }
        zero(dst);
        copy(span_mut(dst, 0, 4 + n * 8)?, span(src, 0, 4 + n * 8)?);
        if let (Some(to), Some(from)) = (self.route, input.route) {
            copy(span_mut(dst, to, 16)?, span(src, from, 16)?);
        }
        Ok(())
    }
    /// Convert only a complete reply with the original requested entry count.
    /// A failed check leaves the caller buffer unchanged.
    pub fn reply(self, dst: &mut [u8], src: &[u8]) -> Result<()> {
        let output = Self::from_size(self.kind, dst.len())?;
        let n = output.checked_count(dst)?;
        if self.checked_count(src)? != n {
            return Err(Error::BadLayout);
        }
        copy(span_mut(dst, 0, 4 + n * 8)?, span(src, 0, 4 + n * 8)?);
        if let (Some(to), Some(from)) = (output.route, self.route) {
            copy(span_mut(dst, to, 16)?, span(src, from, 16)?);
        }
        Ok(())
    }
    /// Build the inline form of a legacy pointer-based request. Route is absent
    /// for the device pointer form and 16 bytes for the subdevice GR form.
    pub fn pointer_request(self, dst: &mut [u8], entries: &[u8], route: &[u8]) -> Result<()> {
        let n = entries.len() / 8;
        if dst.len() != self.bytes || !entries.len().is_multiple_of(8) || n == 0 || n > self.count {
            return Err(Error::BadLayout);
        }
        if !route.is_empty() && (route.len() != 16 || self.route.is_none()) {
            return Err(Error::BadLayout);
        }
        zero(dst);
        wr32(dst, 0, n as u32)?;
        copy(span_mut(dst, 4, entries.len())?, entries);
        if let Some(to) = self.route {
            copy(span_mut(dst, to, route.len())?, route);
        }
        Ok(())
    }
    /// Only data words of nested entries are outputs of GET_INFO.
    pub fn pointer_reply(self, entries: &mut [u8], reply: &[u8]) -> Result<()> {
        if !entries.len().is_multiple_of(8) || self.checked_count(reply)? != entries.len() / 8 {
            return Err(Error::BadLayout);
        }
        for (i, entry) in entries.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            copy(&mut entry[4..8], span(reply, 8 + i * 8, 4)?);
        }
        Ok(())
    }
}

pub const GPU_NAME: u32 = 0x2080_0110;
pub const fn name_bytes(abi: GspAbiVersion) -> usize {
    match abi {
        GspAbiVersion::R580 => 132,
        GspAbiVersion::R620 => 68,
    }
}
pub fn name_request(dst: &mut [u8], src: &[u8]) -> Result<()> {
    if !matches!(dst.len(), 68 | 132) || !matches!(src.len(), 68 | 132) {
        return Err(Error::BadLayout);
    }
    // R620 ignores the deprecated flags; legacy callers can request ASCII/UTF16.
    if src.len() == 132 && rd32(src, 0)? > 1 {
        return Err(Error::BadLayout);
    }
    zero(dst); // Always request ASCII from firmware; convert on copyback.
    Ok(())
}
pub fn name_reply(dst: &mut [u8], src: &[u8]) -> Result<()> {
    if !matches!(dst.len(), 68 | 132) || !matches!(src.len(), 68 | 132) {
        return Err(Error::BadLayout);
    }
    let flags = rd32(dst, 0)?;
    if dst.len() == 132 && flags > 1 {
        return Err(Error::BadLayout);
    }
    let width = if dst.len() == 132 && flags == 1 { 2 } else { 1 };
    let capacity = (dst.len() - 4) / width - 1;
    let text = &src[4..];
    let n = text
        .iter()
        .position(|&b| b == 0)
        .ok_or(Error::BadLayout)?
        .min(capacity);
    zero(&mut dst[4..]);
    for i in 0..n {
        dst[4 + i * width] = text[i];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;

    #[test]
    fn nested_copy_bounds_include_new_capacity_without_unbounded_reads() {
        use super::super::ga10x_gsp::wr64;
        use crate::rmapi::node::ControlNode;
        for (cmd, plen, max) in [
            (0x20801201, 32, 63),
            (0x00801104, 16, 63),
            (0x20800101, 16, 73),
        ] {
            let mut top = [0u8; 32];
            wr32(&mut top, 8, cmd).unwrap();
            let mut p = vec![0; plen];
            wr64(&mut p, 8, 0x12340000).unwrap();
            wr32(&mut p, 0, max).unwrap();
            let plan = ControlNode::<0, 0>::nested_plan(&top, &p).unwrap();
            assert_eq!(plan.len, max as usize * 8);
            assert_eq!(plan.input, 0x12340000);
            for n in [0, max + 1, u32::MAX] {
                wr32(&mut p, 0, n).unwrap();
                assert!(ControlNode::<0, 0>::nested_plan(&top, &p).is_none());
            }
        }
    }

    #[test]
    fn all_info_layout_pairs_preserve_route_and_requested_entries() {
        for kind in [InfoKind::Gpu, InfoKind::Gr] {
            for caller in [GspAbiVersion::R580, GspAbiVersion::R620] {
                let c = InfoLayout::for_abi(kind, caller);
                for firmware in [GspAbiVersion::R580, GspAbiVersion::R620] {
                    let f = InfoLayout::for_abi(kind, firmware);
                    let mut user = vec![0; c.bytes];
                    wr32(&mut user, 0, 2).unwrap();
                    wr32(&mut user, 4, 11).unwrap();
                    wr32(&mut user, 12, 37).unwrap();
                    if let Some(r) = c.route {
                        user[r..r + 16].copy_from_slice(&[
                            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
                        ]);
                    }
                    let mut wire = vec![0xff; f.bytes];
                    f.request(&mut wire, &user).unwrap();
                    if let (Some(fr), Some(cr)) = (f.route, c.route) {
                        assert_eq!(&wire[fr..fr + 16], &user[cr..cr + 16]);
                    }
                    wr32(&mut wire, 8, 0xaabb).unwrap();
                    wr32(&mut wire, 16, 0xccdd).unwrap();
                    f.reply(&mut user, &wire).unwrap();
                    assert_eq!(rd32(&user, 8), Ok(0xaabb));
                    assert_eq!(rd32(&user, 16), Ok(0xccdd));
                    assert_eq!(rd32(&user, 4), Ok(11));
                    assert_eq!(rd32(&user, 12), Ok(37));
                }
            }
        }
    }

    #[test]
    fn oversized_or_malformed_queries_do_not_truncate_or_modify_caller() {
        let new = InfoLayout::for_abi(InfoKind::Gr, GspAbiVersion::R620);
        let old = InfoLayout::for_abi(InfoKind::Gr, GspAbiVersion::R580);
        let mut user = vec![0; new.bytes];
        wr32(&mut user, 0, 63).unwrap();
        let mut wire = vec![0x77; old.bytes];
        assert_eq!(old.request(&mut wire, &user), Err(Error::Unsupported));
        assert!(wire.iter().all(|&v| v == 0x77));
        wr32(&mut user, 0, 1).unwrap();
        old.request(&mut wire, &user).unwrap();
        let original = user.clone();
        wr32(&mut wire, 0, 2).unwrap();
        assert_eq!(old.reply(&mut user, &wire), Err(Error::BadLayout));
        assert_eq!(user, original);
        assert!(old.reply(&mut user, &wire[..wire.len() - 1]).is_err());
        assert_eq!(user, original);
        for n in [0, 64] {
            wr32(&mut user, 0, n).unwrap();
            assert!(old.request(&mut wire, &user).is_err());
        }
    }

    #[test]
    fn pointer_queries_keep_indices_and_require_complete_consistent_reply() {
        let l = InfoLayout::for_abi(InfoKind::Gr, GspAbiVersion::R620);
        let mut entries = [0u8; 16];
        wr32(&mut entries, 0, 5).unwrap();
        wr32(&mut entries, 8, 57).unwrap();
        let mut p = vec![0; l.bytes];
        l.pointer_request(&mut p, &entries, &[0x5a; 16]).unwrap();
        assert_eq!(&p[512..528], &[0x5a; 16]);
        wr32(&mut p, 4, 123).unwrap();
        wr32(&mut p, 8, 44).unwrap();
        wr32(&mut p, 16, 55).unwrap();
        l.pointer_reply(&mut entries, &p).unwrap();
        assert_eq!(rd32(&entries, 0), Ok(5));
        assert_eq!(rd32(&entries, 4), Ok(44));
        assert_eq!(rd32(&entries, 8), Ok(57));
        assert_eq!(rd32(&entries, 12), Ok(55));
        let original = entries;
        wr32(&mut p, 0, 1).unwrap();
        assert!(l.pointer_reply(&mut entries, &p).is_err());
        assert_eq!(entries, original);
        assert!(l.pointer_request(&mut p, &entries, &[0; 15]).is_err());
        assert!(l.pointer_request(&mut p, &entries[..15], &[]).is_err());
    }

    #[test]
    fn names_preserve_legacy_utf16_and_ignore_r620_flags() {
        for fw_len in [68, 132] {
            let mut fw = vec![0; fw_len];
            for (caller_len, flags, width) in
                [(132, 0, 1), (132, 1, 2), (68, 1, 1), (68, u32::MAX, 1)]
            {
                let mut user = vec![0x5a; caller_len];
                wr32(&mut user, 0, flags).unwrap();
                name_request(&mut fw, &user).unwrap();
                assert!(fw.iter().all(|&v| v == 0));
                fw[4..7].copy_from_slice(b"RTX");
                name_reply(&mut user, &fw).unwrap();
                assert_eq!(rd32(&user, 0), Ok(flags));
                for (i, c) in b"RTX".iter().enumerate() {
                    assert_eq!(user[4 + i * width], *c);
                }
                assert_eq!(user[4 + 3 * width], 0);
                if width == 2 {
                    assert_eq!(user[5], 0);
                    assert_eq!(user[7], 0);
                    assert_eq!(user[9], 0);
                }
            }
            let mut old = vec![0; 132];
            wr32(&mut old, 0, 2).unwrap();
            assert!(name_request(&mut fw, &old).is_err());
            let mut new = vec![0x77; 68];
            let original = new.clone();
            fw[4..].fill(b'X');
            assert!(name_reply(&mut new, &fw).is_err());
            assert_eq!(new, original);
        }
    }
}
