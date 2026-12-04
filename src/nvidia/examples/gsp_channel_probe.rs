use nv_rs_core::gpu::gsp_channel::{ChannelLayout, LEGACY_BYTES};
use nv_rs_core::gpu::gsp_rpc::GspAbiVersion;
use std::io::{self, Read};
fn hex(bytes: &[u8]) {
    for b in bytes {
        print!("{b:02x}");
    }
    println!();
}
fn main() {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).unwrap();
    let src: Vec<u8> = text
        .trim()
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect();
    let l = ChannelLayout::for_abi(GspAbiVersion::R620);
    println!(
        "{:?}",
        [
            l.bytes,
            l.userd_handle,
            l.userd_offset,
            l.engine,
            l.cid,
            l.instance,
            l.userd,
            l.ramfc,
            l.method,
            l.physical_group,
            l.internal_flags,
            l.error,
            l.ecc_error,
            l.process
        ]
    );
    let mut dst = vec![0; l.bytes];
    l.firmware_prefix(&mut dst, &src).unwrap();
    hex(&dst);
    let mut old = vec![0; LEGACY_BYTES];
    ChannelLayout::for_abi(GspAbiVersion::R580)
        .copy_user_prefix(&mut old, &src)
        .unwrap();
    l.firmware_prefix(&mut dst, &old).unwrap();
    hex(&dst);
}
