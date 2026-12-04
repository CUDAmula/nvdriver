//! Checked RM replies. The transport's received byte count, never scratch
//! capacity or an unchanged request, determines which fields are available.
use super::ga10x_gsp::{copy, rd32, span, Error, Result};

pub const ALLOC_HEADER: usize = 32;
pub const CONTROL_HEADER: usize = 40;
pub const FREE_BYTES: usize = 16;
pub const DUP_BYTES: usize = 28;

pub fn alloc_reply(outer: u32, received: &[u8], params: &mut [u8]) -> Result<u32> {
    if outer != 0 {
        return Ok(outer);
    }
    span(received, 0, ALLOC_HEADER)?;
    let status = rd32(received, 16)?;
    if status != 0 {
        return Ok(status);
    }
    if rd32(received, 20)? as usize != params.len() || rd32(received, 24)? != 0 {
        return Err(Error::BadLayout);
    }
    let output = span(received, ALLOC_HEADER, params.len())?;
    copy(params, output);
    Ok(0)
}

pub fn free_reply(outer: u32, received: &[u8]) -> Result<u32> {
    fixed_reply(outer, received, FREE_BYTES, 12)
}

/// Flat control replies use the returned size and flags, just like allocations.
/// A malformed success is a published failure, not an explicit RM rejection.
pub fn control_reply(outer: u32, received: &[u8], params: &mut [u8]) -> Result<u32> {
    if outer != 0 {
        return Ok(outer);
    }
    span(received, 0, CONTROL_HEADER)?;
    let status = rd32(received, 12)?;
    if status != 0 {
        return Ok(status);
    }
    if rd32(received, 16)? as usize != params.len() || rd32(received, 20)? != 0 {
        return Err(Error::BadLayout);
    }
    let output = span(received, CONTROL_HEADER, params.len())?;
    copy(params, output);
    Ok(0)
}

/// Ownership of GR/Falcon backing published by PROMOTE_CTX. Zero is valid for
/// the kernel's zero-initialized object table. A failed *published* promotion
/// may have installed some entries even when RM returns an explicit error;
/// only a pre-publication failure permits immediate buffer cleanup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PromotionState {
    Empty = 0,
    Held = 1,
    Ready = 2,
}

impl PromotionState {
    pub fn after(result: core::result::Result<u32, (i32, bool)>) -> Self {
        match result {
            Ok(0) => Self::Ready,
            Err((_, false)) => Self::Empty,
            _ => Self::Held,
        }
    }
}

pub fn dup_reply(outer: u32, received: &[u8]) -> Result<u32> {
    fixed_reply(outer, received, DUP_BYTES, 24)
}

fn fixed_reply(outer: u32, received: &[u8], bytes: usize, status: usize) -> Result<u32> {
    if outer != 0 {
        return Ok(outer);
    }
    span(received, 0, bytes)?;
    rd32(received, status)
}

