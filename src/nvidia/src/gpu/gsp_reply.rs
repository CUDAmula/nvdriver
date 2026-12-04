//! Checked RM replies. The transport's received byte count, never scratch
//! capacity or an unchanged request, determines which fields are available.
use super::ga10x_gsp::{copy, rd32, span, Error, Result};

pub const ALLOC_HEADER: usize = 32;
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
}
