//! Offline probe for C-generated post-init layout fixtures.
use nv_rs_core::gpu::{gsp_rpc, gsp_runtime as rt};
use std::io::{self, Read};
fn main() {
    let l = rt::ControlLayout::for_abi(gsp_rpc::GspAbiVersion::R620);
    println!(
        "[{}, {}, {}, {}, {}, {}, {}, {}, {}]",
        l.gr_info_bytes,
        l.fifo_entry_bytes,
        l.fifo_bytes(),
        rt::GR_CONTEXT_INFO_BYTES,
        rt::GR_PDB_PROPERTIES_BYTES,
        rt::GR_MAX_SUBCONTEXT_DATA,
        gsp_rpc::RM_ALLOC_HEADER_BYTES,
        gsp_rpc::RM_CONTROL_HEADER_BYTES,
        rt::LOCKDOWN_NOTICE_BYTES
    );
    let mut hex = String::new();
    io::stdin().read_to_string(&mut hex).unwrap();
    let bytes: Vec<u8> = hex
        .trim()
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap(), 16).unwrap())
        .collect();
    let page = l.fifo_page(&bytes).unwrap();
    let (e0, r0) = page.engine_runlist(0).unwrap();
    let (e1, r1) = page.engine_runlist(1).unwrap();
    println!(
        "[{e0},{r0},{e1},{r1},{},{},{}]",
        page.count, page.more, page.next_base
    );
}