/// The same ambiguity policy as staged controls: a published transport failure
/// or an explicit RM timeout is not proof that firmware performed no operation.
pub fn ambiguous(result: core::result::Result<u32, (i32, bool)>) -> bool {
    matches!(result, Err((_, true)) | Ok(0x65))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::ga10x_gsp::wr32;

    #[test]
    fn allocation_never_copies_a_short_inconsistent_or_failed_reply() {
        let mut packet = [0u8; 36];
        wr32(&mut packet, 20, 4).unwrap();
        packet[32..].copy_from_slice(&[1, 2, 3, 4]);
        for n in 0..36 {
            let mut user = [0xa5; 4];
            assert!(alloc_reply(0, &packet[..n], &mut user).is_err());
            assert_eq!(user, [0xa5; 4]);
        }
        let mut user = [0xa5; 4];
        assert_eq!(alloc_reply(0, &packet, &mut user), Ok(0));
        assert_eq!(user, [1, 2, 3, 4]);
        for (offset, value) in [(20, 0), (20, 3), (20, 5), (20, u32::MAX), (24, 1), (24, 2)] {
            let mut bad = packet;
            wr32(&mut bad, offset, value).unwrap();
            let mut user = [0xa5; 4];
            assert!(alloc_reply(0, &bad, &mut user).is_err());
            assert_eq!(user, [0xa5; 4]);
        }
        for st in [0x1f, 0x40, 0x56, 0x65] {
            let mut rejected = packet;
            wr32(&mut rejected, 16, st).unwrap();
            let mut user = [0xa5; 4];
            assert_eq!(alloc_reply(0, &rejected[..32], &mut user), Ok(st));
            assert_eq!(user, [0xa5; 4]);
            assert_eq!(alloc_reply(st, &[], &mut user), Ok(st));
            assert_eq!(user, [0xa5; 4]);
        }
        let mut empty = [0; 32];
        assert_eq!(alloc_reply(0, &empty, &mut []), Ok(0));
        wr32(&mut empty, 20, 1).unwrap();
        assert!(alloc_reply(0, &empty, &mut []).is_err());
    }

    #[test]
    fn free_and_dup_need_the_complete_reply_not_the_original_status_word() {
        for bytes in [FREE_BYTES, DUP_BYTES] {
            let mut p = [0u8; DUP_BYTES];
            for n in 0..bytes {
                let got = if bytes == FREE_BYTES {
                    free_reply(0, &p[..n])
                } else {
                    dup_reply(0, &p[..n])
                };
                assert!(got.is_err());
            }
            for st in [0, 0x1f, 0x65] {
                wr32(&mut p, bytes - 4, st).unwrap();
                let got = if bytes == FREE_BYTES {
                    free_reply(0, &p[..bytes])
                } else {
                    dup_reply(0, &p[..bytes])
                };
                assert_eq!(got, Ok(st));
            }
        }
        assert_eq!(free_reply(0x56, &[]), Ok(0x56));
        assert_eq!(dup_reply(0x56, &[]), Ok(0x56));
    }

    #[test]
    fn allocation_cleanup_distinguishes_unpublished_failure_and_ambiguous_completion() {
        assert!(!ambiguous(Err((-22, false))));
        assert!(!ambiguous(Ok(0x1f)));
        assert!(!ambiguous(Ok(0)));
        assert!(ambiguous(Err((-22, true))));
        assert!(ambiguous(Ok(0x65)));
    }

    #[test]
    fn control_bounds_preserve_output_and_published_promotion_backing() {
        let mut packet = [0u8; CONTROL_HEADER + 4];
        wr32(&mut packet, 16, 4).unwrap();
        packet[CONTROL_HEADER..].copy_from_slice(&[1, 2, 3, 4]);
        for n in 0..packet.len() {
            let mut out = [0xa5; 4];
            let reply = control_reply(0, &packet[..n], &mut out);
            assert!(reply.is_err());
            assert_eq!(out, [0xa5; 4]);
            assert_eq!(
                PromotionState::after(reply.map_err(|_| (-5, true))),
                PromotionState::Held
            );
        }
        for (offset, value) in [(16, 0), (16, 3), (16, 5), (16, u32::MAX), (20, 1), (20, 2)] {
            let mut bad = packet;
            wr32(&mut bad, offset, value).unwrap();
            let mut out = [0xa5; 4];
            assert!(control_reply(0, &bad, &mut out).is_err());
            assert_eq!(out, [0xa5; 4]);
        }
        let mut out = [0xa5; 4];
        assert_eq!(control_reply(0, &packet, &mut out), Ok(0));
        assert_eq!(out, [1, 2, 3, 4]);
        let mut padded = [0u8; CONTROL_HEADER + 8];
        padded[..packet.len()].copy_from_slice(&packet);
        assert_eq!(control_reply(0, &padded, &mut out), Ok(0));
        assert_eq!(control_reply(0, &[0u8; CONTROL_HEADER], &mut []), Ok(0));
    }

    #[test]
    fn rejected_promotion_is_not_proof_of_no_partial_firmware_side_effects() {
        for status in [0x1f, 0x40, 0x56, 0x65] {
            let mut header = [0; CONTROL_HEADER];
            wr32(&mut header, 12, status).unwrap();
            let mut out = [0xa5; 4];
            for reply in [
                control_reply(0, &header, &mut out),
                control_reply(status, &[], &mut out),
            ] {
                assert_eq!(reply, Ok(status));
                assert_eq!(
                    PromotionState::after(reply.map_err(|_| (-5, true))),
                    PromotionState::Held
                );
            }
            assert_eq!(out, [0xa5; 4]);
        }
        assert_eq!(
            PromotionState::after(Err((-19, false))),
            PromotionState::Empty
        );
        assert_eq!(
            PromotionState::after(Err((-19, true))),
            PromotionState::Held
        );
        assert_eq!(PromotionState::after(Ok(0)), PromotionState::Ready);
    }
}
