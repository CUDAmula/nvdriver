use nv_rs_core::gpu::ga10x_gsp::{wr32, wr64};
use nv_rs_core::gpu::gsp_alloc::{AllocKind, AllocLayout};
use nv_rs_core::gpu::gsp_rpc::GspAbiVersion;
use std::io::{self, Read};
fn hex(p: &[u8]) {
    for b in p {
        print!("{b:02x}");
    }
    println!();
}
fn main() {
    let kinds = [
        AllocKind::Peer,
        AllocKind::ContextShare,
        AllocKind::ChannelGroup,
    ];
    println!(
        "[{},{},{},{},{},{},{},{},{}]",
        AllocLayout::for_abi(kinds[0], GspAbiVersion::R620).bytes,
        72,
        80,
        AllocLayout::for_abi(kinds[1], GspAbiVersion::R620).bytes,
        8,
        12,
        AllocLayout::for_abi(kinds[2], GspAbiVersion::R620).bytes,
        17 - 1,
        28
    );
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let lines: Vec<_> = input.lines().collect();
    assert_eq!(lines.len(), 3);
    for (kind, line) in kinds.into_iter().zip(lines) {
        let mut user: Vec<u8> = line
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| u8::from_str_radix(std::str::from_utf8(x).unwrap(), 16).unwrap())
            .collect();
        let newer = AllocLayout::for_abi(kind, GspAbiVersion::R620);
        let old = AllocLayout::for_abi(kind, GspAbiVersion::R580);
        let mut legacy = vec![0; old.bytes];
        old.request(&mut legacy, &user).unwrap();
        let mut wire = vec![0; newer.bytes];
        newer.request(&mut wire, &legacy).unwrap();
        hex(&wire);
        match kind {
            AllocKind::Peer => {
                wr64(&mut legacy, 40, u64::MAX).unwrap();
                wr64(&mut legacy, 56, u64::MAX).unwrap();
            }
            AllocKind::ContextShare => wr32(&mut legacy, 8, 37).unwrap(),
            AllocKind::ChannelGroup => {}
        }
        newer.native_reply(&mut user, &legacy).unwrap();
        hex(&user);
    }
}
