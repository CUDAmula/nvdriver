use nv_rs_core::gpu::{ga10x_gsp::wr32, gsp_controls::*, gsp_rpc::GspAbiVersion};
use nv_rs_core::rmapi::server::{control_info, r620_resized_control};
use std::io::{self, Read};
fn decode(s: &str) -> Vec<u8> {
    s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}
fn hex(b: &[u8]) {
    for v in b {
        print!("{v:02x}");
    }
    println!();
}
fn main() {
    let g = InfoLayout::for_abi(InfoKind::Gpu, GspAbiVersion::R620);
    let r = InfoLayout::for_abi(InfoKind::Gr, GspAbiVersion::R620);
    println!(
        "{:?}",
        [
            g.bytes,
            g.count,
            r.bytes,
            r.bytes,
            r.count,
            r.route.unwrap(),
            16,
            name_bytes(GspAbiVersion::R620),
            4,
            64
        ]
    );
    println!(
        "{:?}",
        [0x20800102, 0x20800182, 0x20800110, 0x00801110, 0x20801228, 0x20801112].map(|cmd| {
            let m = control_info(cmd).unwrap();
            [
                cmd,
                m.flags,
                m.access_right,
                r620_resized_control(cmd).unwrap(),
            ]
        })
    );
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).unwrap();
    let mut lines = text.lines();
    for kind in [InfoKind::Gpu, InfoKind::Gr] {
        let mut user = decode(lines.next().unwrap());
        let l = InfoLayout::for_abi(kind, GspAbiVersion::R580);
        let mut fw = vec![0; l.bytes];
        l.request(&mut fw, &user).unwrap();
        let new = InfoLayout::for_abi(kind, GspAbiVersion::R620);
        let mut roundtrip = vec![0; new.bytes];
        new.request(&mut roundtrip, &fw).unwrap();
        hex(&roundtrip);
        wr32(&mut fw, 8, 0xaaa1).unwrap();
        wr32(&mut fw, 16, 0xbbb2).unwrap();
        l.reply(&mut user, &fw).unwrap();
        hex(&user);
    }
    let response = decode(lines.next().unwrap());
    for fw_len in [68, 132] {
        let mut user = vec![0; 68];
        wr32(&mut user, 0, u32::MAX).unwrap();
        let mut fw = vec![0; fw_len];
        name_request(&mut fw, &user).unwrap();
        fw[..response.len()].copy_from_slice(&response);
        name_reply(&mut user, &fw).unwrap();
        hex(&user);
    }
}
